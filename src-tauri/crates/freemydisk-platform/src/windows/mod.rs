pub mod applications;
pub mod disk_cleanup;
pub mod file_layout;
pub mod maintenance;
pub mod optimization;
pub mod privacy;
pub mod recycle_bin;
pub mod restart_manager;
pub mod startup;
pub mod usn_scan;
pub mod win32_fast_scan;

pub use crate::{io_priority, memory, power, storage_optim};

use crate::traits::{
    EmergencyRescueSummary, ExplorerSettings, FileIdentity, HibernationInfo, MaintenanceTaskKind,
    PagingFileInfo, PendingRebootDeletion, PlatformApplications, PlatformElevation, PlatformError,
    PlatformFilesystem, PlatformIoPriority, PlatformOptimization, PlatformPrivacy,
    PlatformRebootQueue, PlatformStartup, PlatformSystemMaintenance, RawBrowserProfile,
    RawInstalledApp, RawRunningProcess, RawStartupEntry, RawUwpApp, SystemVitals,
};
use fs4::fs_std::FileExt;
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::{
    GetFileAttributesW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, SetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS, IDLE_PRIORITY_CLASS,
    NORMAL_PRIORITY_CLASS,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use winreg::{
    enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_MULTI_SZ},
    RegKey, RegValue,
};

pub struct WindowsPlatform;

impl Default for WindowsPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsPlatform {
    pub fn new() -> Self {
        Self
    }

    pub fn get_system_vitals(&self) -> Result<SystemVitals, PlatformError> {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

        let mut mem = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            dwMemoryLoad: 0,
            ullTotalPhys: 0,
            ullAvailPhys: 0,
            ullTotalPageFile: 0,
            ullAvailPageFile: 0,
            ullTotalVirtual: 0,
            ullAvailVirtual: 0,
            ullAvailExtendedVirtual: 0,
        };

        // SAFETY: mem has the required dwLength and is exclusively borrowed for the call.
        unsafe {
            GlobalMemoryStatusEx(&mut mem);
        }

        let total_ram_bytes = mem.ullTotalPhys;
        let available_ram_bytes = mem.ullAvailPhys;
        let used_ram_bytes = total_ram_bytes.saturating_sub(available_ram_bytes);
        let memory_load_percent = mem.dwMemoryLoad;

        // Read real OS name and version from registry dynamically.
        // On Windows 11, Microsoft retains ProductName as "Windows 10 ..." for legacy application compatibility.
        // We dynamically inspect CurrentBuild / CurrentBuildNumber: if build >= 22000, it is genuinely Windows 11.
        let os_name = {
            let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
            if let Ok(key) = hklm.open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion") {
                let raw_name: String = key
                    .get_value("ProductName")
                    .unwrap_or_else(|_| "Windows".to_string());
                let build_str: String = key
                    .get_value("CurrentBuildNumber")
                    .or_else(|_| key.get_value("CurrentBuild"))
                    .unwrap_or_default();
                let build_num: u32 = build_str.parse().unwrap_or(0);
                let display_version: Option<String> = key.get_value("DisplayVersion").ok();

                let mut name = if build_num >= 22000 && raw_name.contains("Windows 10") {
                    raw_name.replace("Windows 10", "Windows 11")
                } else {
                    raw_name
                };

                if let Some(dv) = display_version {
                    if !dv.trim().is_empty() && !name.contains(&dv) {
                        name = format!("{} ({})", name, dv.trim());
                    }
                }
                name
            } else {
                "Windows".to_string()
            }
        };

        let computer_name =
            std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_string());
        let cpu_cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);

        Ok(SystemVitals {
            total_ram_bytes,
            available_ram_bytes,
            used_ram_bytes,
            memory_load_percent,
            os_name,
            computer_name,
            cpu_cores,
        })
    }
}

fn remove_cache_file(path: &Path) -> std::io::Result<u64> {
    let meta = match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        other => other?,
    };
    if crate::traits::is_link_or_reparse_point(path) {
        return Ok(0);
    }
    match std::fs::remove_file(path) {
        Ok(()) => Ok(meta.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e),
    }
}

