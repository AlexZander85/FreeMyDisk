//! Fixed diagnostic targets. No caller-supplied paths or commands.
use super::{
    skip, CancellationToken, CoreError, Duration, Instant, Path, PathBuf, Serialize, SystemTime,
    DAY,
};
use crate::applications::leftovers::{FilesystemLeftoverScanner, LeftoverCandidate};
use crate::shared::{paths::expand_path_variables, process::hidden_command};
use crate::system_maintenance::{scan_superseded_drivers, DriverScanReport};
use freemydisk_platform::windows::disk_cleanup::{
    volume_cache_estimate, VolumeCacheEstimate, VolumeCacheKind,
};
use freemydisk_platform::{get_platform, PlatformApplications};
use std::{fs, io::Read, process::Stdio};

#[derive(Debug, Serialize)]
pub struct WindowsAudit {
    pub locations: Vec<Location>,
    pub elevated: bool,
    pub recovery: Option<Recovery>,
    pub component_store: Option<ComponentStore>,
    pub estimates: Vec<VolumeCacheEstimate>,
    pub drivers: DriverScanReport,
    pub leftovers: Option<Vec<LeftoverCandidate>>,
}

#[derive(Debug, Default, Serialize)]
pub struct Location {
    pub path: PathBuf,
    pub kind: &'static str,
    pub files: u64,
    pub bytes: u64,
    pub older21: u64,
    pub inactive_days: Option<u64>,
    pub errors: u64,
    pub skipped: u64,
}

#[derive(Debug, Serialize, serde::Deserialize)]
pub struct Recovery {
    pub points: Option<u64>,
    pub shadows: Option<u64>,
    pub used: Option<u64>,
    pub allocated: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct ComponentStore {
    pub actual: String,
    pub packages: u64,
    pub recommended: bool,
}

const LOCATIONS: &[(&str, &str)] = &[
    ("components", r"${win_dir}\WinSxS"),
    ("installer", r"${win_dir}\Installer"),
    ("drivers", r"${win_dir}\System32\DriverStore\FileRepository"),
    ("updates", r"${win_dir}\SoftwareDistribution\Download"),
    (
        "delivery",
        r"${win_dir}\ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache",
    ),
    ("system_temp", r"${win_dir}\Temp"),
    ("dumps", r"${win_dir}\MEMORY.DMP"),
    ("dumps", r"${win_dir}\Minidump"),
    ("dumps", r"${win_dir}\LiveKernelReports"),
    ("dumps", r"${program_data}\Microsoft\Windows\WER"),
    ("dumps", r"${local_app_data}\CrashDumps"),
    ("installer", r"${program_data}\Package Cache"),
    ("setup_logs", r"${win_dir}\Panther"),
    ("servicing_logs", r"${win_dir}\Logs\CBS"),
    ("servicing_logs", r"${win_dir}\Logs\DISM"),
    ("previous", "Windows.old"),
    ("setup", "$WINDOWS.~BT"),
    ("setup", "$WINDOWS.~WS"),
    ("setup", "$WinREAgent"),
    ("setup", "$SysReset"),
    ("recovery", "Recovery"),
    ("paging", "pagefile.sys"),
    ("paging", "hiberfil.sys"),
    ("paging", "swapfile.sys"),
];

fn file_stats(row: &mut Location, meta: &fs::Metadata, now: SystemTime) {
    row.files += 1;
    row.bytes = row.bytes.saturating_add(meta.len());
    let Ok(modified) = meta.modified() else {
        row.errors += 1;
        return;
    };
    let newest = modified.max(meta.created().unwrap_or(modified));
    let Ok(age) = now.duration_since(newest) else {
        row.errors += 1;
        return;
    };
    let days = age.as_secs() / DAY;
    row.inactive_days = Some(row.inactive_days.map_or(days, |old| old.min(days)));
    if days >= 21 {
        row.older21 = row.older21.saturating_add(meta.len());
    }
}

fn measure(
    path: PathBuf,
    kind: &'static str,
    cancel: &CancellationToken,
    now: SystemTime,
    mut visit: impl FnMut(&Path, usize),
) -> Result<Option<Location>, CoreError> {
    let mut row = Location {
        path,
        kind,
        ..Location::default()
    };
    if !row.path.is_absolute()
        || row.path.to_string_lossy().starts_with(r"\\")
        || row
            .path
            .ancestors()
            .any(freemydisk_platform::is_link_or_reparse_point)
    {
        row.skipped += 1;
        return Ok(Some(row));
    }
    if matches!(fs::symlink_metadata(&row.path), Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
        return Ok(None);
    }
    let mut walk = walkdir::WalkDir::new(&row.path)
        .follow_links(false)
        .follow_root_links(false)
        .into_iter();
    while let Some(item) = walk.next() {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let Ok(entry) = item else {
            row.errors += 1;
            continue;
        };
        visit(entry.path(), entry.depth());
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let meta = entry.metadata();
        if entry.depth() > 96 || meta.as_ref().map_or(true, skip) {
            if entry.file_type().is_dir() {
                walk.skip_current_dir();
            }
            if meta.is_err() {
                row.errors += 1;
            } else {
                row.skipped += 1;
            }
            continue;
        }
        if let Some(info) = meta.ok().filter(|info| info.is_file()) {
            file_stats(&mut row, &info, now);
        }
    }
    Ok(Some(row))
}

fn query(
    program: &Path,
    args: &[&str],
    seconds: u64,
    cancel: &CancellationToken,
) -> Option<Vec<u8>> {
    if cancel.is_cancelled()
        || !program.is_absolute()
        || program.to_string_lossy().starts_with(r"\\")
        || program
            .ancestors()
            .any(freemydisk_platform::is_link_or_reparse_point)
    {
        return None;
    }
    let mut child = hidden_command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut data = Vec::new();
        stdout.take(512 * 1024).read_to_end(&mut data).map(|_| data)
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return reader.join().ok()?.ok(),
            Ok(Some(_)) => return None,
            Ok(None)
                if !cancel.is_cancelled() && start.elapsed() < Duration::from_secs(seconds) =>
            {
                std::thread::sleep(Duration::from_millis(80))
            }
            _ => {
                if let Err(error) = child.kill().and_then(|()| child.wait().map(|_| ())) {
                    log::warn!("Windows diagnostic did not stop: {error}");
                }
                return None;
            }
        }
    }
}

