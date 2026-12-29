//! Windows Boot Speed-Up & Delayed Startup optimizer:
//! 1. Boot time & slow-boot culprit diagnostics from Windows Event Log
//!    (`Microsoft-Windows-Diagnostics-Performance/Operational`, Event IDs 100 & 101-109).
//! 2. Broken startup entry detection (`HKCU`/`HKLM` Run + Startup folder `.lnk` binary parser).
//! 3. Microsoft Store (MSIX) startup tasks (`AppModel\SystemAppData\*\*\State`).
//! 4. Delayed Startup via native Task Scheduler (`\DiskSpace\`) with zero background daemon
//!    and `[DiskSpace-owned]` ownership marker.
//! 5. Third-party logon/boot Scheduled Tasks (excluding `\Microsoft\` and `\DiskSpace\`,
//!    toggle disable/enable only — never deletes).
//! 6. Third-party Automatic services → Automatic (Delayed Start) toggle.
//! 7. Persistent Undo journal (`boot-changes.json`) for 1-click rollback.
//!
//! Adapted for DiskSpace (GPL-3.0) from `ailazytech/disk-cleaner` (MIT License).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const OWNER_MARK: &str = "[DiskSpace-owned]";
const TASK_FOLDER: &str = r"\DiskSpace\";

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

