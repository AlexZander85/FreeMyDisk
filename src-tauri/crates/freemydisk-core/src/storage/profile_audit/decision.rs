//! On-demand metadata checks. Entries only come from completed scans and confer no disposal rights.
use super::{excluded, rules, Finding, Kind, Report, Signal, DAY};
use crate::cleanup::{
    project_artifacts::git_safety::{self, GitArtifactStatus},
    protected_paths::ProtectedPathRegistry,
};
use crate::shared::{errors::CoreError, progress::CancellationToken};
use crate::storage::review::{inspect_index, IndexReview, SpaceReview};
use freemydisk_platform::{get_platform, PlatformApplications, PlatformFilesystem};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone)]
pub struct Target {
    path: PathBuf,
    bytes: u64,
    kind: Option<Kind>,
    worktree: bool,
    stamp: Option<[u8; 32]>,
}

impl Target {
    fn new(path: &Path, bytes: u64) -> Self {
        Self {
            path: path.to_owned(),
            bytes,
            kind: None,
            worktree: false,
            stamp: None,
        }
    }
}

type Entries = HashMap<PathBuf, Target>;
#[derive(Default)]
pub struct Targets {
    drives: HashMap<PathBuf, Entries>,
    profiles: Entries,
    #[cfg(windows)]
    windows: Entries,
}

impl Targets {
    pub fn publish_drive(&mut self, report: &SpaceReview) {
        let Some(volume) = report.root.ancestors().last() else {
            return;
        };
        let mut paths = Entries::new();
        for item in &report.items {
            let mut target = Target::new(&item.path, item.bytes);
            target.worktree = item.kind == "worktree";
            target.kind = item.signals.iter().find_map(|s| match *s {
                "node_cache" | "node_build" => Some(Kind::Npm),
                "python_cache" | "python_env" | "conda" => Some(Kind::Uv),
                "rust_target" | "cargo_cache" | "rust_incremental" => Some(Kind::Rust),
                "android" => Some(Kind::AndroidTool),
                _ => None,
            });
            paths.entry(item.path.clone()).or_insert(target);
        }
        self.drives.insert(volume.to_owned(), paths);
    }
    pub fn publish_profiles(&mut self, report: &Report) {
        self.profiles = report
            .items
            .iter()
            .map(|r| {
                let mut target = Target::new(&r.path, r.bytes);
                target.kind = Some(r.kind);
                target.stamp = Some(r.stamp);
                (r.path.clone(), target)
            })
            .collect();
    }
    #[cfg(windows)]
    pub fn publish_windows(
        &mut self,
        report: &crate::storage::review::windows_audit::WindowsAudit,
    ) {
        self.windows = report
            .locations
            .iter()
            .map(|r| (r.path.clone(), Target::new(&r.path, r.bytes)))
            .collect();
        for item in report.leftovers.iter().flatten() {
            let path = PathBuf::from(&item.path_or_key);
            self.windows
                .entry(path.clone())
                .or_insert_with(|| Target::new(&path, item.size_bytes));
        }
    }

