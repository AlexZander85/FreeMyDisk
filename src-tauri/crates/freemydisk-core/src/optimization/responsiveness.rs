//! Developer responsiveness tweaks with persistent Undo journal, live Windows
//! Memory Pressure monitoring (`K32GetPerformanceInfo` + PDH), safe RAM
//! working-set release (same-user/same-session + foreground exclusion), and
//! WSL2 page-cache reclamation.
//!
//! Adapted for DiskSpace (GPL-3.0) from:
//! - `TriptoAfsin/dev-cleaner` (MIT License) — responsiveness tweaks, JSONC/INI
//!   merging & surgical undo, PDH Memory Pressure thresholds, WSL cache drop.
//! - `harry0703/MangoDisk` (GPL-3.0) — safe `EmptyWorkingSet` with SID/session
//!   and foreground-window exclusion.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(target_os = "windows")]
fn hidden_cmd(prog: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(prog);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

pub(crate) fn diskspace_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("DiskSpace");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::debug!(
            "Could not pre-create DiskSpace data dir ({}): {e}",
            dir.display()
        );
    }
    dir
}

/// Real user home directory (prefers `C:\Users\<USERNAME>` if `%USERPROFILE%`
/// points inside an isolated profile like `AntigravityProfiles\*`).
fn user_home_dir() -> PathBuf {
    if let Some(up) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        let up_s = up.to_string_lossy();
        if !up_s.to_ascii_lowercase().contains("antigravityprofiles") {
            return up;
        }
    }
    if let Ok(user) = std::env::var("USERNAME") {
        let primary = PathBuf::from(format!(r"C:\Users\{user}"));
        if primary.is_dir() {
            return primary;
        }
    }
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Users\Default"))
}

fn roaming_app_data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if p.is_dir()
            && !dirs.iter().any(|x: &PathBuf| {
                x.to_string_lossy()
                    .eq_ignore_ascii_case(&p.to_string_lossy())
            })
        {
            dirs.push(p);
        }
    };
    if let Some(ad) = std::env::var_os("APPDATA").map(PathBuf::from) {
        push_unique(ad);
    }
    push_unique(user_home_dir().join("AppData").join("Roaming"));
    dirs
}

#[cfg(target_os = "windows")]
fn decode_oem_bytes(bytes: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP};
    if bytes.is_empty() {
        return String::new();
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.to_string();
    }
    // SAFETY: Passes valid byte slice and sized UTF-16 output buffer to MultiByteToWideChar.
    unsafe {
        let needed = MultiByteToWideChar(
            CP_OEMCP,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            std::ptr::null_mut(),
            0,
        );
        if needed <= 0 {
            return String::from_utf8_lossy(bytes).to_string();
        }
        let mut wide = vec![0u16; needed as usize];
        let written = MultiByteToWideChar(
            CP_OEMCP,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            wide.as_mut_ptr(),
            needed,
        );
        if written > 0 {
            String::from_utf16_lossy(&wide[..written as usize])
        } else {
            String::from_utf8_lossy(bytes).to_string()
        }
    }
}

// ---------------------------------------------------------------------------
// 1. Live Memory Pressure (K32GetPerformanceInfo + PDH)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PressureLevel {
    Low,
    Moderate,
    High,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopMemoryApp {
    pub name: String,
    pub process_count: usize,
    pub memory_bytes: u64,
    pub protected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryPressureSnapshot {
    pub timestamp: u64,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub avail_pct: f64,
    pub commit_used_bytes: u64,
    pub commit_limit_bytes: u64,
    pub commit_pct: f64,
    pub pages_in_per_sec: f64,
    pub pagefile_used_bytes: Option<u64>,
    pub level: PressureLevel,
    pub top_apps: Vec<TopMemoryApp>,
}

pub fn compute_pressure_level(commit_pct: f64, avail_pct: f64, pages_in: f64) -> PressureLevel {
    let tight = avail_pct < 20.0 || commit_pct >= 75.0;
    if commit_pct >= 90.0 || avail_pct < 5.0 || (tight && pages_in > 300.0) {
        PressureLevel::High
    } else if commit_pct >= 75.0 || avail_pct < 12.0 || (tight && pages_in > 60.0) {
        PressureLevel::Moderate
    } else {
        PressureLevel::Low
    }
}

#[cfg(target_os = "windows")]
mod pdh {
    use windows_sys::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
        PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetPerformanceInfo, PERFORMANCE_INFORMATION,
    };

    pub struct Reader {
        query: isize,
        pages: isize,
        pagefile: isize,
    }

    // SAFETY: PDH query/counter handles are only accessed behind a Mutex inside OnceLock.
    unsafe impl Send for Reader {}

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    impl Reader {
        pub fn new() -> Self {
            let mut r = Self {
                query: 0,
                pages: 0,
                pagefile: 0,
            };
            // SAFETY: Passes valid NUL-terminated UTF-16 counter paths and stack out-handles to PDH.
            unsafe {
                if PdhOpenQueryW(std::ptr::null(), 0, &mut r.query) == 0 {
                    let p = wide(r"\Memory\Pages Input/sec");
                    if PdhAddEnglishCounterW(r.query, p.as_ptr(), 0, &mut r.pages) != 0 {
                        r.pages = 0;
                    }
                    let f = wide(r"\Paging File(_Total)\% Usage");
                    if PdhAddEnglishCounterW(r.query, f.as_ptr(), 0, &mut r.pagefile) != 0 {
                        r.pagefile = 0;
                    }
                    PdhCollectQueryData(r.query);
                } else {
                    r.query = 0;
                }
            }
            r
        }

        fn value(&self, counter: isize) -> Option<f64> {
            if counter == 0 {
                return None;
            }
            // SAFETY: `counter` is non-zero from PdhAddEnglishCounterW and `v` is a stack out-struct.
            unsafe {
                let mut v: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
                (PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, std::ptr::null_mut(), &mut v)
                    == 0)
                    .then_some(v.Anonymous.doubleValue)
            }
        }

        pub fn sample(&mut self) -> (u64, u64, u64, u64, f64, Option<u64>) {
            // SAFETY: PERFORMANCE_INFORMATION is a plain POD struct zero-initialized with valid cb size.
            let mut pi: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
            pi.cb = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
            // SAFETY: `pi` is valid and `pi.cb` matches its size.
            let ok = unsafe { K32GetPerformanceInfo(&mut pi, pi.cb) } != 0;
            if self.query != 0 {
                // SAFETY: `self.query` is a live handle opened in Reader::new().
                unsafe { PdhCollectQueryData(self.query) };
            }
            if !ok {
                return (0, 0, 0, 0, 0.0, None);
            }
            let page = pi.PageSize as u64;
            let total = pi.PhysicalTotal as u64 * page;
            let avail = pi.PhysicalAvailable as u64 * page;
            let commit_used = pi.CommitTotal as u64 * page;
            let commit_limit = pi.CommitLimit as u64 * page;
            let pagefile_total = commit_limit.saturating_sub(total);
            let pages_in = self.value(self.pages).unwrap_or(0.0).max(0.0);
            let pagefile_used = self
                .value(self.pagefile)
                .filter(|_| pagefile_total > 0)
                .map(|pct| (pct.clamp(0.0, 100.0) / 100.0 * pagefile_total as f64) as u64);
            (
                total,
                avail,
                commit_used,
                commit_limit,
                pages_in,
                pagefile_used,
            )
        }
    }
}