// ---------------------------------------------------------------------------
// Data models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootTimingRecord {
    pub timestamp: String,
    pub total_ms: u32,
    pub main_path_ms: u32,
    pub post_boot_ms: u32,
    pub degraded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlowBootCulprit {
    pub kind: String,
    pub name: String,
    pub path: String,
    pub count: u32,
    pub avg_degradation_ms: u32,
    pub avg_total_ms: u32,
    pub max_degradation_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrokenStartupEntry {
    pub id: String,
    pub name: String,
    pub location: String,
    pub command: String,
    pub missing_target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreStartupTask {
    pub id: String,
    pub display_name: String,
    pub package_name: String,
    pub task_id: String,
    pub registry_path: String,
    pub enabled: bool,
    pub policy_locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThirdPartySchedTask {
    pub path: String,
    pub enabled: bool,
    pub logon: bool,
    pub boot: bool,
    pub command: String,
    pub author: String,
    pub simple: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelayableService {
    pub name: String,
    pub display_name: String,
    pub path: String,
    pub state: String,
    pub is_delayed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootChangeRecord {
    pub id: String,
    /// "delayed_startup" | "task_disabled" | "service_delayed" | "store_disabled"
    pub kind: String,
    pub label: String,
    pub target: String,
    pub task_name: Option<String>,
    pub delay_secs: Option<u32>,
    pub applied_at: u64,
    pub undone_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootOptimizerOverview {
    pub is_admin: bool,
    pub event_log_status: String,
    pub recent_boots: Vec<BootTimingRecord>,
    pub slow_culprits: Vec<SlowBootCulprit>,
    pub broken_entries: Vec<BrokenStartupEntry>,
    pub store_tasks: Vec<StoreStartupTask>,
    pub third_party_tasks: Vec<ThirdPartySchedTask>,
    pub delayable_services: Vec<DelayableService>,
    pub changes: Vec<BootChangeRecord>,
}

// ---------------------------------------------------------------------------
// Journal helpers
// ---------------------------------------------------------------------------

fn boot_journal_path() -> PathBuf {
    crate::optimization::responsiveness::diskspace_data_dir().join("boot-changes.json")
}

fn load_boot_changes() -> Vec<BootChangeRecord> {
    std::fs::read_to_string(boot_journal_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_boot_changes(items: &[BootChangeRecord]) -> Result<(), String> {
    let path = boot_journal_path();
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_vec_pretty(items).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

fn record_boot_change(rec: BootChangeRecord) {
    let mut all = load_boot_changes();
    all.retain(|x| !(x.kind == rec.kind && x.target == rec.target && x.undone_at.is_none()));
    all.push(rec);
    let _ = save_boot_changes(&all);
}

// ---------------------------------------------------------------------------
// 1. Windows Boot Diagnostics Event Log Parser
// ---------------------------------------------------------------------------

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn xml_data_field(xml: &str, name: &str) -> Option<String> {
    for q in ['\'', '"'] {
        let tag = format!("<Data Name={q}{name}{q}>");
        if let Some(i) = xml.find(&tag) {
            let rest = &xml[i + tag.len()..];
            let end = rest.find("</Data>")?;
            return Some(xml_unescape(&rest[..end]));
        }
    }
    None
}

fn xml_event_id(xml: &str) -> Option<u32> {
    let i = xml.find("<EventID")?;
    let rest = &xml[i..];
    let s = rest.find('>')? + 1;
    let e = rest.find("</EventID>")?;
    rest.get(s..e)?.trim().parse().ok()
}

fn xml_system_time(xml: &str) -> String {
    let Some(i) = xml.find("SystemTime=") else {
        return String::new();
    };
    let rest = &xml[i + 11..];
    let q = rest.chars().next().unwrap_or('\'');
    rest.get(1..)
        .and_then(|s| s.split(q).next())
        .map(|s| s.chars().take(19).collect::<String>().replace('T', " "))
        .unwrap_or_default()
}

#[derive(Default)]
struct CulpritAgg {
    path: String,
    count: u32,
    degr_sum: u64,
    tot_sum: u64,
    max_degr: u32,
}

pub fn parse_boot_events_xml(xmls: &[String]) -> (Vec<BootTimingRecord>, Vec<SlowBootCulprit>) {
    let mut boots = Vec::new();
    let mut agg: HashMap<(String, String), CulpritAgg> = HashMap::new();

    for xml in xmls {
        let Some(eid) = xml_event_id(xml) else {
            continue;
        };
        if eid == 100 {
            let total_ms = xml_data_field(xml, "BootTime")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0);
            if total_ms == 0 {
                continue;
            }
            let main_path_ms = xml_data_field(xml, "MainPathBootTime")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0);
            let post_boot_ms = xml_data_field(xml, "BootPostBootTime")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0);
            let degraded = xml_data_field(xml, "BootIsDegradation")
                .is_some_and(|v| v.eq_ignore_ascii_case("true"));
            boots.push(BootTimingRecord {
                timestamp: xml_system_time(xml),
                total_ms,
                main_path_ms,
                post_boot_ms,
                degraded,
            });
        } else if (101..=109).contains(&eid) {
            let kind = match eid {
                101 => "Приложение",
                102 => "Драйвер",
                103 => "Служба",
                106 => "Фоновая задача",
                _ => "Инициализация",
            }
            .to_string();
            let raw_name = xml_data_field(xml, "FriendlyName")
                .filter(|s| !s.trim().is_empty())
                .or_else(|| xml_data_field(xml, "Name"))
                .unwrap_or_default();
            if raw_name.trim().is_empty() {
                continue;
            }
            let path = xml_data_field(xml, "FilePath").unwrap_or_default();
            let degr = xml_data_field(xml, "DegradationTime")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0);
            let tot = xml_data_field(xml, "TotalTime")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0);
            if degr == 0 && tot == 0 {
                continue;
            }
            let key = (kind, raw_name.trim().to_string());
            let entry = agg.entry(key).or_insert_with(|| CulpritAgg {
                path: path.clone(),
                ..Default::default()
            });
            if entry.path.is_empty() && !path.is_empty() {
                entry.path = path;
            }
            entry.count += 1;
            entry.degr_sum += degr as u64;
            entry.tot_sum += tot as u64;
            entry.max_degr = entry.max_degr.max(degr);
        }
    }

    boots.truncate(10);
    let mut culprits: Vec<SlowBootCulprit> = agg
        .into_iter()
        .map(|((kind, name), a)| SlowBootCulprit {
            kind,
            name,
            path: a.path,
            count: a.count,
            avg_degradation_ms: (a.degr_sum / a.count.max(1) as u64) as u32,
            avg_total_ms: (a.tot_sum / a.count.max(1) as u64) as u32,
            max_degradation_ms: a.max_degr,
        })
        .collect();
    culprits.sort_by(|a, b| {
        b.avg_degradation_ms
            .cmp(&a.avg_degradation_ms)
            .then_with(|| b.avg_total_ms.cmp(&a.avg_total_ms))
    });
    culprits.truncate(20);
    (boots, culprits)
}

#[cfg(target_os = "windows")]
fn read_boot_event_log() -> (String, Vec<BootTimingRecord>, Vec<SlowBootCulprit>) {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::EventLog::{
        EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRender,
        EvtRenderEventXml,
    };

    let channel: Vec<u16> = "Microsoft-Windows-Diagnostics-Performance/Operational"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let query: Vec<u16> = "*[System[(EventID>=100 and EventID<=109)]]"
        .encode_utf16()
        .chain(Some(0))
        .collect();

    // SAFETY: `channel` and `query` are NUL-terminated UTF-16 slices valid for EvtQuery.
    let h = unsafe {
        EvtQuery(
            0,
            channel.as_ptr(),
            query.as_ptr(),
            EvtQueryChannelPath | EvtQueryReverseDirection,
        )
    };
    if h == 0 {
        // SAFETY: Reads thread-local Win32 error immediately after failed EvtQuery.
        let code = unsafe { GetLastError() };
        if code == 5 {
            return (
                "Требуются права администратора для чтения журнала диагностики загрузки Windows."
                    .into(),
                Vec::new(),
                Vec::new(),
            );
        }
        return (
            format!("Журнал Diagnostics-Performance недоступен (код {code})."),
            Vec::new(),
            Vec::new(),
        );
    }

    let mut xmls = Vec::new();
    let mut buf = vec![0u16; 16384];
    while xmls.len() < 120 {
        let mut events = [0isize; 32];
        let mut got = 0u32;
        // SAFETY: `h` is a valid EvtQuery handle and `events` holds up to 32 handles.
        if unsafe {
            EvtNext(
                h,
                events.len() as u32,
                events.as_mut_ptr(),
                4000,
                0,
                &mut got,
            )
        } == 0
        {
            break;
        }
        for &ev in &events[..got as usize] {
            if xmls.len() < 120 {
                let mut used = 0u32;
                let mut props = 0u32;
                // SAFETY: `buf` byte length matches `buf.len() * 2`; `ev` is a live event handle.
                let mut ok = unsafe {
                    EvtRender(
                        0,
                        ev,
                        EvtRenderEventXml,
                        (buf.len() * 2) as u32,
                        buf.as_mut_ptr().cast(),
                        &mut used,
                        &mut props,
                    )
                };
                if ok == 0 && (used as usize) > buf.len() * 2 && used <= 2 << 20 {
                    buf.resize(used as usize / 2 + 1, 0);
                    // SAFETY: Resized `buf` holds at least `used` bytes for EvtRender.
                    ok = unsafe {
                        EvtRender(
                            0,
                            ev,
                            EvtRenderEventXml,
                            (buf.len() * 2) as u32,
                            buf.as_mut_ptr().cast(),
                            &mut used,
                            &mut props,
                        )
                    };
                }
                if ok != 0 {
                    let n = (used as usize / 2).min(buf.len());
                    let s = String::from_utf16_lossy(&buf[..n])
                        .trim_end_matches('\0')
                        .to_string();
                    xmls.push(s);
                }
            }
            // SAFETY: Closes each event handle returned by EvtNext exactly once.
            unsafe { EvtClose(ev) };
        }
    }
    // SAFETY: Closes the EvtQuery handle opened above.
    unsafe { EvtClose(h) };

    let (boots, culprits) = parse_boot_events_xml(&xmls);
    let status = if boots.is_empty() && culprits.is_empty() {
        "Записей диагностики загрузки за последнее время не найдено.".into()
    } else {
        "ok".into()
    };
    (status, boots, culprits)
}

#[cfg(not(target_os = "windows"))]
fn read_boot_event_log() -> (String, Vec<BootTimingRecord>, Vec<SlowBootCulprit>) {
    ("Только Windows".into(), Vec::new(), Vec::new())
}

// ---------------------------------------------------------------------------
// 2. Broken Startup Entries & .lnk Binary Target Parser
// ---------------------------------------------------------------------------

pub fn expand_env_vars(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) => {
                let var = &after[..j];
                match std::env::var(var) {
                    Ok(v) if !var.is_empty() => out.push_str(&v),
                    _ => {
                        out.push('%');
                        out.push_str(var);
                        out.push('%');
                    }
                }
                rest = &after[j + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn parse_command_exe_and_args(cmd: &str) -> (Option<PathBuf>, String) {
    let c = expand_env_vars(cmd.trim());
    if let Some(rest) = c.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return (
                Some(PathBuf::from(&rest[..end])),
                rest[end + 1..].trim().to_string(),
            );
        }
    }
    let lower = c.to_ascii_lowercase();
    for ext in [".exe", ".com", ".bat", ".cmd", ".vbs", ".ps1"] {
        if let Some(pos) = lower.find(ext) {
            let end = pos + ext.len();
            if c[end..].is_empty() || c[end..].starts_with(' ') || c[end..].starts_with('\t') {
                return (Some(PathBuf::from(&c[..end])), c[end..].trim().to_string());
            }
        }
    }
    let mut parts = c.splitn(2, char::is_whitespace);
    let first = parts.next().unwrap_or_default();
    let args = parts.next().unwrap_or_default().trim().to_string();
    ((!first.is_empty()).then(|| PathBuf::from(first)), args)
}

fn is_missing_local_file(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let bytes = s.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    let windir = std::env::var("SystemRoot")
        .unwrap_or_else(|_| r"C:\Windows".into())
        .to_ascii_lowercase();
    if lower.starts_with(&windir) {
        return false;
    }
    // Drive must exist so disconnected USB drives don't produce false positives.
    let root = format!("{}:\\", (bytes[0] as char).to_ascii_uppercase());
    if !Path::new(&root).exists() {
        return false;
    }
    std::fs::metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

pub fn scan_broken_startup_entries() -> Vec<BrokenStartupEntry> {
    let svc = super::StartupService::new();
    let Ok(items) = svc.list_startup_items() else {
        return Vec::new();
    };
    let mut broken = Vec::new();
    for item in items {
        if item.is_critical {
            continue;
        }
        let target = item
            .target_path
            .as_deref()
            .map(|p| PathBuf::from(expand_env_vars(p)))
            .or_else(|| parse_command_exe_and_args(&item.command).0);
        if let Some(p) = target {
            if is_missing_local_file(&p) {
                broken.push(BrokenStartupEntry {
                    id: item.id,
                    name: item.name,
                    location: item.location,
                    command: item.command,
                    missing_target: p.to_string_lossy().into(),
                });
            }
        }
    }
    broken
}

// ---------------------------------------------------------------------------
// 3. Microsoft Store (MSIX) Startup Tasks
// ---------------------------------------------------------------------------

const STORE_STARTUP_ROOT: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData";

fn friendly_store_name(pkg: &str, task: &str) -> String {
    let base = pkg.split('_').next().unwrap_or(pkg);
    let short = base.rsplit_once('.').map_or(base, |(_, s)| s);
    let looks_hex = short.len() >= 8 && short.chars().all(|c| c.is_ascii_hexdigit());
    if looks_hex {
        let clean = task
            .trim_end_matches("Id")
            .trim_end_matches("Task")
            .trim_end_matches("Startup")
            .trim_end_matches('.');
        if !clean.is_empty() {
            return clean.to_string();
        }
    }
    short.to_string()
}

#[cfg(target_os = "windows")]
pub fn list_store_startup_tasks() -> Vec<StoreStartupTask> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(root) = hkcu.open_subkey_with_flags(STORE_STARTUP_ROOT, KEY_READ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for pkg in root.enum_keys().flatten() {
        let Ok(pk) = root.open_subkey_with_flags(&pkg, KEY_READ) else {
            continue;
        };
        for task in pk.enum_keys().flatten() {
            let Ok(tk) = pk.open_subkey_with_flags(&task, KEY_READ) else {
                continue;
            };
            let Ok(state) = tk.get_value::<u32, _>("State") else {
                continue;
            };
            if state > 4 {
                continue;
            }
            let reg_path = format!(r"{STORE_STARTUP_ROOT}\{pkg}\{task}");
            out.push(StoreStartupTask {
                id: format!("store:{pkg}:{task}"),
                display_name: friendly_store_name(&pkg, &task),
                package_name: pkg.clone(),
                task_id: task,
                registry_path: reg_path,
                enabled: state == 2 || state == 4,
                policy_locked: state >= 3,
            });
        }
    }
    out.sort_by(|a, b| {
        a.display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
    });
    out
}

#[cfg(not(target_os = "windows"))]
pub fn list_store_startup_tasks() -> Vec<StoreStartupTask> {
    Vec::new()
}

#[cfg(target_os = "windows")]
pub fn toggle_store_startup_task(
    registry_path: &str,
    enable: freemydisk_platform::SettingState,
) -> Result<(), String> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
    use winreg::RegKey;

    if !registry_path.starts_with(STORE_STARTUP_ROOT) {
        return Err("Недопустимый путь задачи Microsoft Store.".into());
    }
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu
        .open_subkey_with_flags(registry_path, KEY_READ | KEY_WRITE)
        .map_err(|e| format!("Не удалось открыть ключ Store: {e}"))?;
    let cur: u32 = key.get_value("State").unwrap_or(0);
    if cur >= 3 {
        return Err("Эта задача управляется системной политикой и не может быть изменена.".into());
    }
    let next: u32 = if enable.is_enabled() { 2 } else { 1 };
    key.set_value("State", &next)
        .map_err(|e| format!("Ошибка записи State: {e}"))?;
    if !enable.is_enabled() {
        let label = registry_path
            .rsplit('\\')
            .nth(1)
            .map(|p| friendly_store_name(p, ""))
            .unwrap_or_else(|| registry_path.to_string());
        record_boot_change(BootChangeRecord {
            id: format!("{}-store", now_secs()),
            kind: "store_disabled".into(),
            label,
            target: registry_path.to_string(),
            task_name: None,
            delay_secs: None,
            applied_at: now_secs(),
            undone_at: None,
        });
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn toggle_store_startup_task(
    _registry_path: &str,
    _enable: freemydisk_platform::SettingState,
) -> Result<(), String> {
    Err("Только Windows".into())
}

// ---------------------------------------------------------------------------
// 4. Delayed Startup via Task Scheduler (\DiskSpace\)
// ---------------------------------------------------------------------------

pub fn iso_delay(secs: u32) -> String {
    let s = secs.clamp(10, 3600);
    match (s / 60, s % 60) {
        (0, r) => format!("PT{r}S"),
        (m, 0) => format!("PT{m}M"),
        (m, r) => format!("PT{m}M{r}S"),
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn fnv64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

pub fn build_delayed_task_xml(
    user_sid: &str,
    exe: &str,
    args: &str,
    workdir: Option<&str>,
    delay_secs: u32,
    description: &str,
) -> String {
    let wd = workdir
        .map(|w| format!("<WorkingDirectory>{}</WorkingDirectory>", xml_escape(w)))
        .unwrap_or_default();
    let args_xml = if args.trim().is_empty() {
        String::new()
    } else {
        format!("<Arguments>{}</Arguments>", xml_escape(args.trim()))
    };
    let cmd = if exe.contains(' ') && !exe.starts_with('"') {
        format!("\"{exe}\"")
    } else {
        exe.to_string()
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Author>DiskSpace</Author><Source>DiskSpace</Source><Description>{desc} {mark}</Description></RegistrationInfo>
  <Triggers>
    <LogonTrigger><Enabled>true</Enabled><UserId>{sid}</UserId><Delay>{delay}</Delay></LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>false</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec><Command>{cmd}</Command>{args_xml}{wd}</Exec>
  </Actions>
</Task>
"#,
        desc = xml_escape(description),
        mark = OWNER_MARK,
        sid = xml_escape(user_sid),
        delay = iso_delay(delay_secs),
        cmd = xml_escape(&cmd),
    )
}

#[cfg(target_os = "windows")]
fn current_user_sid() -> Option<String> {
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: Token handle is always closed, buffer is sized via GetTokenInformation, and SID string is freed with LocalFree.
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut needed = 0u32;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed);
        if needed == 0 || needed > 65536 {
            CloseHandle(token);
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let tu = &*(buf.as_ptr().cast::<TOKEN_USER>());
        let mut str_ptr: *mut u16 = null_mut();
        if ConvertSidToStringSidW(tu.User.Sid, &mut str_ptr) == 0 || str_ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *str_ptr.add(len) != 0 {
            len += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(str_ptr, len));
        LocalFree(str_ptr.cast());
        Some(sid)
    }
}

#[cfg(target_os = "windows")]
fn task_is_owned_by_us(task_name: &str) -> Result<bool, String> {
    if !task_name.starts_with(TASK_FOLDER) || task_name.contains("..") {
        return Err("Недопустимое имя задачи планировщика.".into());
    }
    let out = hidden_cmd("schtasks")
        .args(["/query", "/tn", task_name, "/xml"])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Ok(false);
    }
    let txt = String::from_utf8_lossy(&out.stdout);
    Ok(txt.contains(OWNER_MARK))
}

#[cfg(target_os = "windows")]
pub fn delay_startup_item(item_id: &str, delay_secs: u32) -> Result<String, String> {
    let svc = super::StartupService::new();
    let items = svc.list_startup_items()?;
    let item = items
        .into_iter()
        .find(|i| i.id == item_id)
        .ok_or_else(|| "Элемент автозагрузки не найден.".to_string())?;
    if item.is_critical {
        return Err("Системный критичный элемент нельзя переводить в отложенный запуск.".into());
    }
    if item.id.starts_with("hklm:") {
        return Err("Отложенный запуск поддерживается только для элементов текущего пользователя (HKCU / папка «Автозагрузка»). Для HKLM используйте отключение.".into());
    }

    let (exe_opt, args) = parse_command_exe_and_args(&item.command);
    let exe =
        exe_opt.ok_or_else(|| "Не удалось разобрать исполняемый файл команды.".to_string())?;
    if !exe.is_absolute() || !exe.exists() {
        return Err(format!("Файл «{}» не найден на диске.", exe.display()));
    }
    let ext = exe
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "exe" | "com" | "bat" | "cmd") {
        return Err("Отложенный запуск поддерживается только для .exe/.com/.bat/.cmd.".into());
    }

    let sid = current_user_sid()
        .ok_or_else(|| "Не удалось определить SID текущего пользователя.".to_string())?;
    let safe_label: String = item
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == ' ')
        .take(36)
        .collect();
    let hash = fnv64(&item.id);
    let task_name = format!(
        r"{TASK_FOLDER}Delayed {} ({hash:016x})",
        if safe_label.trim().is_empty() {
            "App"
        } else {
            safe_label.trim()
        }
    );

    let secs = delay_secs.clamp(30, 1800);
    let workdir = exe.parent().map(|p| p.to_string_lossy().to_string());
    let desc = format!(
        "DiskSpace: отложенный запуск «{}» через {} с после входа.",
        item.name, secs
    );
    let xml = build_delayed_task_xml(
        &sid,
        &exe.to_string_lossy(),
        &args,
        workdir.as_deref(),
        secs,
        &desc,
    );

    let tmp_xml = crate::optimization::responsiveness::diskspace_data_dir()
        .join(format!("delay-task-{hash:016x}.xml"));
    let mut bytes = vec![0xFFu8, 0xFEu8];
    bytes.extend(xml.encode_utf16().flat_map(|u| u.to_le_bytes()));
    std::fs::write(&tmp_xml, bytes).map_err(|e| format!("Ошибка записи XML задачи: {e}"))?;

    let create_out = hidden_cmd("schtasks")
        .args([
            "/create",
            "/tn",
            &task_name,
            "/xml",
            &tmp_xml.to_string_lossy(),
            "/f",
        ])
        .output()
        .map_err(|e| format!("Ошибка запуска schtasks: {e}"))?;
    if let Err(e) = std::fs::remove_file(&tmp_xml) {
        log::debug!(
            "Temporary task XML cleanup skipped ({}): {e}",
            tmp_xml.display()
        );
    }
    if !create_out.status.success() {
        return Err(format!(
            "Планировщик задач отклонил создание задачи: {}",
            String::from_utf8_lossy(&create_out.stderr).trim()
        ));
    }

    // Disable original startup entry via StartupApproved (keeps Run value intact!)
    if let Err(e) = svc.toggle_startup_item(&item.id, freemydisk_platform::SettingState::DISABLED) {
        let _ = hidden_cmd("schtasks")
            .args(["/delete", "/tn", &task_name, "/f"])
            .output();
        return Err(format!(
            "Задача создана и откатана: не удалось отключить исходную запись автозагрузки ({e})."
        ));
    }

    record_boot_change(BootChangeRecord {
        id: format!("{}-delay", now_secs()),
        kind: "delayed_startup".into(),
        label: format!("{} (задержка {} с)", item.name, secs),
        target: item.id,
        task_name: Some(task_name.clone()),
        delay_secs: Some(secs),
        applied_at: now_secs(),
        undone_at: None,
    });

    Ok(format!(
        "«{}» переведён на отложенный запуск через {} с (задача {}).",
        item.name, secs, task_name
    ))
}

#[cfg(not(target_os = "windows"))]
pub fn delay_startup_item(_item_id: &str, _delay_secs: u32) -> Result<String, String> {
    Err("Только Windows".into())
}

// ---------------------------------------------------------------------------
// 5. Third-Party Scheduled Tasks at Logon / Boot
// ---------------------------------------------------------------------------

fn decode_task_xml(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(b).to_string()
}

fn tag_contents(xml: &str, low: &str, tag: &str) -> Vec<String> {
    let open = format!("<{}", tag.to_ascii_lowercase());
    let close = format!("</{}>", tag.to_ascii_lowercase());
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = low[from..].find(&open) {
        let i = from + rel;
        let next = low[i + open.len()..].chars().next();
        if !matches!(next, Some('>' | ' ' | '/' | '\t' | '\r' | '\n')) {
            from = i + open.len();
            continue;
        }
        let Some(gt_rel) = low[i..].find('>') else {
            break;
        };
        let gt = i + gt_rel;
        if low[..gt].ends_with('/') {
            out.push(String::new());
            from = gt + 1;
            continue;
        }
        let Some(end_rel) = low[gt..].find(&close) else {
            break;
        };
        let end = gt + end_rel;
        out.push(xml[gt + 1..end].to_string());
        from = end + close.len();
    }
    out
}

pub fn parse_scheduled_task_xml(path: &str, xml: &str) -> Option<ThirdPartySchedTask> {
    let low = xml.to_ascii_lowercase();
    let trig_enabled = |tag: &str| {
        tag_contents(xml, &low, tag).iter().any(|block| {
            let bl = block.to_ascii_lowercase();
            tag_contents(block, &bl, "Enabled")
                .first()
                .is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "false" | "0"))
        })
    };
    let logon = trig_enabled("LogonTrigger");
    let boot = trig_enabled("BootTrigger");
    if !logon && !boot {
        return None;
    }

    let enabled = tag_contents(xml, &low, "Settings")
        .first()
        .map(|s| {
            let sl = s.to_ascii_lowercase();
            tag_contents(s, &sl, "Enabled")
                .last()
                .is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "false" | "0"))
        })
        .unwrap_or(true);

    let execs = tag_contents(xml, &low, "Exec");
    let coms = tag_contents(xml, &low, "ComHandler");
    let actions = execs.len() + coms.len();
    let command = execs
        .first()
        .and_then(|e| {
            let el = e.to_ascii_lowercase();
            tag_contents(e, &el, "Command").into_iter().next()
        })
        .map(|c| expand_env_vars(xml_unescape(c.trim()).trim_matches('"')))
        .unwrap_or_default();
    let author = tag_contents(xml, &low, "Author")
        .into_iter()
        .next()
        .map(|a| xml_unescape(a.trim()))
        .unwrap_or_default();

    Some(ThirdPartySchedTask {
        path: path.to_string(),
        enabled,
        logon,
        boot,
        simple: actions == 1 && !command.is_empty(),
        command,
        author,
    })
}