    pub fn lookup(&self, path: &Path, source: &str) -> Option<Target> {
        // Match the original OS string too, since Path equality can collapse trailing separators.
        let entries = match source {
            "drives" => self.drives.get(path.ancestors().last()?)?,
            "profiles" => &self.profiles,
            #[cfg(windows)]
            "apps" | "windows" => &self.windows,
            _ => return None,
        };
        entries
            .get(path)
            .filter(|t| t.path.as_os_str() == path.as_os_str())
            .cloned()
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Evidence {
    pub bytes: u64,
    pub files: u64,
    pub newest: u64,
    pub recent_bytes: u64,
    pub recent_files: u64,
    pub errors: u64,
    pub skipped: u64,
    pub sampled: u64,
    pub owners: Vec<String>,
    pub examples: std::collections::BTreeMap<&'static str, String>,
    pub signals: Vec<&'static str>,
    pub git: Option<IndexReview>,
    pub checked_at: u64,
}
impl Evidence {
    fn flag(&mut self, key: &'static str) {
        if !self.signals.contains(&key) {
            self.signals.push(key);
        }
    }
    fn example(&mut self, key: &'static str, path: &Path, root: &Path) {
        let Ok(relative) = path.strip_prefix(root) else {
            return;
        };
        if !relative.as_os_str().is_empty() {
            self.examples
                .entry(key)
                .or_insert_with(|| relative.to_string_lossy().into_owned());
        }
    }
    fn activity(&mut self, row: &mut Finding) {
        let Ok(processes) = get_platform().list_running_processes() else {
            self.flag("process_unknown");
            return;
        };
        rules::activity(row, &processes, &rules::process_names(&processes));
        let root = row.path.to_string_lossy().replace('\\', "/").to_lowercase();
        let prefix = format!("{root}/");
        for p in processes {
            let Some(exe) = p.exe_path else {
                continue;
            };
            let exe = exe.replace('\\', "/").to_lowercase();
            if exe == root || exe.starts_with(&prefix) {
                self.flag("running");
                self.owners.push(p.name);
            }
        }
    }
    fn collect_signals(&mut self, row: &Finding) {
        for s in &row.signals {
            self.flag(match s {
                Signal::Running => "running",
                Signal::RelatedProcess => "related",
                Signal::LocalData => "local",
                Signal::FutureTime | Signal::Incomplete => "metadata",
                Signal::UpdateState => "updating",
                Signal::Lock => "lock_marker",
                _ => continue,
            });
        }
    }
}

fn guard(path: &Path) -> Result<(), CoreError> {
    if !path.is_absolute()
        || path.parent().is_none()
        || path.to_string_lossy().starts_with(r"\\")
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(CoreError::ScopeViolation(path.to_owned()));
    }
    for part in path.ancestors() {
        if excluded(&fs::symlink_metadata(part)?) {
            return Err(CoreError::ReparsePointViolation(part.to_owned()));
        }
    }
    Ok(())
}

fn marker(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    Some(match lower.as_str() {
        ".git" | ".svn" | ".hg" => "repo",
        ".env" | ".ssh" | ".gnupg" | ".aws" | ".npmrc" | "id_rsa" | "id_ed25519"
        | "credentials" | "secrets.json" => "local",
        "cargo.toml"
        | "package.json"
        | "pyproject.toml"
        | "go.mod"
        | "pom.xml"
        | ".nvmrc"
        | "rust-toolchain.toml" => "manifest",
        "cookies" | "login data" | "indexeddb" | "sessions" | "history" | "user data"
        | "local storage" => "state",
        ".cargo-lock" | "index.lock" | ".lock" | "singletonlock" | "lock" => "lock_marker",
        _ if lower.starts_with(".env.")
            || [".pem", ".key", ".pfx", ".kdbx"]
                .iter()
                .any(|e| lower.ends_with(e)) =>
        {
            "local"
        }
        _ if [
            ".db", ".sqlite", ".sqlite3", ".vhd", ".vhdx", ".docx", ".xlsx", ".psd", ".blend",
            ".bak",
        ]
        .iter()
        .any(|e| lower.ends_with(e)) =>
        {
            "state"
        }
        _ => return None,
    })
}

struct Pass {
    row: Finding,
    samples: BTreeSet<(u64, PathBuf)>,
    recent_files: u64,
    recent_bytes: u64,
}

fn observe(
    target: &Target,
    days: u64,
    now: u64,
    check: &mut Evidence,
    cancel: &CancellationToken,
    progress: &mut impl FnMut(u64),
) -> Result<Pass, CoreError> {
    guard(&target.path)?;
    let mut result = Pass {
        row: Finding::new("", &target.path, target.kind.unwrap_or(Kind::Logs), now),
        samples: BTreeSet::new(),
        recent_files: 0,
        recent_bytes: 0,
    };
    check.activity(&mut result.row);
    let start = Instant::now();
    let mut tick = start;
    let mut walk = walkdir::WalkDir::new(&target.path)
        .follow_links(false)
        .follow_root_links(false)
        .into_iter();
    while let Some(item) = walk.next() {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        if result.row.files >= 500_000 || start.elapsed() > Duration::from_secs(90) {
            check.flag("limit");
            break;
        }
        let Ok(entry) = item else {
            check.errors += 1;
            continue;
        };
        let meta = entry.metadata();
        if entry.depth() > 96
            || entry
                .file_name()
                .eq_ignore_ascii_case("AntigravityProxyBridge")
            || meta.as_ref().map_or(true, excluded)
        {
            if entry.file_type().is_dir() {
                walk.skip_current_dir();
            }
            if meta.is_err() {
                check.errors += 1;
            } else {
                check.skipped += 1;
            }
            continue;
        }
        let Ok(info) = meta else {
            continue;
        };
        if let Some(flag) = entry.file_name().to_str().and_then(marker) {
            check.flag(flag);
            check.example(flag, entry.path(), &target.path);
        }
        if !info.is_file() {
            continue;
        }
        result.row.observe(entry.path(), &info, now);
        let time = info
            .modified()
            .ok()
            .max(info.created().ok())
            .and_then(|v| v.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |t| t.as_secs());
        if now.saturating_sub(time) < days * DAY {
            result.recent_bytes = result.recent_bytes.saturating_add(info.len());
            result.recent_files += 1;
        }
        if result.samples.len() < 5 || result.samples.first().is_some_and(|(t, _)| *t < time) {
            result.samples.insert((time, entry.path().to_owned()));
            if result.samples.len() > 5 {
                result.samples.pop_first();
            }
        }
        if tick.elapsed() >= Duration::from_millis(200) {
            progress(result.row.files);
            tick = Instant::now();
        }
    }
    check.collect_signals(&result.row);
    Ok(result)
}

fn git_context(path: &Path, check: &mut Evidence) {
    let Some(repo) = path
        .ancestors()
        .skip(1)
        .find(|dir| dir.join(".git").try_exists().unwrap_or(true))
    else {
        return;
    };
    let marker = repo.join(".git");
    let admin = if marker.is_file() {
        let Some(admin) = git_safety::git_pointer(&marker) else {
            check.flag("git_unknown");
            return;
        };
        admin
    } else {
        marker
    };
    let index = admin.join("index");
    if guard(&index).is_err()
        || !fs::metadata(index).is_ok_and(|m| m.is_file() && m.len() <= 64 * 1024 * 1024)
    {
        check.flag("git_unknown");
        return;
    }
    let state = git_safety::inspect_repository(path);
    if state.has_git_lock() {
        check.flag("git_lock");
    }
    check.flag(match state.artifact_status(path) {
        GitArtifactStatus::Tracked => "tracked",
        GitArtifactStatus::NotIgnored => "not_ignored",
        GitArtifactStatus::Ignored => "ignored",
        GitArtifactStatus::NoRepo => "git_unknown",
    });
}

fn sample_locks(
    pass: &Pass,
    check: &mut Evidence,
    cancel: &CancellationToken,
) -> Result<(), CoreError> {
    for (_, path) in pass.samples.iter().rev() {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        if guard(path).is_err() {
            check.errors += 1;
            continue;
        }
        // Exclusive handles can block identity reads while Restart Manager can still find the owner.
        match get_platform().get_file_identity(path) {
            Ok(identity) if identity.link_count > 1 => {
                check.flag("shared");
                check.example("shared", path, &pass.row.path);
            }
            Ok(_) => {}
            Err(_) => check.flag("identity_unknown"),
        }
        #[cfg(windows)]
        match get_platform().get_locking_processes(path) {
            Ok(owners) => {
                check.sampled += 1;
                if !owners.is_empty() {
                    check.flag("busy");
                    check.example("busy", path, &pass.row.path);
                }
                check.owners.extend(owners.into_iter().map(|p| p.name));
            }
            Err(_) => check.flag("lock_unknown"),
        }
        #[cfg(not(windows))]
        check.flag("lock_unknown");
    }
    Ok(())
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn inspect(
    target: &Target,
    days: u64,
    cancel: &CancellationToken,
    mut progress: impl FnMut(u8, u64),
) -> Result<Evidence, CoreError> {
    if !matches!(days, 14 | 21 | 30 | 60 | 90) {
        return Err(CoreError::Validation("Unsupported age threshold".into()));
    }
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    let path = &target.path;
    guard(path)?;
    let initial = get_platform().get_file_identity(path);
    let mut check = Evidence::default();
    if ProtectedPathRegistry::is_protected(path) || ProtectedPathRegistry::is_self_asset(path) {
        check.flag("protected");
    }
    if guard(&path.join("CACHEDIR.TAG")).is_ok() && git_safety::has_valid_cachedir_tag(path) {
        check.flag("cache_tag");
    }
    git_context(path, &mut check);
    progress(1, 0);
    let first = observe(target, days, timestamp(), &mut check, cancel, &mut |n| {
        progress(1, n)
    })?;
    progress(2, first.row.files);
    sample_locks(&first, &mut check, cancel)?;
    if target.worktree && !check.signals.contains(&"limit") {
        match inspect_index(path, cancel) {
            Ok(index) => check.git = Some(index),
            Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
            Err(_) => check.flag("git_unknown"),
        }
    }
    for _ in 0..5 {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    progress(3, 0);
    let now = timestamp();
    let mut last = observe(target, days, now, &mut check, cancel, &mut |n| {
        progress(3, n)
    })?;
    guard(path)?;
    check.activity(&mut last.row);
    check.collect_signals(&last.row);
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    match (initial, get_platform().get_file_identity(path)) {
        (Ok(a), Ok(b))
            if a.device_id == b.device_id && a.file_index == b.file_index && a.file_index != 0 => {}
        (Ok(_), Ok(_)) => check.flag("replaced"),
        _ => check.flag("identity_unknown"),
    }
    if first.row.stamp != last.row.stamp
        || first.row.files != last.row.files
        || first.row.bytes != last.row.bytes
    {
        check.flag("changing");
    }
    if target.bytes != last.row.bytes || target.stamp.is_some_and(|v| v != last.row.stamp) {
        check.flag("different");
    }
    check.bytes = last.row.bytes;
    check.files = last.row.files;
    check.newest = last.row.created.max(last.row.modified);
    check.recent_files = last.recent_files;
    check.recent_bytes = last.recent_bytes;
    if let Some((_, latest)) = last.samples.last() {
        check.example("newest", latest, path);
    }
    check.owners.sort();
    check.owners.dedup();
    check.owners.truncate(8);
    check.checked_at = timestamp();
    Ok(check)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn active_executable_reaches_windows_restart_manager() {
        let path = std::env::current_exe().unwrap();
        let owners = get_platform().get_locking_processes(&path).unwrap();
        assert!(owners.iter().any(|p| p.pid == std::process::id()));
    }

    #[test]
    fn only_published_targets_and_no_descendant_or_expired_access() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("cache");
        let mut report = Report::default();
        let mut targets = Targets::default();
        report
            .items
            .push(Finding::new("main", &path, Kind::WebCache, 0));
        targets.publish_profiles(&report);
        assert!(targets.lookup(&path, "profiles").is_some());
        assert!(targets.lookup(&path, "drives").is_none());
        assert!(targets.lookup(&path.join("child"), "profiles").is_none());
        targets.publish_profiles(&Report::default());
        assert!(targets.lookup(&path, "profiles").is_none());
    }

    #[test]
    fn notices_equal_size_rename_between_passes_and_sensitive_markers() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("alpha"), b"123").unwrap();
        fs::write(root.join(".env"), b"test").unwrap();
        fs::write(root.join("Cargo.lock"), b"test").unwrap();
        let target = Target::new(root, 11);
        let token = CancellationToken::new();
        let check = inspect(&target, 21, &token, |phase, _| {
            if phase == 2 {
                fs::rename(root.join("alpha"), root.join("beta")).unwrap();
            }
        })
        .unwrap();
        assert_eq!((check.files, check.bytes), (3, 11));
        assert!(check.signals.contains(&"changing"));
        assert!(check.signals.contains(&"local"));
        assert_eq!(check.examples["local"], ".env");
        assert!(check.examples.contains_key("newest"));
        assert!(!check.signals.contains(&"lock_marker"));
        assert_eq!(check.recent_files, 3);
        assert_eq!(fs::read(root.join("beta")).unwrap(), b"123");
    }

    #[test]
    fn aborts_for_missing_cancelled_and_invalid_requests() {
        let dir = tempfile::tempdir().unwrap();
        let token = CancellationToken::new();
        let target = Target::new(dir.path(), 0);
        assert!(inspect(&target, 0, &token, |_, _| {}).is_err());
        assert!(inspect(
            &Target::new(&dir.path().join("missing"), 0),
            21,
            &token,
            |_, _| {}
        )
        .is_err());
        let result = inspect(&target, 21, &token, |phase, _| {
            if phase == 2 {
                token.cancel()
            }
        });
        assert!(matches!(result, Err(CoreError::Cancelled)));
    }
}