#[cfg(target_os = "windows")]
fn top_memory_apps() -> Vec<TopMemoryApp> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut groups: HashMap<String, (usize, u64, bool)> = HashMap::new();
    // SAFETY: Toolhelp snapshot handle is validated and closed before return.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap != INVALID_HANDLE_VALUE && !snap.is_null() {
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let raw = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    let clean = raw
                        .strip_suffix(".exe")
                        .or_else(|| raw.strip_suffix(".EXE"))
                        .unwrap_or(&raw)
                        .to_string();
                    if let Some(mem) =
                        super::dev_runtime::process_working_set_bytes(entry.th32ProcessID)
                    {
                        let prot =
                            super::dev_runtime::is_protected_process(&clean, entry.th32ProcessID);
                        let g = groups.entry(clean).or_insert((0, 0, false));
                        g.0 += 1;
                        g.1 += mem;
                        g.2 |= prot;
                    }
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
    }

    let mut apps: Vec<TopMemoryApp> = groups
        .into_iter()
        .map(
            |(name, (process_count, memory_bytes, protected))| TopMemoryApp {
                name,
                process_count,
                memory_bytes,
                protected,
            },
        )
        .collect();
    apps.sort_by_key(|a| std::cmp::Reverse(a.memory_bytes));
    apps.truncate(6);
    apps
}

#[cfg(target_os = "windows")]
pub fn read_memory_pressure() -> MemoryPressureSnapshot {
    static READER: OnceLock<Mutex<pdh::Reader>> = OnceLock::new();
    let lock = READER.get_or_init(|| Mutex::new(pdh::Reader::new()));
    let (total, avail, commit_used, commit_limit, pages_in, pagefile_used) = lock
        .lock()
        .map(|mut r| r.sample())
        .unwrap_or((0, 0, 0, 0, 0.0, None));
    let commit_pct = if commit_limit > 0 {
        commit_used as f64 / commit_limit as f64 * 100.0
    } else {
        0.0
    };
    let avail_pct = if total > 0 {
        avail as f64 / total as f64 * 100.0
    } else {
        100.0
    };
    MemoryPressureSnapshot {
        timestamp: now_secs(),
        total_bytes: total,
        available_bytes: avail,
        avail_pct,
        commit_used_bytes: commit_used,
        commit_limit_bytes: commit_limit,
        commit_pct,
        pages_in_per_sec: pages_in,
        pagefile_used_bytes: pagefile_used,
        level: compute_pressure_level(commit_pct, avail_pct, pages_in),
        top_apps: top_memory_apps(),
    }
}

#[cfg(not(target_os = "windows"))]
pub fn read_memory_pressure() -> MemoryPressureSnapshot {
    MemoryPressureSnapshot {
        timestamp: now_secs(),
        total_bytes: 0,
        available_bytes: 0,
        avail_pct: 100.0,
        commit_used_bytes: 0,
        commit_limit_bytes: 0,
        commit_pct: 0.0,
        pages_in_per_sec: 0.0,
        pagefile_used_bytes: None,
        level: PressureLevel::Low,
        top_apps: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// 2. Safe RAM Working-Set Release (SID + Session + Foreground exclusion)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RamReleaseResult {
    pub trimmed_processes: u32,
    pub excluded_processes: u32,
    pub available_before_bytes: u64,
    pub available_after_bytes: u64,
    pub reclaimed_bytes: u64,
    pub foreground_excluded: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ForegroundPolicy {
    Protect,
    Include,
}

#[cfg(target_os = "windows")]
pub fn release_ram_working_sets(policy: ForegroundPolicy) -> Result<RamReleaseResult, String> {
    use std::mem::{size_of, size_of_val};
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, TokenSessionId, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32EmptyWorkingSet, K32GetPerformanceInfo, PERFORMANCE_INFORMATION,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: HandleGuard exclusively owns this valid Win32 handle.
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    struct Owner {
        user: Vec<usize>,
        session: u32,
    }
    impl Owner {
        fn read(process: HANDLE) -> Option<Self> {
            // SAFETY: Token handle is wrapped in HandleGuard; buffers are aligned and length-checked.
            unsafe {
                let mut token: HANDLE = null_mut();
                if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
                    return None;
                }
                let token = HandleGuard(token);
                let mut required = 0u32;
                GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut required);
                if !(size_of::<TOKEN_USER>() as u32..=65536).contains(&required) {
                    return None;
                }
                let mut user = vec![0usize; (required as usize).div_ceil(size_of::<usize>())];
                if GetTokenInformation(
                    token.0,
                    TokenUser,
                    user.as_mut_ptr().cast(),
                    required,
                    &mut required,
                ) == 0
                {
                    return None;
                }
                let mut session = 0u32;
                if GetTokenInformation(
                    token.0,
                    TokenSessionId,
                    (&mut session as *mut u32).cast(),
                    size_of_val(&session) as u32,
                    &mut required,
                ) == 0
                {
                    return None;
                }
                Some(Self { user, session })
            }
        }
        fn matches(&self, other: &Self) -> bool {
            // SAFETY: Both `user` allocations were filled by GetTokenInformation(TokenUser) with aligned TOKEN_USER headers.
            unsafe {
                self.session == other.session
                    && EqualSid(
                        (*(self.user.as_ptr().cast::<TOKEN_USER>())).User.Sid,
                        (*(other.user.as_ptr().cast::<TOKEN_USER>())).User.Sid,
                    ) != 0
            }
        }
    }

    fn image_path(process: HANDLE) -> Option<String> {
        let mut buf = vec![0u16; 2048];
        let mut len = buf.len() as u32;
        // SAFETY: `buf` holds `len` UTF-16 code units for QueryFullProcessImageNameW.
        if unsafe { QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len) } == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }

    fn norm(path: &str) -> String {
        path.strip_prefix(r"\\?\")
            .unwrap_or(path)
            .replace('/', r"\")
            .to_ascii_lowercase()
    }

    fn avail_bytes() -> u64 {
        // SAFETY: PERFORMANCE_INFORMATION is POD; cb is set to its exact size.
        let mut pi: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
        pi.cb = size_of::<PERFORMANCE_INFORMATION>() as u32;
        // SAFETY: `pi` is valid for K32GetPerformanceInfo.
        if unsafe { K32GetPerformanceInfo(&mut pi, pi.cb) } != 0 {
            pi.PhysicalAvailable as u64 * pi.PageSize as u64
        } else {
            0
        }
    }

    let before = avail_bytes();
    // SAFETY: GetCurrentProcess returns a pseudo-handle that does not need closing.
    let owner = Owner::read(unsafe { GetCurrentProcess() })
        .ok_or_else(|| "Не удалось прочитать токен текущего пользователя".to_string())?;

    let mut excluded_images: HashSet<String> = HashSet::new();
    let mut foreground_excluded = None;
    if policy == ForegroundPolicy::Protect {
        let mut fg_pid = 0u32;
        // SAFETY: Reads foreground HWND and writes its PID into stack-owned `fg_pid`.
        unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), &mut fg_pid);
        }
        if fg_pid > 4 {
            // SAFETY: Returned handle is checked for null and immediately wrapped in HandleGuard.
            let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, fg_pid) };
            if !h.is_null() {
                let guard = HandleGuard(h);
                if let Some(path) = image_path(guard.0) {
                    foreground_excluded = Path::new(&path)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string());
                    excluded_images.insert(norm(&path));
                }
            }
        }
    }

    let self_pid = std::process::id();
    let mut pids = Vec::new();
    // SAFETY: Snapshot handle is validated and closed; PROCESSENTRY32W has valid dwSize.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap != INVALID_HANDLE_VALUE && !snap.is_null() {
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    if entry.th32ProcessID > 4 && entry.th32ProcessID != self_pid {
                        pids.push(entry.th32ProcessID);
                    }
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
    }

    let mut trimmed = 0u32;
    let mut excluded_count = 0u32;
    for pid in pids {
        // SAFETY: Returned process handle is null-checked and closed by HandleGuard.
        let h = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA,
                0,
                pid,
            )
        };
        if h.is_null() {
            continue;
        }
        let guard = HandleGuard(h);
        let Some(other) = Owner::read(guard.0) else {
            continue;
        };
        if !owner.matches(&other) {
            continue;
        }
        let path = image_path(guard.0);
        if !excluded_images.is_empty() {
            let Some(ref p) = path else {
                excluded_count += 1;
                continue;
            };
            if excluded_images.contains(&norm(p)) {
                excluded_count += 1;
                continue;
            }
        }
        // SAFETY: `guard.0` is an open handle with PROCESS_SET_QUOTA owned by the current user/session.
        if unsafe { K32EmptyWorkingSet(guard.0) } != 0 {
            trimmed += 1;
        }
    }

    let after = avail_bytes();
    Ok(RamReleaseResult {
        trimmed_processes: trimmed,
        excluded_processes: excluded_count,
        available_before_bytes: before,
        available_after_bytes: after,
        reclaimed_bytes: after.saturating_sub(before),
        foreground_excluded,
    })
}