fn parse_dism(output: &str) -> Option<ComponentStore> {
    let value = |key: &str| {
        output
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(label, _)| label.trim() == key)
            .map(|(_, v)| v.trim())
    };
    let actual = value("Actual Size of Component Store")?;
    if actual.is_empty() || actual.len() > 40 {
        return None;
    }
    Some(ComponentStore {
        actual: actual.to_owned(),
        packages: value("Number of Reclaimable Packages")?.parse().ok()?,
        recommended: match value("Component Store Cleanup Recommended")? {
            "Yes" => true,
            "No" => false,
            _ => return None,
        },
    })
}

pub const STEPS: usize = LOCATIONS.len() + VolumeCacheKind::ALL.len() + 4;

#[derive(Clone, Copy)]
pub struct AuditProgress {
    pub step: usize,
    pub percent: u8,
    pub inspected: u64,
}

impl AuditProgress {
    fn stage(&mut self, step: usize) {
        self.step = step;
        // WinSxS usually contains most of the system entries. Leave 100% for publication.
        self.percent = if step == 0 {
            1
        } else {
            46 + ((step - 1) * 53 / (STEPS - 2)) as u8
        };
    }

    fn visit(&mut self, completed: usize, total: usize) {
        self.inspected += 1;
        if self.step == 0 && total > 0 {
            self.percent = 1 + (completed.min(total) * 44 / total) as u8;
        }
    }
}

pub fn scan(
    cancel: &CancellationToken,
    mut progress: impl FnMut(&str, usize, usize),
) -> Result<WindowsAudit, CoreError> {
    scan_with_progress(cancel, |path, p| progress(path, p.step, STEPS))
}

