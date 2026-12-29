use super::{get_journal, OperationRegistry};
use tauri::{AppHandle, Manager};

/// Trims the physical memory working set for both FreeMyDisk and any child processes
/// (such as WebView2 renderer/GPU processes), purging inactive pages back to Windows.
#[cfg(target_os = "windows")]
pub fn trim_process_working_set() {
    use std::collections::HashSet;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA,
    };

    // SAFETY: Only checked snapshot and process handles are closed. The sized entry is writable and the current pseudo-handle is borrowed.
    unsafe {
        // 1. Trim host process working set
        let current_handle = GetCurrentProcess();
        K32EmptyWorkingSet(current_handle);

        // 2. Identify all descendant processes (WebView2 browser, renderers, GPU, etc.)
        let current_pid = std::process::id();
        let mut app_pids = HashSet::new();
        app_pids.insert(current_pid);

        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot != INVALID_HANDLE_VALUE {
            let mut entries = Vec::new();
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

            if Process32FirstW(snapshot, &mut entry) != 0 {
                loop {
                    entries.push((entry.th32ProcessID, entry.th32ParentProcessID));
                    if Process32NextW(snapshot, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snapshot);

            // Expand descendant PIDs (up to 3 levels)
            for _ in 0..3 {
                let mut added = false;
                for (pid, parent_pid) in &entries {
                    if app_pids.contains(parent_pid) && !app_pids.contains(pid) {
                        app_pids.insert(*pid);
                        added = true;
                    }
                }
                if !added {
                    break;
                }
            }

            // Trim working set for all child processes
            for pid in app_pids {
                if pid != current_pid {
                    let child_h =
                        OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, 0, pid);
                    if !child_h.is_null() && child_h != INVALID_HANDLE_VALUE {
                        K32EmptyWorkingSet(child_h);
                        CloseHandle(child_h);
                    }
                }
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn trim_process_working_set() {}

/// Hides the window, cancels running scans and disposals, waits for them to stop
/// at an item boundary, flushes the journal and exits.
pub(super) fn shut_down_gracefully(app: &AppHandle) {
    static SHUTTING_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if SHUTTING_DOWN.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }

    for window in app.webview_windows().values() {
        let _ = window.hide();
    }
    let ops = app.state::<OperationRegistry>().inner().clone();
    ops.cancel(None);

    let app = app.clone();
    std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while ops.active_count() > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if let Ok(journal) = get_journal(&app) {
            if let Err(e) = journal.checkpoint_wal() {
                log::error!("WAL checkpoint failed: {e}");
            }
        }
        app.exit(0);
    });
}

pub(super) fn should_emit_progress(
    last: &mut Option<std::time::Instant>,
    now: std::time::Instant,
    completed: usize,
    total: usize,
) -> bool {
    if completed < total
        && last.is_some_and(|prev| now.duration_since(prev) < std::time::Duration::from_millis(80))
    {
        return false;
    }
    *last = Some(now);
    true
}

fn schedule_trims() {
    // Initial working-set trim 3 seconds after startup once UI has loaded.
    std::thread::spawn(|| {
        let started = std::time::Instant::now();
        std::thread::sleep(std::time::Duration::from_secs(3));
        trim_process_working_set();
        // Spawn periodic background working-set trimmer every 60s.
        let period = std::time::Duration::from_secs(60);
        std::thread::sleep(period.saturating_sub(started.elapsed()));
        loop {
            trim_process_working_set();
            std::thread::sleep(period);
        }
    });
}

pub(super) fn install_panic_hook() {
    use super::PANIC_JOURNAL;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        let payload = if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Unknown panic".to_string()
        };
        let location = panic_info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());

        // 1. Emergency flush of the WAL journal the app is actually using
        if let Some(journal) = PANIC_JOURNAL.get() {
            let _ = journal.emergency_flush();
        }

        // 2. Save structured symbolicated crash dump report to %LOCALAPPDATA%\FreeMyDisk\crash_reports
        let report = freemydisk_core::filesystem::crash_report::CrashDumpReport::new(
            payload,
            location,
            format!("{:#?}", backtrace),
        );
        let _ = report.save_to_disk();

        default_hook(panic_info);
    }));
}
pub(super) fn log_frontend_exception(error: String, stack: Option<String>) -> Result<(), String> {
    log::error!("Frontend Exception: {} | Stack: {:?}", error, stack);
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let log_dir = std::path::PathBuf::from(local_app_data)
            .join("FreeMyDisk")
            .join("logs");
        std::fs::create_dir_all(&log_dir).map_err(super::ipc_error)?;
        let log_file = log_dir.join("frontend_errors.log");
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_file)
            .map_err(super::ipc_error)?;
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        writeln!(f, "[{}] Error: {} | Stack: {:?}", timestamp, error, stack)
            .map_err(super::ipc_error)?;
    }
    Ok(())
}

#[cfg(windows)]
fn listen_for_dashboard_idle(app: &AppHandle) {
    use tauri::Listener;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    };
    use windows_core::Interface;

    let handle = app.clone();
    app.listen("diskspace-dashboard-idle", move |event| {
        let target = match event.payload() {
            "true" => COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
            "false" => COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
            _ => return,
        };
        let Some(window) = handle.get_webview_window("main") else {
            return;
        };
        let result = window.with_webview(move |view| {
            // SAFETY: with_webview runs on the owning UI thread and keeps the controller alive.
            let core = match unsafe { view.controller().CoreWebView2() } {
                Ok(core) => core,
                Err(error) => {
                    log::warn!("WebView2 controller unavailable: {error}");
                    return;
                }
            };
            // Older runtimes can lack the optional memory-target interface.
            let Ok(webview) = core.cast::<ICoreWebView2_19>() else {
                return;
            };
            // SAFETY: The queried interface is local to this callback and target is a documented enum value.
            if let Err(error) = unsafe { webview.SetMemoryUsageTargetLevel(target) } {
                log::warn!("Cannot change WebView2 memory target: {error}");
            }
        });
        if let Err(error) = result {
            log::warn!("Cannot dispatch WebView2 memory update: {error}");
        }
    });
}

pub(super) fn setup_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if let Some(icon) = app.default_window_icon() {
            let _ = window.set_icon(icon.clone());
        }
        let _ = window.show();
        let _ = window.set_focus();

        // Close stops running work cleanly; blur trims the working set.
        let handle = app.clone();
        window.on_window_event(move |event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                shut_down_gracefully(&handle);
            }
            tauri::WindowEvent::Focused(false) => {
                trim_process_working_set();
            }
            _ => {}
        });

        #[cfg(windows)]
        listen_for_dashboard_idle(app);
        schedule_trims();
    }
}
pub(super) fn register_journal(
    journal: &freemydisk_core::filesystem::journal::CrashRecoveryJournal,
) {
    if super::PANIC_JOURNAL.set(journal.clone()).is_err() {
        log::warn!("Panic journal already registered");
    }
}

#[cfg(test)]
mod tests {
    use super::should_emit_progress;
    use std::time::{Duration, Instant};

    #[test]
    fn progress_preserves_first_last_and_interval_boundary() {
        let start = Instant::now();
        let mut last = None;
        let mut send =
            |n, ms| should_emit_progress(&mut last, start + Duration::from_millis(ms), n, 5);
        assert!(send(1, 0));
        assert!(!send(2, 79));
        assert!(send(3, 80));
        assert!(!send(4, 81));
        assert!(send(5, 82));
        assert!(should_emit_progress(&mut None, start, 1, 1));
    }
}