#[cfg(not(target_os = "windows"))]
pub fn release_ram_working_sets(_policy: ForegroundPolicy) -> Result<RamReleaseResult, String> {
    Err("Сброс рабочего набора RAM поддерживается только на Windows".into())
}

// ---------------------------------------------------------------------------
// 3. WSL2 Page-Cache Reclaim (without shutting down running containers/shells)
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
fn decode_wsl_output(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes.len() % 2 == 0 && bytes.iter().skip(1).step_by(2).any(|&b| b == 0)
    {
        let u16s: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u16s)
            .trim_start_matches('\u{feff}')
            .to_string()
    } else {
        String::from_utf8_lossy(bytes).to_string()
    }
}

#[cfg(target_os = "windows")]
pub fn reclaim_wsl_page_cache() -> Result<String, String> {
    let running_out = hidden_cmd("wsl")
        .args(["-l", "--running", "-q"])
        .output()
        .map_err(|e| format!("Не удалось запустить wsl.exe: {e}"))?;
    if !running_out.status.success() {
        return Err("WSL2 не установлен или не отвечает.".into());
    }
    let running: Vec<String> = decode_wsl_output(&running_out.stdout)
        .lines()
        .map(|l| l.trim().trim_matches('\0').to_string())
        .filter(|l| !l.is_empty())
        .collect();
    let Some(distro) = running
        .iter()
        .find(|d| !d.to_ascii_lowercase().starts_with("docker-desktop"))
        .or_else(|| running.first())
    else {
        return Err("Сейчас нет запущенных дистрибутивов WSL2.".into());
    };

    let script = "sync; echo 3 > /proc/sys/vm/drop_caches; echo 1 > /proc/sys/vm/compact_memory 2>/dev/null; true";
    let res = hidden_cmd("wsl")
        .args(["-d", distro, "-u", "root", "-e", "sh", "-c", script])
        .output()
        .map_err(|e| format!("Ошибка сброса кэша WSL: {e}"))?;
    if !res.status.success() {
        return Err(format!(
            "WSL отклонил сброс кэша: {}",
            String::from_utf8_lossy(&res.stderr).trim()
        ));
    }
    Ok(format!(
        "Страничный кэш Linux сброшен и сжат внутри «{distro}» — Windows вернёт освобождённую RAM в течение пары секунд."
    ))
}

#[cfg(not(target_os = "windows"))]
pub fn reclaim_wsl_page_cache() -> Result<String, String> {
    Err("WSL поддерживается только на Windows".into())
}