#[cfg(target_os = "windows")]
pub fn list_third_party_logon_tasks() -> Vec<ThirdPartySchedTask> {
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let root = PathBuf::from(windir).join(r"System32\Tasks");
    if !root.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let rel = p
                .strip_prefix(&root)
                .map(|r| format!("\\{}", r.to_string_lossy()))
                .unwrap_or_default();
            let lower = rel.to_ascii_lowercase();
            if lower == r"\microsoft"
                || lower.starts_with(r"\microsoft\")
                || lower == r"\diskspace"
                || lower.starts_with(r"\diskspace\")
            {
                continue;
            }
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                if let Ok(bytes) = std::fs::read(&p) {
                    if bytes.len() <= 512 * 1024 {
                        let xml = decode_task_xml(&bytes);
                        if let Some(task) = parse_scheduled_task_xml(&rel, &xml) {
                            out.push(task);
                        }
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| {
        b.enabled.cmp(&a.enabled).then_with(|| {
            a.path
                .to_ascii_lowercase()
                .cmp(&b.path.to_ascii_lowercase())
        })
    });
    out
}

#[cfg(not(target_os = "windows"))]
pub fn list_third_party_logon_tasks() -> Vec<ThirdPartySchedTask> {
    Vec::new()
}

#[cfg(target_os = "windows")]
pub fn toggle_third_party_sched_task(
    task_path: &str,
    enable: freemydisk_platform::SettingState,
) -> Result<(), String> {
    let lower = task_path.to_ascii_lowercase();
    if !lower.starts_with('\\')
        || lower.contains('/')
        || lower.contains("..")
        || lower.starts_with(r"\microsoft\")
        || lower.starts_with(r"\diskspace\")
    {
        return Err("Изменение задач Microsoft и системных папок заблокировано.".into());
    }
    let flag = if enable.is_enabled() {
        "/enable"
    } else {
        "/disable"
    };
    let ok = if freemydisk_platform::windows::is_elevated_windows() {
        hidden_cmd("schtasks")
            .args(["/change", "/tn", task_path, flag])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    } else {
        let escaped = task_path.replace('\'', "''");
        let script = format!("& schtasks.exe /change /tn '{escaped}' {flag}; exit $LASTEXITCODE");
        let encoded = crate::optimization::dev_runtime::encode_ps_utf16le_base64(&script);
        let launcher = format!(
            "$p = Start-Process powershell -ArgumentList @('-NoProfile','-NonInteractive','-EncodedCommand','{encoded}') -Verb RunAs -PassThru -Wait; exit $p.ExitCode"
        );
        hidden_cmd("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &launcher])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    if !ok {
        return Err("Операция отменена (UAC) или планировщик отклонил изменение задачи.".into());
    }
    if !enable.is_enabled() {
        record_boot_change(BootChangeRecord {
            id: format!("{}-task", now_secs()),
            kind: "task_disabled".into(),
            label: task_path.to_string(),
            target: task_path.to_string(),
            task_name: None,
            delay_secs: None,
            applied_at: now_secs(),
            undone_at: None,
        });
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn toggle_third_party_sched_task(
    _task_path: &str,
    _enable: freemydisk_platform::SettingState,
) -> Result<(), String> {
    Err("Только Windows".into())
}

// ---------------------------------------------------------------------------
// 6. Third-Party Automatic Services -> Delayed Start
// ---------------------------------------------------------------------------

pub fn list_delayable_third_party_services() -> Vec<DelayableService> {
    let windir = std::env::var("SystemRoot")
        .unwrap_or_else(|_| r"C:\Windows".into())
        .to_ascii_lowercase();
    let all = crate::optimization::dev_runtime::list_windows_services();
    all.into_iter()
        .filter(|s| {
            if !s.can_change || !matches!(s.start_type.as_str(), "auto" | "delayed") {
                return false;
            }
            let p = s.path.trim().trim_matches('"').to_ascii_lowercase();
            // Exclude Windows/Microsoft binaries in System32 / Windows Defender.
            !p.is_empty()
                && !p.starts_with(&windir)
                && !p.contains(r"\windows\system32\")
                && !p.contains(r"\windows defender\")
        })
        .map(|s| DelayableService {
            name: s.name,
            display_name: s.display_name,
            path: s.path,
            state: s.state,
            is_delayed: s.start_type == "delayed",
        })
        .collect()
}

pub fn set_service_delayed_mode(
    service_name: &str,
    delayed: freemydisk_platform::SettingState,
) -> Result<(), String> {
    let action = if delayed.is_enabled() {
        "delayed"
    } else {
        "auto"
    };
    let updated = crate::optimization::dev_runtime::act_windows_service(service_name, action)?;
    if delayed.is_enabled() {
        record_boot_change(BootChangeRecord {
            id: format!("{}-svc", now_secs()),
            kind: "service_delayed".into(),
            label: updated.display_name,
            target: updated.name,
            task_name: None,
            delay_secs: None,
            applied_at: now_secs(),
            undone_at: None,
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 7. Overview + 1-Click Undo
// ---------------------------------------------------------------------------

pub fn get_boot_optimizer_overview() -> BootOptimizerOverview {
    let (event_log_status, recent_boots, slow_culprits) = read_boot_event_log();
    let broken_entries = scan_broken_startup_entries();
    let store_tasks = list_store_startup_tasks();
    let third_party_tasks = list_third_party_logon_tasks();
    let delayable_services = list_delayable_third_party_services();
    let mut changes = load_boot_changes();
    changes.reverse();

    #[cfg(target_os = "windows")]
    let is_admin = freemydisk_platform::windows::is_elevated_windows();
    #[cfg(not(target_os = "windows"))]
    let is_admin = false;

    BootOptimizerOverview {
        is_admin,
        event_log_status,
        recent_boots,
        slow_culprits,
        broken_entries,
        store_tasks,
        third_party_tasks,
        delayable_services,
        changes,
    }
}

pub fn undo_boot_change(change_id: &str) -> Result<String, String> {
    let mut all = load_boot_changes();
    let rec = all
        .iter_mut()
        .find(|c| c.id == change_id)
        .ok_or_else(|| "Запись в журнале загрузки не найдена.".to_string())?;
    if rec.undone_at.is_some() {
        return Err("Изменение уже отменено.".into());
    }

    let msg = match rec.kind.as_str() {
        "delayed_startup" => {
            let svc = super::StartupService::new();
            svc.toggle_startup_item(&rec.target, freemydisk_platform::SettingState::ENABLED)?;
            #[cfg(target_os = "windows")]
            if let Some(ref tn) = rec.task_name {
                if task_is_owned_by_us(tn).unwrap_or(false) {
                    let _ = hidden_cmd("schtasks")
                        .args(["/delete", "/tn", tn, "/f"])
                        .output();
                }
            }
            format!(
                "Отложенный запуск «{}» отменён, обычная автозагрузка возвращена.",
                rec.label
            )
        }
        "task_disabled" => {
            toggle_third_party_sched_task(&rec.target, freemydisk_platform::SettingState::ENABLED)?;
            format!("Задача планировщика «{}» снова включена.", rec.label)
        }
        "service_delayed" => {
            set_service_delayed_mode(&rec.target, freemydisk_platform::SettingState::DISABLED)?;
            format!("Служба «{}» возвращена в режим «Автоматически».", rec.label)
        }
        "store_disabled" => {
            toggle_store_startup_task(&rec.target, freemydisk_platform::SettingState::ENABLED)?;
            format!("Задача Store «{}» снова включена.", rec.label)
        }
        other => return Err(format!("Неизвестный тип записи: {other}")),
    };

    rec.undone_at = Some(now_secs());
    save_boot_changes(&all)?;
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_boot_100_and_culprit_101_xml() {
        let ev100 = r#"<Event><System><EventID>100</EventID><TimeCreated SystemTime='2026-12-10T08:15:30.123Z'/></System><EventData><Data Name='BootTime'>24500</Data><Data Name='MainPathBootTime'>14200</Data><Data Name='BootPostBootTime'>10300</Data><Data Name='BootIsDegradation'>true</Data></EventData></Event>"#.to_string();
        let ev101 = r#"<Event><System><EventID>101</EventID><TimeCreated SystemTime='2026-12-10T08:15:30.123Z'/></System><EventData><Data Name='FriendlyName'>Discord</Data><Data Name='FilePath'>C:\Users\A\AppData\Local\Discord\Update.exe</Data><Data Name='DegradationTime'>3100</Data><Data Name='TotalTime'>4800</Data></EventData></Event>"#.to_string();
        let (boots, culprits) = parse_boot_events_xml(&[ev100, ev101]);
        assert_eq!(boots.len(), 1);
        assert_eq!(boots[0].total_ms, 24500);
        assert!(boots[0].degraded);
        assert_eq!(culprits.len(), 1);
        assert_eq!(culprits[0].name, "Discord");
        assert_eq!(culprits[0].avg_degradation_ms, 3100);
    }

    #[test]
    fn delayed_task_xml_contains_owner_marker_and_iso_delay() {
        assert_eq!(iso_delay(120), "PT2M");
        assert_eq!(iso_delay(150), "PT2M30S");
        let xml = build_delayed_task_xml(
            "S-1-5-21-1000",
            r"C:\Program Files\App\app.exe",
            "--minimized",
            Some(r"C:\Program Files\App"),
            150,
            "Test delay",
        );
        assert!(xml.contains(OWNER_MARK));
        assert!(xml.contains("<Delay>PT2M30S</Delay>"));
        assert!(xml.contains("&quot;C:\\Program Files\\App\\app.exe&quot;"));
    }

    #[test]
    fn parses_third_party_logon_task_xml() {
        let xml = r#"<Task><RegistrationInfo><Author>Vendor</Author></RegistrationInfo><Triggers><LogonTrigger><Enabled>true</Enabled></LogonTrigger></Triggers><Settings><Enabled>true</Enabled></Settings><Actions><Exec><Command>"C:\Apps\helper.exe"</Command></Exec></Actions></Task>"#;
        let t = parse_scheduled_task_xml(r"\VendorHelper", xml).unwrap();
        assert!(t.enabled && t.logon && !t.boot && t.simple);
        assert_eq!(t.command, r"C:\Apps\helper.exe");
    }

    #[test]
    fn command_parser_handles_quoted_and_unquoted_paths() {
        let (exe, args) = parse_command_exe_and_args(r#""C:\Program Files\Foo\bar.exe" --tray"#);
        assert_eq!(exe.unwrap(), PathBuf::from(r"C:\Program Files\Foo\bar.exe"));
        assert_eq!(args, "--tray");
        let (exe2, args2) = parse_command_exe_and_args(r"C:\Tools\agent.exe /bg");
        assert_eq!(exe2.unwrap(), PathBuf::from(r"C:\Tools\agent.exe"));
        assert_eq!(args2, "/bg");
    }
}
