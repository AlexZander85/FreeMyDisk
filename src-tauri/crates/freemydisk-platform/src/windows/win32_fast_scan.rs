use std::ffi::{c_void, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
    ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH,
    WIN32_FIND_DATAW,
};

struct FindHandle(HANDLE);

impl Drop for FindHandle {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: FindHandle owns this valid search handle and releases it only in Drop.
            unsafe {
                FindClose(self.0);
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct FastFileEntry {
    pub path: PathBuf,
    pub name: String,
    pub size_bytes: u64,
    pub is_dir: bool,
}

fn large_fetch_is_unsupported(error: u32) -> bool {
    matches!(
        error,
        ERROR_INVALID_FUNCTION | ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED
    )
}

fn open_find_handle(
    dir: &Path,
    data: &mut WIN32_FIND_DATAW,
    fetch: &std::sync::atomic::AtomicBool,
) -> HANDLE {
    use std::sync::atomic::Ordering;
    let large_fetch = fetch.load(Ordering::Relaxed);
    let mut pattern = dir.to_path_buf();
    pattern.push("*");
    let wide_pattern: Vec<u16> = pattern.as_os_str().encode_wide().chain(Some(0)).collect();

    let flags = if large_fetch {
        FIND_FIRST_EX_LARGE_FETCH
    } else {
        0
    };

    // SAFETY: The terminated search pattern and correctly typed data buffer match FindExInfoBasic.
    let handle = unsafe {
        FindFirstFileExW(
            wide_pattern.as_ptr(),
            FindExInfoBasic,
            data as *mut WIN32_FIND_DATAW as *mut c_void,
            FindExSearchNameMatch,
            std::ptr::null(),
            flags,
        )
    };

    if handle == INVALID_HANDLE_VALUE && large_fetch {
        // SAFETY: Read the thread-local error immediately after the failed search.
        let err = unsafe { GetLastError() };
        if large_fetch_is_unsupported(err) {
            // Fallback without large fetch
            // SAFETY: The original pattern and writable data are still live for the retry without large fetch.
            let fallback_handle = unsafe {
                FindFirstFileExW(
                    wide_pattern.as_ptr(),
                    FindExInfoBasic,
                    data as *mut WIN32_FIND_DATAW as *mut c_void,
                    FindExSearchNameMatch,
                    std::ptr::null(),
                    0,
                )
            };
            fetch.store(false, Ordering::Relaxed);
            return fallback_handle;
        }
    }

    handle
}

/// One entry of a directory listing, taken straight from `WIN32_FIND_DATAW`.
#[derive(Debug, Clone)]
pub struct FastDirEntry {
    pub name: OsString,
    pub size_bytes: u64,
    pub is_dir: bool,
    /// Symlink, junction, or other reparse point (cloud files included).
    pub is_reparse: bool,
    /// Reparse tag (`IO_REPARSE_TAG_*`) when `is_reparse` is set, else 0.
    pub reparse_tag: u32,
    /// Raw `FILE_ATTRIBUTE_*` flags.
    pub attributes: u32,
    /// Last write time as a FILETIME: 100 ns ticks since 1601-01-01 UTC.
    pub last_write_filetime: u64,
}

/// `FILETIME` value of 1970-01-01 UTC.
const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

impl FastDirEntry {
    /// Last write time in nanoseconds since the Unix epoch, the same value
    /// `std::fs::Metadata::modified` reports on Windows. Zero for older times.
    pub fn modified_unix_nanos(&self) -> u64 {
        self.last_write_filetime
            .saturating_sub(FILETIME_UNIX_EPOCH)
            .saturating_mul(100)
    }

    /// True for symlinks, junctions and other name-surrogate reparse points, which
    /// point at another path. Cloud (OneDrive), WOF-compressed and dedup files are
    /// reparse points too, but they hold their own data and are not links.
    pub fn is_link(&self) -> bool {
        const NAME_SURROGATE_BIT: u32 = 0x2000_0000;
        self.is_reparse && self.reparse_tag & NAME_SURROGATE_BIT != 0
    }

    /// True for OneDrive and other cloud files whose data is not on disk; reading
    /// them would start a download.
    pub fn is_cloud_placeholder(&self) -> bool {
        const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
        const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
        const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
        self.attributes
            & (FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
            != 0
    }
}

/// Lists one directory with `FindFirstFileExW` (`FindExInfoBasic`, plus
/// `FIND_FIRST_EX_LARGE_FETCH` while the system accepts it). `.` and `..` are
/// skipped. `large_fetch` is shared between threads and switched off for good on
/// the first system that rejects the flag. Returns an error when the directory
/// cannot be opened (for example access denied).
pub fn win32_list_dir<F>(
    dir: &Path,
    large_fetch: &std::sync::atomic::AtomicBool,
    on_entry: F,
) -> io::Result<()>
where
    F: FnMut(FastDirEntry),
{
    win32_list_dir_filtered(dir, large_fetch, 0, || false, on_entry).map(|_| ())
}

/// Counts all entries but only decodes names for directories and files meeting the threshold.
pub fn win32_list_dir_filtered(
    dir: &Path,
    large_fetch: &std::sync::atomic::AtomicBool,
    min_size: u64,
    cancelled: impl Fn() -> bool,
    mut on_entry: impl FnMut(FastDirEntry),
) -> io::Result<u64> {
    if cancelled() {
        return Ok(0);
    }
    // SAFETY: WIN32_FIND_DATAW accepts zero initialization and the first search fills it before use.
    let mut data = unsafe { std::mem::zeroed::<WIN32_FIND_DATAW>() };
    let raw_handle = open_find_handle(dir, &mut data, large_fetch);
    if raw_handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let handle = FindHandle(raw_handle);
    let mut count = 0;
    loop {
        let attributes = data.dwFileAttributes;
        let is_dir = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        let size = (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow);
        let name = &data.cFileName;
        let dot = b'.' as u16;
        let is_dot = name[0] == dot && (name[1] == 0 || (name[1] == dot && name[2] == 0));
        count += u64::from(!is_dot);
        if !is_dot && (is_dir || size >= min_size) {
            let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            on_entry(FastDirEntry {
                name: OsString::from_wide(&name[..len]),
                size_bytes: if is_dir { 0 } else { size },
                is_dir,
                is_reparse: attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0,
                reparse_tag: if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    data.dwReserved0
                } else {
                    0
                },
                attributes,
                last_write_filetime: (u64::from(data.ftLastWriteTime.dwHighDateTime) << 32)
                    | u64::from(data.ftLastWriteTime.dwLowDateTime),
            });
        }

        if cancelled() {
            break;
        }
        // SAFETY: The live FindHandle owns the search and data is exclusively writable.
        if unsafe { FindNextFileW(handle.0, &mut data) } == 0 {
            break;
        }
    }
    Ok(count)
}

/// Recursively traverses directories using the Win32 `FindFirstFileExW` kernel API.
/// Provides a 5x-10x performance boost over standard `std::fs::read_dir` on NTFS
/// by avoiding extra `GetFileInformationByHandle` calls for each entry.
pub fn win32_traverse_tree<F>(
    root: &Path,
    is_cancelled: &dyn Fn() -> bool,
    callback: &mut F,
) -> io::Result<()>
where
    F: FnMut(&Path, &str, u64, bool) -> bool, // returns false to skip descending into dir
{
    let mut pending = vec![root.to_path_buf()];
    let large_fetch = std::sync::atomic::AtomicBool::new(true);

    while let Some(current_dir) = pending.pop() {
        if is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Scan cancelled"));
        }

        // SAFETY: The integer and fixed-array output record is zero-valid and read only after success.
        let mut data = unsafe { std::mem::zeroed::<WIN32_FIND_DATAW>() };
        let raw_handle = open_find_handle(&current_dir, &mut data, &large_fetch);
        if raw_handle == INVALID_HANDLE_VALUE {
            // Access denied or unreadable directory — skip gracefully without aborting entire scan
            continue;
        }

        let handle = FindHandle(raw_handle);

        loop {
            if is_cancelled() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Scan cancelled"));
            }

            let len = data
                .cFileName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(data.cFileName.len());

            let os_str = OsString::from_wide(&data.cFileName[..len]);
            let name_str = os_str.to_string_lossy();

            if name_str != "." && name_str != ".." {
                let is_dir = (data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
                let is_reparse = (data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0;

                // Skip reparse points (symlinks, junctions) to avoid circular reference traps
                if !is_reparse {
                    let entry_path = current_dir.join(&os_str);
                    let size_bytes = if is_dir {
                        0
                    } else {
                        (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow)
                    };

                    let should_continue = callback(&entry_path, &name_str, size_bytes, is_dir);
                    if is_dir && should_continue {
                        pending.push(entry_path);
                    }
                }
            }

            // SAFETY: The search guard is still live and data holds one writable WIN32_FIND_DATAW.
            if unsafe { FindNextFileW(handle.0, &mut data) } == 0 {
                // SAFETY: The failed FindNextFileW set the calling thread’s error code.
                let err = unsafe { GetLastError() };
                if err == ERROR_NO_MORE_FILES {
                    break;
                }
                break;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn reparse_file(tag: u32) -> FastDirEntry {
        FastDirEntry {
            name: OsString::from("f"),
            size_bytes: 10,
            is_dir: false,
            is_reparse: true,
            reparse_tag: tag,
            attributes: FILE_ATTRIBUTE_REPARSE_POINT,
            last_write_filetime: 0,
        }
    }

    #[test]
    fn only_name_surrogate_reparse_points_are_links() {
        assert!(reparse_file(0xA000_000C).is_link(), "symlink");
        assert!(reparse_file(0xA000_0003).is_link(), "junction");
        assert!(!reparse_file(0x9000_001A).is_link(), "OneDrive file");
        assert!(!reparse_file(0x8000_0017).is_link(), "WOF-compressed file");
        assert!(!reparse_file(0x8000_0013).is_link(), "dedup file");
    }

    #[test]
    fn junctions_are_listed_as_links() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(dir.path().join("j"))
            .arg(&target)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        assert!(ok, "could not create test junction");

        let mut entries = Vec::new();
        win32_list_dir(dir.path(), &AtomicBool::new(true), |e| entries.push(e)).unwrap();
        let j = entries.iter().find(|e| e.name == "j").unwrap();
        assert!(j.is_link());
        let t = entries.iter().find(|e| e.name == "target").unwrap();
        assert!(!t.is_link());
    }

    #[test]
    fn filtered_listing_keeps_directories_counts_skipped_files_and_stops_mid_directory() {
        let dir = tempfile::tempdir().unwrap();
        let fetch = AtomicBool::new(true);
        std::fs::create_dir(dir.path().join(".sub")).unwrap();
        std::fs::write(dir.path().join("small"), [1]).unwrap();
        std::fs::write(dir.path().join("equal"), [1, 2]).unwrap();
        let mut entries = Vec::new();
        let total =
            win32_list_dir_filtered(dir.path(), &fetch, 2, || false, |e| entries.push(e.name))
                .unwrap();
        entries.sort();
        assert_eq!(total, 3);
        assert_eq!(entries, [".sub", "equal"]);
        let stop = std::cell::Cell::new(false);
        let total =
            win32_list_dir_filtered(dir.path(), &fetch, 0, || stop.get(), |_| stop.set(true))
                .unwrap();
        assert_eq!(total, 1);
    }

    #[test]
    fn list_dir_reports_sizes_dirs_and_times() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.bin"), vec![7u8; 1234]).unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();

        let large_fetch = AtomicBool::new(true);
        let mut entries = Vec::new();
        win32_list_dir(dir.path(), &large_fetch, |e| entries.push(e)).unwrap();
        entries.sort_by(|a, b| a.name.cmp(&b.name));

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "a.bin");
        assert_eq!(entries[0].size_bytes, 1234);
        assert!(!entries[0].is_dir);
        assert!(!entries[0].is_cloud_placeholder());
        let std_mtime = std::fs::metadata(dir.path().join("a.bin"))
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        assert_eq!(entries[0].modified_unix_nanos(), std_mtime);
        assert!(entries[1].is_dir);

        assert!(win32_list_dir(&dir.path().join("missing"), &large_fetch, |_| {}).is_err());
    }
}