// ---------------------------------------------------------------------------
// 4. Reversible Developer Responsiveness Tweaks + Undo Journal
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponsivenessItem {
    pub id: String,
    pub title: String,
    pub evidence: String,
    pub impact: u8,
    pub note: String,
    /// "applied", "available", or "na"
    pub state: String,
    pub detail: String,
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponsivenessOverview {
    pub items: Vec<ResponsivenessItem>,
    pub good_chips: Vec<String>,
    pub journal: Vec<TuneJournalEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileUndoRecord {
    pub path: String,
    pub previous: Option<String>,
    pub written: String,
    #[serde(default)]
    pub added: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TuneUndoPayload {
    Wsl {
        path: String,
        previous: Option<String>,
        written: String,
        prev_reclaim: Option<String>,
        prev_sparse: Option<String>,
    },
    Editors {
        files: Vec<FileUndoRecord>,
    },
    Power {
        #[serde(default)]
        target_guid: String,
        previous_guid: String,
        previous_name: String,
    },
    Animations {
        client: bool,
        minimize: bool,
    },
    Transparency {
        previous: Option<u32>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuneJournalEntry {
    pub id: String,
    pub tweak: String,
    pub title: String,
    pub summary: String,
    pub applied_at: u64,
    pub undone_at: Option<u64>,
    pub undo_note: Option<String>,
    pub undo: TuneUndoPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuneActionResult {
    pub id: String,
    pub ok: bool,
    pub message: String,
    pub entry_id: Option<String>,
}

fn journal_file_path() -> PathBuf {
    diskspace_data_dir().join("tune-journal.json")
}

static TUNE_LOCK: Mutex<()> = Mutex::new(());

fn read_journal(path: &Path) -> Result<Vec<TuneJournalEntry>, String> {
    match read_existing_utf8(path)? {
        None => Ok(Vec::new()),
        Some(text) => {
            serde_json::from_str(&text).map_err(|e| format!("Ошибка журнала настроек: {e}"))
        }
    }
}

fn load_journal_from(path: &Path) -> Vec<TuneJournalEntry> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_journal_to(path: &Path, entries: &[TuneJournalEntry]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_vec_pretty(entries).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

// --- INI helpers for .wslconfig ---

fn newline_of(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn ini_section(line: &str) -> Option<String> {
    let l = line.trim().trim_start_matches('\u{feff}');
    (l.starts_with('[') && l.ends_with(']')).then(|| l[1..l.len() - 1].trim().to_ascii_lowercase())
}

pub fn ini_get(text: &str, section: &str, key: &str) -> Option<String> {
    let mut cur = String::new();
    for line in text.lines() {
        if let Some(s) = ini_section(line) {
            cur = s;
            continue;
        }
        if cur != section.to_ascii_lowercase() {
            continue;
        }
        let l = line.trim();
        if l.starts_with('#') || l.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = l.split_once('=') {
            if k.trim().eq_ignore_ascii_case(key) {
                return Some(v.split('#').next().unwrap_or("").trim().to_string());
            }
        }
    }
    None
}

pub fn ini_set(text: &str, section: &str, set: &[(&str, Option<&str>)]) -> String {
    let sec = section.to_ascii_lowercase();
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut done = vec![false; set.len()];
    let mut section_end: Option<usize> = None;
    let mut found_section = false;

    for line in text.lines() {
        if let Some(s) = ini_section(line) {
            if cur == sec {
                section_end = Some(out.len());
            }
            cur = s;
            if cur == sec {
                found_section = true;
            }
            out.push(line.to_string());
            continue;
        }
        if cur == sec {
            let l = line.trim();
            if let Some((k, _)) = l
                .split_once('=')
                .filter(|_| !l.starts_with('#') && !l.starts_with(';'))
            {
                if let Some(i) = set
                    .iter()
                    .position(|(key, _)| k.trim().eq_ignore_ascii_case(key))
                {
                    if done[i] {
                        continue;
                    }
                    done[i] = true;
                    if let Some(v) = set[i].1 {
                        out.push(format!("{}={}", set[i].0, v));
                    }
                    continue;
                }
            }
        }
        out.push(line.to_string());
    }

    if cur == sec && section_end.is_none() {
        let mut at = out.len();
        while at > 0 && out[at - 1].trim().is_empty() {
            at -= 1;
        }
        section_end = Some(at);
    }

    let missing: Vec<String> = set
        .iter()
        .enumerate()
        .filter(|(i, (_, v))| !done[*i] && v.is_some())
        .map(|(_, (k, v))| format!("{}={}", k, v.unwrap_or("")))
        .collect();

    if !missing.is_empty() {
        if found_section {
            let at = section_end.unwrap_or(out.len());
            for (n, m) in missing.into_iter().enumerate() {
                out.insert(at + n, m);
            }
        } else {
            while out.last().is_some_and(|l| l.trim().is_empty()) {
                out.pop();
            }
            if !out.is_empty() {
                out.push(String::new());
            }
            out.push(format!("[{section}]"));
            out.extend(missing);
        }
    }

    let nl = newline_of(text);
    let mut s = out.join(nl);
    s.push_str(nl);
    s
}

fn read_existing_utf8(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!(
            "Не удалось прочитать {} ({e}); файл не тронут во избежание порчи кодировки.",
            path.display()
        )),
    }
}

// --- JSONC helpers for VS Code / Cursor / Windsurf / VSCodium settings.json ---

fn blank_comments(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == b'"' {
            in_str = true;
            i += 1;
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                out[i] = b' ';
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                if b[i] != b'\n' {
                    out[i] = b' ';
                }
                i += 1;
            }
            for k in out.iter_mut().take((i + 2).min(b.len())).skip(i) {
                *k = b' ';
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn skip_str(b: &[u8], mut i: usize) -> Option<usize> {
    i += 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

fn skip_value(b: &[u8], i: usize) -> Option<usize> {
    match *b.get(i)? {
        b'"' => skip_str(b, i),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut j = i;
            while j < b.len() {
                match b[j] {
                    b'"' => {
                        j = skip_str(b, j)?;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(j + 1);
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            None
        }
        _ => {
            let mut j = i;
            while j < b.len() && !matches!(b[j], b',' | b'}' | b']') && !b[j].is_ascii_whitespace()
            {
                j += 1;
            }
            (j > i).then_some(j)
        }
    }
}

struct JsoncEntry {
    key: String,
    start: usize,
    value: (usize, usize),
}

fn jsonc_object(text: &str) -> Option<(usize, usize, Vec<JsoncEntry>)> {
    let clean = blank_comments(text);
    let b = clean.as_bytes();
    let bom = if clean.starts_with('\u{feff}') { 3 } else { 0 };
    let open = skip_ws(b, bom);
    if b.get(open) != Some(&b'{') {
        return None;
    }
    let mut entries = Vec::new();
    let mut i = open + 1;
    loop {
        i = skip_ws(b, i);
        match *b.get(i)? {
            b'}' => return Some((open, i, entries)),
            b',' => i += 1,
            b'"' => {
                let ke = skip_str(b, i)?;
                let key = clean[i + 1..ke - 1].to_string();
                let colon = skip_ws(b, ke);
                if b.get(colon) != Some(&b':') {
                    return None;
                }
                let vs = skip_ws(b, colon + 1);
                let ve = skip_value(b, vs)?;
                entries.push(JsoncEntry {
                    key,
                    start: i,
                    value: (vs, ve),
                });
                i = ve;
            }
            _ => return None,
        }
    }
}

pub fn jsonc_has_key(text: &str, key: &str) -> bool {
    jsonc_object(text).is_some_and(|(_, _, es)| es.iter().any(|e| e.key == key))
}

pub fn jsonc_insert(text: &str, entries: &[String]) -> Option<String> {
    let (open, close, existing) = jsonc_object(text)?;
    if entries.is_empty() {
        return Some(text.to_string());
    }
    let nl = newline_of(text);
    let indent = existing
        .first()
        .and_then(|e| {
            let line = text[..e.start].rfind('\n').map(|n| n + 1).unwrap_or(0);
            let pad = &text[line..e.start];
            (!pad.is_empty() && pad.bytes().all(|c| c == b' ' || c == b'\t'))
                .then(|| pad.to_string())
        })
        .unwrap_or_else(|| "  ".into());
    let empty = existing.is_empty();
    let mut block = String::new();
    for (i, e) in entries.iter().enumerate() {
        block.push_str(nl);
        block.push_str(&indent);
        block.push_str(e);
        if !(empty && i + 1 == entries.len()) {
            block.push(',');
        }
    }
    let mut out = String::with_capacity(text.len() + block.len() + 2);
    out.push_str(&text[..open + 1]);
    out.push_str(&block);
    if empty {
        let inner = text[open + 1..close].trim();
        out.push_str(nl);
        if !inner.is_empty() {
            out.push_str(&indent);
            out.push_str(inner);
            out.push_str(nl);
        }
        out.push_str(&text[close..]);
    } else {
        out.push_str(&text[open + 1..]);
    }
    Some(out)
}

fn squash_json_val(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_str = false;
    let mut esc = false;
    for c in value.chars() {
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
            out.push(c);
        } else if !c.is_whitespace() {
            out.push(c);
        }
    }
    out
}

pub fn jsonc_remove_key(text: &str, key: &str, expected_value: &str) -> Option<String> {
    let (_, _, entries) = jsonc_object(text)?;
    let idx = entries.iter().position(|e| e.key == key)?;
    let e = &entries[idx];
    if squash_json_val(&text[e.value.0..e.value.1]) != squash_json_val(expected_value) {
        return None;
    }
    let clean = blank_comments(text);
    let b = clean.as_bytes();
    let mut start = e.start;
    let mut end = e.value.1;
    let after = skip_ws(b, end);
    if b.get(after) == Some(&b',') {
        end = after + 1;
    } else if idx > 0 {
        let comma = skip_ws(b, entries[idx - 1].value.1);
        if b.get(comma) == Some(&b',') {
            start = comma;
        }
    }
    let line_start = text[..start].rfind('\n').map(|n| n + 1).unwrap_or(0);
    let tail = text[end..]
        .find('\n')
        .map(|n| end + n + 1)
        .unwrap_or(text.len());
    let own_line = start == e.start
        && text[line_start..start].trim().is_empty()
        && text[end..tail].trim().is_empty();
    let (from, to) = if own_line {
        (line_start, tail)
    } else {
        (start, end)
    };
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..from]);
    out.push_str(&text[to..]);
    Some(out)
}

// --- Tweak 1: .wslconfig ---

fn wsl_reclaim_enabled(text: &str) -> bool {
    let v = ini_get(text, "experimental", "autoMemoryReclaim")
        .or_else(|| ini_get(text, "wsl2", "autoMemoryReclaim"));
    v.is_some_and(|x| x.eq_ignore_ascii_case("dropcache") || x.eq_ignore_ascii_case("gradual"))
}

#[cfg(target_os = "windows")]
fn wsl_installed() -> bool {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(r"Software\Microsoft\Windows\CurrentVersion\Lxss", KEY_READ)
        .map(|k| k.enum_keys().flatten().next().is_some())
        .unwrap_or(false)
}

#[cfg(not(target_os = "windows"))]
fn wsl_installed() -> bool {
    false
}

fn wsl_tweak_item() -> ResponsivenessItem {
    let installed = wsl_installed();
    let path = user_home_dir().join(".wslconfig");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let applied = wsl_reclaim_enabled(&text);
    let mem = ini_get(&text, "wsl2", "memory");
    ResponsivenessItem {
        id: "wsl".into(),
        title: "Возврат RAM из WSL2 (autoMemoryReclaim + sparseVhd)".into(),
        evidence: if !installed {
            "WSL2 не установлен на этом ПК.".into()
        } else if applied {
            "WSL2 уже настроен возвращать неиспользуемый кэш Linux в Windows.".into()
        } else {
            format!(
                "WSL2 держит файловый кэш Linux в RAM до перезапуска{}.",
                mem.map(|m| format!(" (лимит: {m})"))
                    .unwrap_or_else(|| " (без лимита: до половины всей RAM)".into())
            )
        },
        impact: 3,
        note: "Применится после wsl --shutdown".into(),
        state: if !installed {
            "na"
        } else if applied {
            "applied"
        } else {
            "available"
        }
        .into(),
        detail: "Включает autoMemoryReclaim=dropCache (освобождает кэш Linux при простое) и sparseVhd=true (автоматическое сжатие vhdx при удалении файлов) в %USERPROFILE%\\.wslconfig. Ваши остальные настройки сохраняются.".into(),
        code: "[experimental]\nautoMemoryReclaim=dropCache\nsparseVhd=true".into(),
    }
}

fn plan_wsl_tweak(path: PathBuf) -> Result<(TuneUndoPayload, String), String> {
    let previous = read_existing_utf8(&path)?;
    let text = previous.as_deref().unwrap_or_default();
    let prev_reclaim = ini_get(text, "experimental", "autoMemoryReclaim");
    let prev_sparse = ini_get(text, "experimental", "sparseVhd");
    let written = ini_set(
        text,
        "experimental",
        &[
            ("autoMemoryReclaim", Some("dropCache")),
            ("sparseVhd", Some("true")),
        ],
    );
    Ok((
        TuneUndoPayload::Wsl {
            path: path.to_string_lossy().into(),
            previous,
            written,
            prev_reclaim,
            prev_sparse,
        },
        "Записаны autoMemoryReclaim=dropCache и sparseVhd=true в .wslconfig. Выполните wsl --shutdown для вступления в силу.".into(),
    ))
}

// --- Tweak 2: VS Code / Cursor / Windsurf / VSCodium settings.json ---

const EDITORS: &[(&str, &str)] = &[
    ("Code", "VS Code"),
    ("Code - Insiders", "VS Code Insiders"),
    ("Cursor", "Cursor"),
    ("Windsurf", "Windsurf"),
    ("VSCodium", "VSCodium"),
];

fn editor_entries() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "files.watcherExclude",
            r#"{ "**/.git/objects/**": true, "**/.git/subtree-cache/**": true, "**/.hg/store/**": true, "**/node_modules/**": true, "**/target/**": true, "**/.next/**": true, "**/dist/**": true }"#,
        ),
        (
            "search.exclude",
            r#"{ "**/node_modules": true, "**/bower_components": true, "**/*.code-search": true, "**/target": true, "**/.next": true, "**/dist": true }"#,
        ),
        ("typescript.tsserver.maxTsServerMemory", "4096"),
    ]
}

fn editor_settings_paths() -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for roaming in roaming_app_data_dirs() {
        for (dir, name) in EDITORS {
            let user_dir = roaming.join(dir).join("User");
            if user_dir.is_dir() {
                let settings = user_dir.join("settings.json");
                let key = settings.to_string_lossy().to_ascii_lowercase();
                if seen.insert(key) {
                    found.push(((*name).to_string(), settings));
                }
            }
        }
    }
    found
}

fn missing_editor_pairs(text: &str) -> Vec<(String, String)> {
    editor_entries()
        .into_iter()
        .filter(|(k, _)| !jsonc_has_key(text, k))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn editors_tweak_item() -> ResponsivenessItem {
    let found = editor_settings_paths();
    let mut pending = Vec::new();
    let mut names = Vec::new();
    for (name, path) in &found {
        names.push(name.as_str());
        let needs = match read_existing_utf8(path) {
            Ok(Some(t)) => jsonc_object(&t).is_some() && !missing_editor_pairs(&t).is_empty(),
            Ok(None) => true,
            Err(_) => false,
        };
        if needs {
            pending.push(name.as_str());
        }
    }
    let state = if found.is_empty() {
        "na"
    } else if pending.is_empty() {
        "applied"
    } else {
        "available"
    };
    ResponsivenessItem {
        id: "editors".into(),
        title: "Исключить node_modules / target / dist из слежения IDE".into(),
        evidence: if found.is_empty() {
            "Папки настроек VS Code, Cursor или Windsurf не найдены.".into()
        } else if pending.is_empty() {
            format!("{} уже исключают каталоги сборок и ограничивают tsserver.", names.join(", "))
        } else {
            format!(
                "{} индексируют файлы в node_modules, target и dist, а tsserver растёт без лимита.",
                pending.join(", ")
            )
        },
        impact: 2,
        note: "Перезагрузите окна редактора".into(),
        state: state.into(),
        detail: "Добавляет files.watcherExclude, search.exclude и лимит typescript.tsserver.maxTsServerMemory: 4096 в settings.json только если вы ещё не задали эти ключи. Сохраняет валидный JSON/JSONC и комментарии.".into(),
        code: editor_entries()
            .iter()
            .map(|(k, v)| format!("\"{k}\": {v}"))
            .collect::<Vec<_>>()
            .join(",\n"),
    }
}

fn plan_editors_tweak() -> Result<(TuneUndoPayload, String), String> {
    let mut files = Vec::new();
    let mut updated_names = Vec::new();
    for (name, path) in editor_settings_paths() {
        let original = match read_existing_utf8(&path) {
            Ok(t) => t,
            Err(_) => continue,
        };
        let text = original.as_deref().unwrap_or("{\n}\n");
        let missing = missing_editor_pairs(text);
        if missing.is_empty() {
            continue;
        }
        let entries: Vec<String> = missing
            .iter()
            .map(|(k, v)| format!("\"{k}\": {v}"))
            .collect();
        let Some(written) = jsonc_insert(text, &entries) else {
            continue;
        };
        files.push(FileUndoRecord {
            path: path.to_string_lossy().into(),
            previous: original,
            written,
            added: missing,
        });
        updated_names.push(name);
    }
    if files.is_empty() {
        return Err("Все найденные редакторы уже содержат эти настройки.".into());
    }
    Ok((
        TuneUndoPayload::Editors { files },
        format!(
            "Обновлены settings.json для: {}. Перезагрузите окна редактора.",
            updated_names.join(", ")
        ),
    ))
}

// --- Tweak 3: High Performance Power Plan ---

const HIGH_PERF_GUID: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";
const ULTIMATE_PERF_GUID: &str = "e9a42b02-d5df-448d-aa00-03f14749eb61";

#[derive(Debug, Clone)]
pub struct PowerPlan {
    pub guid: String,
    pub name: String,
    pub active: bool,
}

fn extract_guid(line: &str) -> Option<String> {
    line.split(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
        .find(|t| t.len() == 36 && t.matches('-').count() == 4)
        .map(|s| s.to_ascii_lowercase())
}

pub fn parse_powercfg_list(text: &str) -> Vec<PowerPlan> {
    let mut out: Vec<PowerPlan> = Vec::new();
    for line in text.lines() {
        let Some(guid) = extract_guid(line) else {
            continue;
        };
        let name = line
            .rsplit_once('(')
            .and_then(|(_, r)| r.split_once(')'))
            .map(|(n, _)| n.trim().to_string())
            .unwrap_or_default();
        let active = line.trim_end().ends_with('*');
        if let Some(p) = out.iter_mut().find(|p| p.guid == guid) {
            p.active |= active;
        } else {
            out.push(PowerPlan { guid, name, active });
        }
    }
    out
}

fn is_fast_plan(p: &PowerPlan) -> bool {
    p.guid == HIGH_PERF_GUID
        || p.guid == ULTIMATE_PERF_GUID
        || p.name.to_ascii_lowercase().contains("ultimate")
        || p.name.to_ascii_lowercase().contains("максимальн")
}

#[cfg(target_os = "windows")]
fn list_power_plans() -> Vec<PowerPlan> {
    let Ok(out) = hidden_cmd("powercfg").args(["/list"]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_powercfg_list(&decode_oem_bytes(&out.stdout))
}

#[cfg(not(target_os = "windows"))]
fn list_power_plans() -> Vec<PowerPlan> {
    Vec::new()
}

fn power_tweak_item() -> ResponsivenessItem {
    let plans = list_power_plans();
    let active = plans.iter().find(|p| p.active);
    let target = plans
        .iter()
        .find(|p| p.guid == HIGH_PERF_GUID)
        .or_else(|| plans.iter().find(|p| is_fast_plan(p)));
    let (state, evidence) = if active.is_some_and(is_fast_plan) {
        (
            "applied",
            format!(
                "Активна схема «{}».",
                active
                    .map(|a| a.name.as_str())
                    .unwrap_or("Высокая производительность")
            ),
        )
    } else if let Some(t) = target {
        (
            "available",
            format!(
                "Сейчас активна «{}»; схема «{}» удерживает частоты CPU при сборках.",
                active
                    .map(|a| a.name.as_str())
                    .unwrap_or("Сбалансированная"),
                t.name
            ),
        )
    } else {
        (
            "na",
            "На этом ПК доступна только схема «Сбалансированная» (Modern Standby).".into(),
        )
    };
    ResponsivenessItem {
        id: "power".into(),
        title: "Схема электропитания «Высокая производительность»".into(),
        evidence,
        impact: 1,
        note: "Без перезагрузки".into(),
        state: state.into(),
        detail: "Не даёт процессору сбрасывать частоты между короткими всплесками компиляции и тестов. Откат вернёт вашу прежнюю схему питания.".into(),
        code: format!(
            "powercfg /setactive {}",
            target.map(|t| t.guid.as_str()).unwrap_or(HIGH_PERF_GUID)
        ),
    }
}

fn plan_power_tweak() -> Result<(TuneUndoPayload, String), String> {
    let plans = list_power_plans();
    let active = plans
        .iter()
        .find(|p| p.active)
        .ok_or_else(|| "Не удалось определить активную схему питания.".to_string())?;
    let target = plans
        .iter()
        .find(|p| p.guid == HIGH_PERF_GUID)
        .or_else(|| plans.iter().find(|p| is_fast_plan(p)))
        .ok_or_else(|| "Схема «Высокая производительность» отсутствует на этом ПК.".to_string())?;
    Ok((
        TuneUndoPayload::Power {
            target_guid: target.guid.clone(),
            previous_guid: active.guid.clone(),
            previous_name: active.name.clone(),
        },
        format!(
            "Питание переключено с «{}» на «{}».",
            active.name, target.name
        ),
    ))
}

// --- Tweak 4: Window Animations (SystemParametersInfoW) ---

#[derive(Clone, Copy, Default)]
struct AnimationSettings {
    client: bool,
    minimize: bool,
}

#[cfg(target_os = "windows")]
mod spi {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, ANIMATIONINFO, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
        SPI_GETANIMATION, SPI_GETCLIENTAREAANIMATION, SPI_SETANIMATION, SPI_SETCLIENTAREAANIMATION,
    };

    pub fn get() -> Option<(bool, bool)> {
        // SAFETY: Passes stack-owned i32 and ANIMATIONINFO with exact cbSize to SystemParametersInfoW.
        unsafe {
            let mut client: i32 = 0;
            if SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&mut client as *mut i32).cast(),
                0,
            ) == 0
            {
                return None;
            }
            let mut ai = ANIMATIONINFO {
                cbSize: std::mem::size_of::<ANIMATIONINFO>() as u32,
                iMinAnimate: 0,
            };
            if SystemParametersInfoW(
                SPI_GETANIMATION,
                ai.cbSize,
                (&mut ai as *mut ANIMATIONINFO).cast(),
                0,
            ) == 0
            {
                return None;
            }
            Some((client != 0, ai.iMinAnimate != 0))
        }
    }

    pub fn set(settings: super::AnimationSettings) -> bool {
        let super::AnimationSettings { client, minimize } = settings;
        // SAFETY: SPI_SETCLIENTAREAANIMATION takes a BOOL cast to pointer; SPI_SETANIMATION takes a valid ANIMATIONINFO pointer.
        unsafe {
            let flags = SPIF_UPDATEINIFILE | SPIF_SENDCHANGE;
            let a = SystemParametersInfoW(
                SPI_SETCLIENTAREAANIMATION,
                0,
                (client as usize) as *mut _,
                flags,
            ) != 0;
            let mut ai = ANIMATIONINFO {
                cbSize: std::mem::size_of::<ANIMATIONINFO>() as u32,
                iMinAnimate: minimize as i32,
            };
            let b = SystemParametersInfoW(
                SPI_SETANIMATION,
                ai.cbSize,
                (&mut ai as *mut ANIMATIONINFO).cast(),
                flags,
            ) != 0;
            a && b
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod spi {
    pub fn get() -> Option<(bool, bool)> {
        None
    }
    pub fn set(_: super::AnimationSettings) -> bool {
        false
    }
}

fn animations_tweak_item() -> ResponsivenessItem {
    let cur = spi::get();
    let applied = cur.is_some_and(|(c, m)| !c && !m);
    ResponsivenessItem {
        id: "animations".into(),
        title: "Отключить лишние анимации окон и меню".into(),
        evidence: if applied {
            "Анимации сворачивания и элементов управления уже отключены.".into()
        } else {
            "Windows анимирует открытие, сворачивание и переключение каждого окна.".into()
        },
        impact: 1,
        note: "Без перезагрузки".into(),
        state: if cur.is_none() {
            "na"
        } else if applied {
            "applied"
        } else {
            "available"
        }
        .into(),
        detail: "Окна и меню появляются мгновенно — интерфейс ощущается быстрее при высокой нагрузке. Эквивалент настройки «Специальные возможности → Визуальные эффекты → Эффекты анимации».".into(),
        code: "SystemParametersInfoW(SPI_SETCLIENTAREAANIMATION, FALSE)\nSystemParametersInfoW(SPI_SETANIMATION, iMinAnimate = 0)".into(),
    }
}

// --- Tweak 5: Transparency Effects ---

#[cfg(target_os = "windows")]
fn read_transparency() -> Option<u32> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(
            r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            KEY_READ,
        )
        .ok()
        .and_then(|k| k.get_value::<u32, _>("EnableTransparency").ok())
}

#[cfg(not(target_os = "windows"))]
fn read_transparency() -> Option<u32> {
    None
}

#[cfg(target_os = "windows")]
fn write_transparency(val: Option<u32>) -> Result<(), String> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu
        .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .map_err(|e| e.to_string())?;
    match val {
        Some(v) => key
            .set_value("EnableTransparency", &v)
            .map_err(|e| e.to_string()),
        None => {
            let _ = key.delete_value("EnableTransparency");
            Ok(())
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn write_transparency(_val: Option<u32>) -> Result<(), String> {
    Err("Только Windows".into())
}

fn transparency_tweak_item() -> ResponsivenessItem {
    let applied = read_transparency() == Some(0);
    ResponsivenessItem {
        id: "transparency".into(),
        title: "Отключить эффекты прозрачности (Acrylic / Mica)".into(),
        evidence: if applied {
            "Эффекты прозрачности уже отключены.".into()
        } else {
            "Панель задач, Пуск и окна выполняют фоновое размытие композитором DWM.".into()
        },
        impact: 1,
        note: "Без перезагрузки".into(),
        state: if applied { "applied" } else { "available" }.into(),
        detail: "Заменяет размытие на сплошную заливку, слегка снижая нагрузку на GPU при множестве окон.".into(),
        code: r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\EnableTransparency = 0".into(),
    }
}

fn good_chips() -> Vec<String> {
    let mut chips = Vec::new();
    #[cfg(target_os = "windows")]
    {
        use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
        use winreg::RegKey;
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        if hklm
            .open_subkey_with_flags(
                r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers",
                KEY_READ,
            )
            .ok()
            .and_then(|k| k.get_value::<u32, _>("HwSchMode").ok())
            == Some(2)
        {
            chips.push("Аппаратное планирование GPU вкл.".into());
        }
        if Path::new(r"C:\pagefile.sys").exists() {
            chips.push("Файл подкачки активен".into());
        }
        if hklm
            .open_subkey_with_flags(r"SYSTEM\CurrentControlSet\Control\FileSystem", KEY_READ)
            .ok()
            .and_then(|k| k.get_value::<u32, _>("LongPathsEnabled").ok())
            == Some(1)
        {
            chips.push("Длинные пути (>260 симв.) вкл.".into());
        }
    }
    chips
}

pub fn get_responsiveness_overview() -> ResponsivenessOverview {
    let mut journal = load_journal_from(&journal_file_path());
    journal.reverse();
    ResponsivenessOverview {
        items: vec![
            wsl_tweak_item(),
            editors_tweak_item(),
            power_tweak_item(),
            animations_tweak_item(),
            transparency_tweak_item(),
        ],
        good_chips: good_chips(),
        journal,
    }
}

fn tweak_title(id: &str) -> &'static str {
    match id {
        "wsl" => "Возврат RAM из WSL2 (.wslconfig)",
        "editors" => "Исключение сборок в IDE (settings.json)",
        "power" => "Схема питания «Высокая производительность»",
        "animations" => "Отключение анимаций окон",
        "transparency" => "Отключение эффектов прозрачности",
        _ => "Твик",
    }
}

fn plan_tweak(id: &str) -> Result<(TuneUndoPayload, String), String> {
    match id {
        "wsl" => plan_wsl_tweak(user_home_dir().join(".wslconfig")),
        "editors" => plan_editors_tweak(),
        "power" => plan_power_tweak(),
        "animations" => spi::get()
            .map(|(client, minimize)| {
                (
                    TuneUndoPayload::Animations { client, minimize },
                    "Анимации окон и меню отключены.".into(),
                )
            })
            .ok_or_else(|| "Не удалось прочитать текущие настройки анимаций.".to_string()),
        "transparency" => Ok((
            TuneUndoPayload::Transparency {
                previous: read_transparency(),
            },
            "Эффекты прозрачности отключены.".into(),
        )),
        _ => Err(format!("Неизвестный твик: {id}")),
    }
}

fn write_tuned_file(path: &str, previous: &Option<String>, written: &str) -> Result<(), String> {
    let file = Path::new(path);
    if &read_existing_utf8(file)? != previous {
        return Err(format!("Файл изменился: {path}"));
    }
    let tmp = file.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, written)
        .and_then(|()| std::fs::rename(&tmp, file))
        .map_err(|e| format!("Ошибка записи {path}: {e}"))
}

fn commit_tweak(undo: &TuneUndoPayload) -> Result<(), String> {
    match undo {
        TuneUndoPayload::Wsl {
            path,
            previous,
            written,
            ..
        } => write_tuned_file(path, previous, written)?,
        TuneUndoPayload::Editors { files } => {
            for f in files {
                write_tuned_file(&f.path, &f.previous, &f.written)?;
            }
        }
        TuneUndoPayload::Power { target_guid, .. } => {
            #[cfg(target_os = "windows")]
            {
                let ok = hidden_cmd("powercfg")
                    .args(["/setactive", target_guid])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if !ok {
                    return Err("powercfg отклонил переключение схемы питания.".into());
                }
            }
        }
        TuneUndoPayload::Animations { .. } => {
            if !spi::set(AnimationSettings::default()) {
                return Err("Windows отклонила изменение анимаций.".into());
            }
        }
        TuneUndoPayload::Transparency { .. } => write_transparency(Some(0))?,
    }
    Ok(())
}

fn apply_with_journal(
    id: &str,
    path: &Path,
    plan: (TuneUndoPayload, String),
) -> Result<TuneActionResult, String> {
    let (undo, summary) = plan;
    let mut journal = read_journal(path)?;
    let entry_id = uuid::Uuid::new_v4().to_string();
    let index = journal.len();
    journal.push(TuneJournalEntry {
        id: entry_id.clone(),
        tweak: id.into(),
        title: tweak_title(id).into(),
        summary: "Применение не завершено. Доступен откат.".into(),
        applied_at: now_secs(),
        undone_at: None,
        undo_note: None,
        undo,
    });
    save_journal_to(path, &journal)?;
    let result = commit_tweak(&journal[index].undo);
    let ok = result.is_ok();
    let message = match result {
        Ok(()) => summary,
        Err(e) => format!("Применение прервано. Возможны частичные изменения, доступен откат. {e}"),
    };
    journal[index].summary = message.clone();
    save_journal_to(path, &journal)
        .map_err(|e| format!("План отката сохранён, статус не записан: {e}"))?;
    Ok(TuneActionResult {
        id: id.into(),
        ok,
        message,
        entry_id: Some(entry_id),
    })
}

pub fn apply_responsiveness_tweak(id: &str) -> TuneActionResult {
    let _guard = TUNE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    plan_tweak(id)
        .and_then(|plan| apply_with_journal(id, &journal_file_path(), plan))
        .unwrap_or_else(|message| TuneActionResult {
            id: id.into(),
            ok: false,
            message,
            entry_id: None,
        })
}

fn undo_editor_file(f: &FileUndoRecord) -> Result<String, String> {
    let path = Path::new(&f.path);
    let current = read_existing_utf8(path)?;
    if current.as_deref() == Some(f.written.as_str()) {
        match &f.previous {
            Some(p) => std::fs::write(path, p).map_err(|e| e.to_string())?,
            None => std::fs::remove_file(path).map_err(|e| e.to_string())?,
        }
        return Ok("восстановлен целиком".into());
    }
    let Some(cur) = current else {
        return Ok("файл уже удалён".into());
    };
    let mut text = cur;
    let mut changed = false;
    let mut kept = Vec::new();
    for (k, v) in &f.added {
        match jsonc_remove_key(&text, k, v) {
            Some(next) => {
                text = next;
                changed = true;
            }
            None if jsonc_has_key(&text, k) => kept.push(k.as_str()),
            None => {}
        }
    }
    if changed {
        std::fs::write(path, &text).map_err(|e| e.to_string())?;
    }
    if kept.is_empty() {
        Ok("удалены только добавленные нами ключи (ваши правки сохранены)".into())
    } else {
        Ok(format!(
            "удалены неизменённые ключи; оставлены изменённые вами: {}",
            kept.join(", ")
        ))
    }
}

pub fn undo_responsiveness_entry(entry_id: &str) -> Result<TuneActionResult, String> {
    let _guard = TUNE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    undo_from(&journal_file_path(), entry_id)
}

fn undo_from(jpath: &Path, entry_id: &str) -> Result<TuneActionResult, String> {
    let mut journal = read_journal(jpath)?;
    let entry = journal
        .iter_mut()
        .find(|e| e.id == entry_id)
        .ok_or_else(|| "Запись не найдена в журнале.".to_string())?;
    if entry.undone_at.is_some() {
        return Err("Это изменение уже отменено.".into());
    }

    let msg = match &entry.undo {
        TuneUndoPayload::Wsl {
            path,
            previous,
            written,
            prev_reclaim,
            prev_sparse,
        } => {
            let p = Path::new(path);
            let cur = read_existing_utf8(p)?;
            if cur.as_deref() == Some(written.as_str()) {
                match previous {
                    Some(old) => std::fs::write(p, old).map_err(|e| e.to_string())?,
                    None => std::fs::remove_file(p).map_err(|e| e.to_string())?,
                }
                "Файл .wslconfig полностью восстановлен. Выполните wsl --shutdown.".into()
            } else if let Some(cur) = cur {
                let mut restore = Vec::new();
                let mut conflicts = Vec::new();
                for (key, old) in [
                    ("autoMemoryReclaim", prev_reclaim.as_deref()),
                    ("sparseVhd", prev_sparse.as_deref()),
                ] {
                    let value = ini_get(&cur, "experimental", key);
                    if value == ini_get(written, "experimental", key) {
                        restore.push((key, old));
                    } else if value.as_deref() != old {
                        conflicts.push(key);
                    }
                }
                if !restore.is_empty() {
                    let restored = ini_set(&cur, "experimental", &restore);
                    std::fs::write(p, restored).map_err(|e| e.to_string())?;
                }
                if conflicts.is_empty() {
                    "Настройки WSL восстановлены.".into()
                } else {
                    format!("Сохранены ваши изменения: {}", conflicts.join(", "))
                }
            } else {
                "Файл .wslconfig уже удалён, не восстановлен.".into()
            }
        }
        TuneUndoPayload::Editors { files } => {
            let mut notes = Vec::new();
            for f in files {
                let note = undo_editor_file(f)?;
                notes.push(format!("{}: {note}", f.path));
            }
            format!("Настройки редакторов возвращены ({}).", notes.join("; "))
        }
        TuneUndoPayload::Power {
            previous_guid,
            previous_name,
            ..
        } => {
            #[cfg(target_os = "windows")]
            {
                let ok = hidden_cmd("powercfg")
                    .args(["/setactive", previous_guid])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if !ok {
                    return Err("powercfg отклонил возврат схемы питания.".into());
                }
            }
            format!("Возвращена схема питания «{previous_name}».")
        }
        TuneUndoPayload::Animations { client, minimize } => {
            if !spi::set(AnimationSettings {
                client: *client,
                minimize: *minimize,
            }) {
                return Err("Windows отклонила возврат анимаций.".into());
            }
            "Прежние настройки анимаций окон восстановлены.".into()
        }
        TuneUndoPayload::Transparency { previous } => {
            write_transparency(*previous)?;
            "Прежние настройки прозрачности восстановлены.".into()
        }
    };

    entry.undone_at = Some(now_secs());
    entry.undo_note = Some(msg.clone());
    let tweak = entry.tweak.clone();
    save_journal_to(jpath, &journal)?;
    Ok(TuneActionResult {
        id: tweak,
        ok: true,
        message: msg,
        entry_id: Some(entry_id.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_thresholds_match_expected_levels() {
        assert_eq!(compute_pressure_level(40.0, 50.0, 0.0), PressureLevel::Low);
        assert_eq!(
            compute_pressure_level(40.0, 50.0, 120.0),
            PressureLevel::Low,
            "file reads with ample RAM are not memory pressure"
        );
        assert_eq!(
            compute_pressure_level(78.0, 40.0, 0.0),
            PressureLevel::Moderate
        );
        assert_eq!(
            compute_pressure_level(40.0, 15.0, 80.0),
            PressureLevel::Moderate
        );
        assert_eq!(compute_pressure_level(92.0, 40.0, 0.0), PressureLevel::High);
        assert_eq!(compute_pressure_level(40.0, 4.0, 0.0), PressureLevel::High);
        assert_eq!(
            compute_pressure_level(40.0, 15.0, 350.0),
            PressureLevel::High
        );
    }

    #[test]
    fn ini_merge_and_undo_preserve_user_comments_and_other_sections() {
        let src =
            "[wsl2]\nmemory=16GB\n# keep comment\n\n[experimental]\nautoMemoryReclaim=disabled\n";
        let out = ini_set(
            src,
            "experimental",
            &[
                ("autoMemoryReclaim", Some("dropCache")),
                ("sparseVhd", Some("true")),
            ],
        );
        assert!(out.contains("memory=16GB") && out.contains("# keep comment"));
        assert_eq!(
            ini_get(&out, "experimental", "autoMemoryReclaim").as_deref(),
            Some("dropCache")
        );
        assert_eq!(
            ini_get(&out, "experimental", "sparseVhd").as_deref(),
            Some("true")
        );
        let back = ini_set(
            &out,
            "experimental",
            &[("autoMemoryReclaim", Some("disabled")), ("sparseVhd", None)],
        );
        assert_eq!(
            ini_get(&back, "experimental", "autoMemoryReclaim").as_deref(),
            Some("disabled")
        );
        assert!(ini_get(&back, "experimental", "sparseVhd").is_none());
    }

    #[test]
    fn jsonc_insert_and_surgical_undo_preserve_strict_json_and_user_edits() {
        let src = "{\n  \"editor.fontSize\": 14\n}\n";
        let pairs = missing_editor_pairs(src);
        let entries: Vec<String> = pairs.iter().map(|(k, v)| format!("\"{k}\": {v}")).collect();
        let out = jsonc_insert(src, &entries).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("must remain valid JSON");
        assert_eq!(parsed["typescript.tsserver.maxTsServerMemory"], 4096);
        assert_eq!(parsed["editor.fontSize"], 14);

        let user_edited = out.replace("14", "16");
        let mut back = user_edited;
        for (k, v) in &pairs {
            back = jsonc_remove_key(&back, k, v).unwrap();
        }
        assert_eq!(back, "{\n  \"editor.fontSize\": 16\n}\n");
    }

    #[test]
    fn powercfg_parser_handles_en_and_ru_schemes() {
        let sample = "Существующие схемы управления питанием (* активная)\n\
Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Сбалансированная)\n\
Power Scheme GUID: 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c  (Высокая производительность) *\n";
        let plans = parse_powercfg_list(sample);
        assert_eq!(plans.len(), 2);
        assert!(plans[1].active);
        assert!(is_fast_plan(&plans[1]));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_memory_pressure_reads_sane_values() {
        let snap = read_memory_pressure();
        assert!(snap.total_bytes > 0);
        assert!(snap.commit_limit_bytes >= snap.total_bytes);
        assert!(snap.available_bytes <= snap.total_bytes);
    }

    #[test]
    fn journal_precedes_writes_and_undo_preserves_conflicts() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join(".wslconfig");
        let journal = tmp.path().join("journal");
        let original = "[experimental]\nautoMemoryReclaim=disabled\n";
        std::fs::write(&cfg, original).unwrap();
        let plan = plan_wsl_tweak(cfg.clone()).unwrap();
        assert!(apply_with_journal("wsl", tmp.path(), plan.clone()).is_err());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), original);
        let applied = apply_with_journal("wsl", &journal, plan).unwrap();
        let edited = std::fs::read_to_string(&cfg)
            .unwrap()
            .replace("dropCache", "gradual");
        std::fs::write(&cfg, edited).unwrap();
        let result = undo_from(&journal, &applied.entry_id.unwrap()).unwrap();
        assert!(result.message.contains("autoMemoryReclaim"));
        let text = std::fs::read_to_string(cfg).unwrap();
        assert!(text.contains("gradual") && !text.contains("sparseVhd"));
    }

    #[test]
    fn partial_editor_failure_can_be_undone() {
        let tmp = tempfile::tempdir().unwrap();
        let journal = tmp.path().join("journal");
        let file = |name: &str| FileUndoRecord {
            path: tmp.path().join(name).display().to_string(),
            previous: None,
            written: "{}".into(),
            added: vec![],
        };
        let undo = TuneUndoPayload::Editors {
            files: vec![file("first"), file("missing/second")],
        };
        let res = apply_with_journal("editors", &journal, (undo, "ok".into())).unwrap();
        assert!(!res.ok && tmp.path().join("first").exists());
        undo_from(&journal, &res.entry_id.unwrap()).unwrap();
        assert!(!tmp.path().join("first").exists());
    }
}