impl PlatformFilesystem for WindowsPlatform {
    #[allow(
        clippy::permissions_set_readonly_false,
        reason = "Windows uses this to clear FILE_ATTRIBUTE_READONLY"
    )]
    fn trash_path(&self, path: &Path) -> Result<(), PlatformError> {
        // Resolve only the parent folder. Canonicalizing the whole path would follow
        // a symlink or junction and send its target (real user data) to the bin.
        let clean = crate::traits::link_preserving_path(path);
        // `set_permissions` follows links, so a link's target is never changed.
        if !crate::traits::is_link_or_reparse_point(&clean) {
            if let Ok(metadata) = std::fs::symlink_metadata(&clean) {
                let mut permissions = metadata.permissions();
                if permissions.readonly() {
                    permissions.set_readonly(false);
                    std::fs::set_permissions(&clean, permissions)?;
                }
            }
        }
        trash::delete(&clean).map_err(|e| {
            PlatformError::TrashUnavailable(format!(
                "Failed to send '{}' to Recycle Bin: {}",
                clean.display(),
                e
            ))
        })
    }

    fn is_cloud_placeholder(&self, path: &Path) -> Result<bool, PlatformError> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: wide contains the path and a trailing NUL for the duration of the query.
        let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
        if attrs == u32::MAX {
            return Ok(false);
        }

        const FILE_ATTRIBUTE_OFFLINE_CONST: u32 = 0x00001000;

        let is_placeholder = (attrs & FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS != 0)
            || (attrs & FILE_ATTRIBUTE_RECALL_ON_OPEN != 0)
            || (attrs & FILE_ATTRIBUTE_OFFLINE_CONST != 0);

        if is_placeholder {
            return Ok(true);
        }

        // Check cloud reparse tags if reparse point
        if (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            use windows_sys::Win32::Storage::FileSystem::{
                FindClose, FindFirstFileW, WIN32_FIND_DATAW,
            };
            // SAFETY: WIN32_FIND_DATAW is a zero-valid output record and wide is a terminated path.
            let mut find_data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
            let handle = unsafe { FindFirstFileW(wide.as_ptr(), &mut find_data) };
            if handle != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
                // SAFETY: This search handle is valid and is consumed exactly once.
                unsafe { FindClose(handle) };
                let tag = find_data.dwReserved0;
                const IO_REPARSE_TAG_CLOUD: u32 = 0x9000001A;
                const IO_REPARSE_TAG_CLOUD_1: u32 = 0x9000101A;
                const IO_REPARSE_TAG_ONEDRIVE: u32 = 0x80000021;
                const IO_REPARSE_TAG_PROJFS: u32 = 0x9000001C;
                if tag == IO_REPARSE_TAG_CLOUD
                    || tag == IO_REPARSE_TAG_CLOUD_1
                    || tag == IO_REPARSE_TAG_ONEDRIVE
                    || tag == IO_REPARSE_TAG_PROJFS
                {
                    return Ok(true);
                }
            }
        }

        Ok(false)
    }

    fn get_file_identity(&self, path: &Path) -> Result<FileIdentity, PlatformError> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;

        let handle = file.as_raw_handle() as HANDLE;
        // SAFETY: The live File owns the handle and the zeroed output contains only integer fields.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };

        // SAFETY: The File remains open and info is exclusively writable.
        let success = unsafe { GetFileInformationByHandle(handle, &mut info) };
        if success == 0 {
            return Err(PlatformError::Io(std::io::Error::last_os_error()));
        }

        let is_reparse = (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
        let file_index = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);

        Ok(FileIdentity {
            device_id: info.dwVolumeSerialNumber as u64,
            file_index,
            link_count: info.nNumberOfLinks,
            is_reparse_or_symlink: is_reparse,
        })
    }

    fn acquire_cross_process_lock(
        &self,
        lock_path: &Path,
    ) -> Result<Box<dyn std::any::Any + Send + Sync>, PlatformError> {
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;

        match file.try_lock_exclusive() {
            Ok(()) => Ok(Box::new(file)),
            Err(_) => Err(PlatformError::LockBusy),
        }
    }

    fn list_volumes(&self) -> Result<Vec<crate::traits::StorageVolumeInfo>, PlatformError> {
        use windows_sys::Win32::Storage::FileSystem::{
            GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
        };

        let mut volumes = Vec::new();
        // SAFETY: GetLogicalDrives takes no pointers or handles.
        let mask = unsafe { GetLogicalDrives() };
        for i in 0..26 {
            if (mask & (1 << i)) != 0 {
                let drive_letter = (b'A' + i as u8) as char;
                let root_str = format!("{}:\\", drive_letter);
                let wide_root: Vec<u16> =
                    root_str.encode_utf16().chain(std::iter::once(0)).collect();

                // SAFETY: wide_root is a live NUL-terminated drive root.
                let drive_type = unsafe { GetDriveTypeW(wide_root.as_ptr()) };
                let is_removable = drive_type == 2; // DRIVE_REMOVABLE

                let mut free_bytes: u64 = 0;
                let mut total_bytes: u64 = 0;
                let mut total_free: u64 = 0;

                // SAFETY: The root string and all three distinct u64 outputs live through the call.
                let success = unsafe {
                    GetDiskFreeSpaceExW(
                        wide_root.as_ptr(),
                        &mut free_bytes,
                        &mut total_bytes,
                        &mut total_free,
                    )
                };

                if success != 0 && total_bytes > 0 {
                    let mut vol_name_buf: [u16; 260] = [0; 260];
                    let mut fs_name_buf: [u16; 260] = [0; 260];

                    // SAFETY: Both UTF-16 buffers are writable for their stated capacities and unused outputs are null.
                    unsafe {
                        GetVolumeInformationW(
                            wide_root.as_ptr(),
                            vol_name_buf.as_mut_ptr(),
                            vol_name_buf.len() as u32,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            fs_name_buf.as_mut_ptr(),
                            fs_name_buf.len() as u32,
                        );
                    }

                    let vol_name = String::from_utf16_lossy(&vol_name_buf)
                        .trim_matches(char::from(0))
                        .to_string();
                    let fs_name = String::from_utf16_lossy(&fs_name_buf)
                        .trim_matches(char::from(0))
                        .to_string();

                    volumes.push(crate::traits::StorageVolumeInfo {
                        mount_point: root_str,
                        volume_name: if vol_name.is_empty() {
                            format!("Local Disk ({}:)", drive_letter)
                        } else {
                            vol_name
                        },
                        total_bytes,
                        available_bytes: free_bytes,
                        file_system: if fs_name.is_empty() {
                            "NTFS".to_string()
                        } else {
                            fs_name
                        },
                        is_removable,
                    });
                }
            }
        }

        Ok(volumes)
    }

    fn refresh_shell(&self) -> Result<(), PlatformError> {
        // SAFETY: SHCNE_ASSOCCHANGED takes no item identifiers.
        unsafe {
            windows_sys::Win32::UI::Shell::SHChangeNotify(
                windows_sys::Win32::UI::Shell::SHCNE_ASSOCCHANGED as i32,
                windows_sys::Win32::UI::Shell::SHCNF_IDLIST,
                std::ptr::null(),
                std::ptr::null(),
            );
        }
        Ok(())
    }
}