pub fn scan_with_progress(
    cancel: &CancellationToken,
    mut emit: impl FnMut(&str, AuditProgress),
) -> Result<WindowsAudit, CoreError> {
    let windir = expand_path_variables("${win_dir}");
    let system = windir.join("System32");
    let drive = windir
        .parent()
        .ok_or_else(|| CoreError::Validation("Missing Windows drive".into()))?;
    let elevated = freemydisk_platform::windows::is_elevated_windows();
    let mut locations = Vec::new();
    let now = SystemTime::now();
    let total = STEPS;
    let mut state = AuditProgress {
        step: 0,
        percent: 1,
        inspected: 0,
    };
    let mut last = Instant::now();
    for (i, (kind, template)) in LOCATIONS.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let path = drive.join(expand_path_variables(template));
        state.stage(i);
        emit(&path.to_string_lossy(), state);
        let mut children = 0;
        if *kind == "components"
            && path.is_absolute()
            && fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir() && !skip(&m))
            && !path.to_string_lossy().starts_with(r"\\")
            && !path
                .ancestors()
                .any(freemydisk_platform::is_link_or_reparse_point)
        {
            if let Ok(list) = fs::read_dir(&path) {
                for _ in list {
                    if cancel.is_cancelled() {
                        return Err(CoreError::Cancelled);
                    }
                    children += 1;
                }
            }
        }
        let mut started = 0usize;
        if let Some(row) = measure(path, kind, cancel, now, |entry, depth| {
            if depth == 1 {
                started += 1;
            }
            let previous = state.percent;
            state.visit(started.saturating_sub(1), children);
            if state.inspected == 1
                || previous != state.percent
                || last.elapsed() >= Duration::from_millis(200)
            {
                emit(&entry.to_string_lossy(), state);
                last = Instant::now();
            }
        })? {
            locations.push(row);
        }
    }
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    let background = freemydisk_platform::io_priority::BackgroundExecutionGuard::enter();
    state.stage(LOCATIONS.len());
    emit("VSS", state);
    let recovery = query(
        &system.join(r"WindowsPowerShell\v1.0\powershell.exe"),
        &[
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("recovery.ps1"),
        ],
        32,
        cancel,
    )
    .and_then(|data| serde_json::from_slice(&data).ok());
    state.stage(LOCATIONS.len() + 1);
    emit("DISM", state);
    let component_store = if elevated {
        query(
            &system.join("dism.exe"),
            &[
                "/Online",
                "/English",
                "/Cleanup-Image",
                "/AnalyzeComponentStore",
            ],
            180,
            cancel,
        )
        .and_then(|data| parse_dism(&String::from_utf8_lossy(&data)))
    } else {
        None
    };
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    let mut estimates = Vec::new();
    for (i, kind) in VolumeCacheKind::ALL.into_iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        state.stage(LOCATIONS.len() + 2 + i);
        emit(kind.handler_name(), state);
        match volume_cache_estimate(kind) {
            Ok(estimate) => estimates.push(estimate),
            Err(error) => log::warn!("Windows estimate unavailable for {kind:?}: {error}"),
        }
    }
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    state.stage(total - 2);
    emit("PnPUtil", state);
    let drivers = scan_superseded_drivers();
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    drop(background);
    state.stage(total - 1);
    emit("AppData", state);
    let leftovers = get_platform()
        .list_installed_apps()
        .ok()
        .filter(|apps| !apps.is_empty())
        .map(|apps| {
            let names = apps.into_iter().map(|a| a.name.to_lowercase()).collect();
            FilesystemLeftoverScanner::scan_with_progress(&names, &mut |entry| {
                if cancel.is_cancelled() {
                    return false;
                }
                state.visit(0, 0);
                if last.elapsed() >= Duration::from_millis(200) {
                    emit(&entry.to_string_lossy(), state);
                    last = Instant::now();
                }
                true
            })
        });
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    emit("AppData", state);
    Ok(WindowsAudit {
        estimates,
        drivers,
        leftovers,
        locations,
        elevated,
        recovery,
        component_store,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_moves_within_first_stage_and_never_finishes_early() {
        let mut state = AuditProgress {
            step: 0,
            percent: 1,
            inspected: 0,
        };
        state.visit(0, 0);
        assert_eq!(state.percent, 1);
        state.visit(1, 2);
        assert!(state.percent > 1);
        state.visit(4, 2);
        assert_eq!(state.percent, 45);
        for step in 1..STEPS {
            let last = state.percent;
            state.stage(step);
            assert!((last..100).contains(&state.percent));
        }
        assert_eq!((state.inspected, state.percent), (3, 99));
    }

    #[test]
    fn cancellation_during_a_single_folder_stops_the_walk() {
        let root = tempfile::tempdir().unwrap();
        for n in 0..8 {
            fs::write(root.path().join(n.to_string()), [0; 7]).unwrap();
        }
        let token = CancellationToken::new();
        let mut visited = 0;
        let result = measure(
            root.path().to_owned(),
            "components",
            &token,
            SystemTime::now(),
            |_, depth| {
                if depth == 1 {
                    visited += 1;
                }
                if visited == 3 {
                    token.cancel();
                }
            },
        );
        assert!(matches!(result, Err(CoreError::Cancelled)));
        assert_eq!(visited, 3);
    }

    #[test]
    fn dism_unknown_is_not_zero() {
        let sample="Actual Size of Component Store : 4.88 GB\r\nNumber of Reclaimable Packages : 0\r\nComponent Store Cleanup Recommended : No";
        let info = parse_dism(sample).unwrap();
        assert_eq!(info.packages, 0);
        assert!(!info.recommended);
        assert_eq!(info.actual, "4.88 GB");
        assert!(parse_dism("Error: 740").is_none());
        assert!(parse_dism(&sample.replace("No", "Unknown")).is_none());
        assert!(
            parse_dism(&sample.replace("No", "Yes"))
                .unwrap()
                .recommended
        );
    }

    #[test]
    fn metadata_age_boundaries_and_cancellation() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("dump.dmp");
        fs::write(&path, [0; 17]).unwrap();
        let t = CancellationToken::new();
        let meta = fs::metadata(&path).unwrap();
        let now = meta.created().unwrap().max(meta.modified().unwrap());
        let run = |secs| {
            measure(
                home.path().to_owned(),
                "dumps",
                &t,
                now + Duration::from_secs(secs),
                |_, _| {},
            )
        };
        assert_eq!(run(21 * DAY - 1).unwrap().unwrap().older21, 0);
        let row = run(21 * DAY).unwrap().unwrap();
        assert_eq!((row.files, row.bytes, row.older21), (1, 17, 17));
        assert!(
            measure(home.path().join("missing"), "setup", &t, now, |_, _| {})
                .unwrap()
                .is_none()
        );
        t.cancel();
        assert!(matches!(run(0), Err(CoreError::Cancelled)));
        assert_eq!(fs::metadata(path).unwrap().len(), 17);
    }
}