const SESSION_MANAGER_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager";
const PENDING_RENAME_VAL: &str = "PendingFileRenameOperations";

// PendingFileRenameOperations stores source/target pairs. An empty target means deletion.
fn pending_pairs(value: &RegValue) -> Result<Vec<(String, String)>, PlatformError> {
    let malformed =
        || PlatformError::OperationFailed("Invalid PendingFileRenameOperations data".into());
    if value.vtype != REG_MULTI_SZ || value.bytes.len() % 2 != 0 {
        return Err(malformed());
    }
    let units: Vec<_> = value
        .bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    if !units.ends_with(&[0, 0]) {
        return Err(malformed());
    }
    let mut strings = units[..units.len() - 1].split(|u| *u == 0);
    let mut pairs = Vec::new();
    while let Some(source) = strings.next() {
        if source.is_empty() {
            if strings.any(|s| !s.is_empty()) {
                return Err(malformed());
            }
            break;
        }
        let target = strings.next().ok_or_else(malformed)?;
        pairs.push((
            String::from_utf16(source).map_err(|_| malformed())?,
            String::from_utf16(target).map_err(|_| malformed())?,
        ));
    }
    Ok(pairs)
}

fn pending_value(pairs: &[(String, String)]) -> RegValue {
    let mut bytes = Vec::new();
    for (source, target) in pairs {
        for s in [source, target] {
            bytes.extend(s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        }
    }
    if pairs.is_empty() {
        bytes.extend([0, 0]);
    }
    bytes.extend([0, 0]);
    RegValue {
        bytes,
        vtype: REG_MULTI_SZ,
    }
}

fn pending_operations(key: &RegKey) -> Result<Vec<(String, String)>, PlatformError> {
    match key.get_raw_value(PENDING_RENAME_VAL) {
        Ok(value) => pending_pairs(&value),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

impl PlatformRebootQueue for WindowsPlatform {
    fn list_pending_deletions(&self) -> Result<Vec<PendingRebootDeletion>, PlatformError> {
        let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(SESSION_MANAGER_KEY)?;
        let mut pending = Vec::new();
        for (source, target) in pending_operations(&key)? {
            if !target.is_empty() {
                continue;
            }
            let path = PathBuf::from(source.trim_start_matches(r"\??\"));
            pending.push(PendingRebootDeletion {
                size_bytes: std::fs::metadata(&path).map(|m| m.len()).ok(),
                path,
                scheduled_at: None,
                holding_process: None,
            });
        }
        Ok(pending)
    }

    fn cancel_pending_deletion(&self, path: &Path) -> Result<(), PlatformError> {
        let key = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(SESSION_MANAGER_KEY, KEY_READ | KEY_SET_VALUE)
            .map_err(|e| {
                PlatformError::ElevationRequired(format!(
                    "Cannot open the reboot queue for writing: {e}"
                ))
            })?;
        let mut pairs = pending_operations(&key)?;
        let original = pairs.len();
        let requested = path.to_string_lossy();
        pairs.retain(|(source, target)| {
            !target.is_empty()
                || !source
                    .trim_start_matches(r"\??\")
                    .eq_ignore_ascii_case(&requested)
        });
        if pairs.len() != original {
            key.set_raw_value(PENDING_RENAME_VAL, &pending_value(&pairs))?;
        }
        Ok(())
    }
}

pub fn is_elevated_windows() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: The token is checked before use, elevation has its exact byte size and the token is closed once.
    unsafe {
        let mut token_handle: windows_sys::Win32::Foundation::HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_handle) == 0 {
            return false;
        }

        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut return_length: u32 = 0;
        let result = GetTokenInformation(
            token_handle,
            TokenElevation,
            &mut elevation as *mut TOKEN_ELEVATION as *mut std::ffi::c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut return_length,
        );

        CloseHandle(token_handle);

        result != 0 && elevation.TokenIsElevated != 0
    }
}

impl PlatformElevation for WindowsPlatform {
    fn is_elevated(&self) -> bool {
        is_elevated_windows()
    }
}

impl PlatformIoPriority for WindowsPlatform {
    fn set_background_idle_priority(&self) -> Result<(), PlatformError> {
        // SAFETY: The current-process pseudo-handle is valid for SetPriorityClass and is never closed.
        let handle = unsafe { GetCurrentProcess() };
        let success = unsafe { SetPriorityClass(handle, IDLE_PRIORITY_CLASS) };
        if success == 0 {
            return Err(PlatformError::Io(std::io::Error::last_os_error()));
        }
        Ok(())
    }

    fn set_below_normal_priority(&self) -> Result<(), PlatformError> {
        // SAFETY: The current-process pseudo-handle is valid for SetPriorityClass and is never closed.
        let handle = unsafe { GetCurrentProcess() };
        let success = unsafe { SetPriorityClass(handle, BELOW_NORMAL_PRIORITY_CLASS) };
        if success == 0 {
            return Err(PlatformError::Io(std::io::Error::last_os_error()));
        }
        Ok(())
    }

    fn set_normal_priority(&self) -> Result<(), PlatformError> {
        // SAFETY: The current-process pseudo-handle is valid for SetPriorityClass and is never closed.
        let handle = unsafe { GetCurrentProcess() };
        let success = unsafe { SetPriorityClass(handle, NORMAL_PRIORITY_CLASS) };
        if success == 0 {
            return Err(PlatformError::Io(std::io::Error::last_os_error()));
        }
        Ok(())
    }

    fn seconds_since_last_input(&self) -> Result<u64, PlatformError> {
        // SAFETY: LASTINPUTINFO is integer-only and its size is initialized before the query.
        let mut lii: LASTINPUTINFO = unsafe { std::mem::zeroed() };
        lii.cbSize = std::mem::size_of::<LASTINPUTINFO>() as u32;

        // SAFETY: lii is a writable LASTINPUTINFO with cbSize set.
        let success = unsafe { GetLastInputInfo(&mut lii) };
        if success == 0 {
            return Err(PlatformError::Io(std::io::Error::last_os_error()));
        }

        // SAFETY: GetTickCount has no arguments or caller-owned resources.
        let tick = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount() };
        let elapsed_ms = tick.saturating_sub(lii.dwTime);
        Ok((elapsed_ms / 1000) as u64)
    }
}

impl PlatformStartup for WindowsPlatform {
    fn list_startup_entries(&self) -> Result<Vec<RawStartupEntry>, PlatformError> {
        startup::WindowsStartupHandler::new().list_startup_entries()
    }

    fn set_startup_entry_state(
        &self,
        entry_id: &str,
        enable: crate::traits::SettingState,
    ) -> Result<(), PlatformError> {
        startup::WindowsStartupHandler::new().set_startup_entry_state(entry_id, enable)
    }

    fn delete_startup_entry(&self, entry_id: &str) -> Result<(), PlatformError> {
        startup::WindowsStartupHandler::new().delete_startup_entry(entry_id)
    }
}

impl PlatformApplications for WindowsPlatform {
    fn list_installed_apps(&self) -> Result<Vec<RawInstalledApp>, PlatformError> {
        applications::WindowsApplicationsHandler::new().list_installed_apps()
    }

    fn list_running_processes(&self) -> Result<Vec<RawRunningProcess>, PlatformError> {
        applications::WindowsApplicationsHandler::new().list_running_processes()
    }

    fn get_locking_processes(&self, path: &Path) -> Result<Vec<RawRunningProcess>, PlatformError> {
        applications::WindowsApplicationsHandler::new().get_locking_processes(path)
    }

    fn terminate_process(&self, pid: u32) -> Result<(), PlatformError> {
        applications::WindowsApplicationsHandler::new().terminate_process(pid)
    }

    fn launch_uninstaller(&self, uninstall_string: &str) -> Result<(), PlatformError> {
        applications::WindowsApplicationsHandler::new().launch_uninstaller(uninstall_string)
    }

    fn launch_silent_uninstaller(
        &self,
        uninstall_string: &str,
        install_dir: Option<&str>,
    ) -> Result<(), PlatformError> {
        applications::WindowsApplicationsHandler::new()
            .launch_silent_uninstaller(uninstall_string, install_dir)
    }

    fn run_uninstaller_and_wait(
        &self,
        uninstall_string: &str,
        elevate: bool,
        timeout: std::time::Duration,
        stop: &std::sync::atomic::AtomicBool,
        started: &dyn Fn(),
    ) -> Result<crate::traits::UninstallerOutcome, PlatformError> {
        applications::WindowsApplicationsHandler::new().run_uninstaller_and_wait(
            uninstall_string,
            elevate,
            timeout,
            stop,
            started,
        )
    }

    fn list_uwp_apps(&self) -> Result<Vec<RawUwpApp>, PlatformError> {
        applications::WindowsApplicationsHandler::new().list_uwp_apps()
    }

    fn uninstall_uwp_app(&self, package_full_name: &str) -> Result<(), PlatformError> {
        applications::WindowsApplicationsHandler::new().uninstall_uwp_app(package_full_name)
    }
}

impl PlatformSystemMaintenance for WindowsPlatform {
    fn execute_maintenance_task(&self, task: MaintenanceTaskKind) -> Result<String, PlatformError> {
        maintenance::WindowsSystemMaintenanceHandler::new().execute_maintenance_task(task)
    }

    fn execute_emergency_rescue(&self) -> Result<EmergencyRescueSummary, PlatformError> {
        maintenance::WindowsSystemMaintenanceHandler::new().execute_emergency_rescue()
    }
}

impl PlatformPrivacy for WindowsPlatform {
    fn list_browser_profiles(&self) -> Result<Vec<RawBrowserProfile>, PlatformError> {
        privacy::WindowsPrivacyHandler::new().list_browser_profiles()
    }

    fn clean_system_activity_traces(&self) -> Result<u64, PlatformError> {
        privacy::WindowsPrivacyHandler::new().clean_system_activity_traces()
    }
}

impl PlatformOptimization for WindowsPlatform {
    fn get_hibernation_status(&self) -> Result<HibernationInfo, PlatformError> {
        optimization::WindowsOptimizationHandler::new().get_hibernation_status()
    }

    fn set_hibernation_state(
        &self,
        enable: crate::traits::SettingState,
    ) -> Result<(), PlatformError> {
        optimization::WindowsOptimizationHandler::new().set_hibernation_state(enable)
    }

    fn get_storage_sense_status(&self) -> Result<bool, PlatformError> {
        optimization::WindowsOptimizationHandler::new().get_storage_sense_status()
    }

    fn set_storage_sense_state(
        &self,
        enable: crate::traits::SettingState,
    ) -> Result<(), PlatformError> {
        optimization::WindowsOptimizationHandler::new().set_storage_sense_state(enable)
    }

    fn clean_delivery_optimization_cache(&self) -> Result<u64, PlatformError> {
        optimization::WindowsOptimizationHandler::new().clean_delivery_optimization_cache()
    }

    fn get_paging_file_info(&self) -> Result<PagingFileInfo, PlatformError> {
        optimization::WindowsOptimizationHandler::new().get_paging_file_info()
    }

    fn get_explorer_settings(&self) -> Result<ExplorerSettings, PlatformError> {
        optimization::WindowsOptimizationHandler::new().get_explorer_settings()
    }

    fn set_explorer_setting(
        &self,
        setting_key: &str,
        enable: crate::traits::SettingState,
    ) -> Result<(), PlatformError> {
        optimization::WindowsOptimizationHandler::new().set_explorer_setting(setting_key, enable)
    }

    fn trim_process_working_set(&self) -> Result<(), PlatformError> {
        optimization::WindowsOptimizationHandler::new().trim_process_working_set()
    }
}

use std::os::windows::ffi::OsStrExt;

#[cfg(test)]
mod reboot_queue_tests {
    use super::*;
    #[test]
    fn preserves_empty_targets_and_rejects_malformed_values() {
        let pairs = vec![
            ("one".into(), String::new()),
            ("two".into(), "new".into()),
            ("three".into(), String::new()),
        ];
        let mut data = pending_value(&pairs);
        assert_eq!(pending_pairs(&data).unwrap(), pairs);
        assert!(pending_pairs(&pending_value(&[])).unwrap().is_empty());
        data.bytes.pop();
        assert!(pending_pairs(&data).is_err());
        data.bytes.pop();
        data.bytes.truncate(6);
        assert!(pending_pairs(&data).is_err());
    }
}
