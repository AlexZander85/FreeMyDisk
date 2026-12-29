//! Read-only profile inventory. No path in a finding is a cleanup authorization.
pub mod decision;
mod history;
mod rules;
pub(crate) mod tools;

use crate::shared::{errors::CoreError, progress::CancellationToken};
use freemydisk_platform::{
    get_platform, is_link_or_reparse_point, PlatformApplications, PlatformFilesystem,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DAY: u64 = 86400;
const MAX_KEYS: usize = 250_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    WebCache,
    Shaders,
    Npm,
    Pnpm,
    Pip,
    Uv,
    CargoArchives,
    CargoSources,
    Logs,
    History,
    Database,
    Tools,
    Installer,
    QoderTemp,
    AndroidImage,
    AndroidTool,
    Rust,
    Node,
    Docker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    Running,
    RelatedProcess,
    ProcessUnknown,
    Linked,
    Incomplete,
    Lock,
    UpdateState,
    FutureTime,
    DefaultTool,
    Environment,
    ProjectPin,
    HasPackages,
    AvdReference,
    NoAvdPath,
    SettingsUnknown,
    Changed,
    LocalData,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub profile: String,
    pub path: PathBuf,
    pub kind: Kind,
    pub bytes: u64,
    pub files: u64,
    pub modified: u64,
    pub created: u64,
    pub older14: u64,
    pub older21: u64,
    pub previous_bytes: Option<u64>,
    pub previous_at: Option<u64>,
    pub stable_since: u64,
    pub signals: Vec<Signal>,
    pub references: Vec<PathBuf>,
    #[serde(skip)]
    stamp: [u8; 32],
}

impl Finding {
    fn new(profile: &str, path: &Path, kind: Kind, now: u64) -> Self {
        Self {
            profile: profile.to_owned(),
            path: path.to_owned(),
            kind,
            bytes: 0,
            files: 0,
            modified: 0,
            created: 0,
            older14: 0,
            older21: 0,
            previous_bytes: None,
            previous_at: None,
            stable_since: now,
            signals: Vec::new(),
            references: Vec::new(),
            stamp: [0; 32],
        }
    }
    fn signal(&mut self, signal: Signal) {
        if !self.signals.contains(&signal) {
            self.signals.push(signal);
        }
    }
    fn observe(&mut self, path: &Path, m: &fs::Metadata, now: u64) {
        let bytes = m.len();
        self.bytes = self.bytes.saturating_add(bytes);
        self.files += 1;
        let Ok(modified) = m.modified() else {
            self.signal(Signal::Incomplete);
            return;
        };
        let Ok(time) = modified.duration_since(UNIX_EPOCH) else {
            self.signal(Signal::Incomplete);
            return;
        };
        let created = m
            .created()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |t| t.as_secs());
        self.created = self.created.max(created);
        self.modified = self.modified.max(time.as_secs());
        if self.created.max(self.modified) > now + 60 {
            self.signal(Signal::FutureTime);
        }
        let age = now.saturating_sub(time.as_secs().max(created));
        if age >= 14 * DAY {
            self.older14 += bytes;
        }
        if age >= 21 * DAY {
            self.older21 += bytes;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.eq_ignore_ascii_case(".git")
            || name.eq_ignore_ascii_case(".env")
            || name.starts_with(".env.")
        {
            self.signal(Signal::LocalData);
        }
        // Dependency lockfiles (Cargo.lock, yarn.lock) do not imply a running build.
        if matches!(
            name.as_ref(),
            "LOCK" | ".lock" | "SingletonLock" | "index.lock" | ".cargo-lock"
        ) {
            self.signal(Signal::Lock);
        }
        // Independent of directory enumeration order. No file contents or names go to the history DB.
        let mut hasher = blake3::Hasher::new();
        hasher
            .update(path.as_os_str().as_encoded_bytes())
            .update(&bytes.to_le_bytes())
            .update(&time.as_nanos().to_le_bytes())
            .update(&created.to_le_bytes());
        for (acc, byte) in self.stamp.iter_mut().zip(hasher.finalize().as_bytes()) {
            *acc ^= byte;
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Match {
    pub first: PathBuf,
    pub second: PathBuf,
    pub files: u64,
    pub bytes: u64,
}
#[derive(Debug, Default, Serialize)]
pub struct Profile {
    pub bytes: u64,
    pub files: u64,
    pub areas: BTreeMap<String, u64>,
}
#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub captured_at: u64,
    pub profiles: BTreeMap<String, Profile>,
    pub items: Vec<Finding>,
    pub matches: Vec<Match>,
    pub skipped: u64,
    pub errors: u64,
    pub comparison_limited: bool,
    pub manifests: u64,
    pub inspected_entries: u64,
    pub pin_errors: u64,
    pub history_saved: bool,
    pub docker_wsl: Vec<tools::DockerBase>,
}

fn excluded(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

pub fn user_root() -> Result<PathBuf, CoreError> {
    let base = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or_else(|| CoreError::Validation("User profile unavailable".into()))?;
    if let Some(p) = base.parent().filter(|p| {
        p.file_name().is_some_and(|n| {
            n.eq_ignore_ascii_case("AntigravityProfiles") || n.eq_ignore_ascii_case("CodexProfiles")
        })
    }) {
        if let Some(home) = p.parent() {
            return Ok(home.to_owned());
        }
    }
    Ok(base)
}

struct Scan<'a, F> {
    report: Report,
    cancel: &'a CancellationToken,
    progress: F,
    last: Instant,
    files: u64,
    bytes: u64,
    keys: HashMap<[u8; 32], usize>,
    pairs: BTreeMap<(usize, usize), (u64, u64)>,
    platform: &'a dyn PlatformFilesystem,
}

fn profile_bucket(rel: &Path) -> (String, String, String) {
    let parts: Vec<_> = rel.iter().map(|s| s.to_string_lossy()).collect();
    let nested = parts.len() >= 2
        && ["AntigravityProfiles", "CodexProfiles", ".claude-accounts"]
            .iter()
            .any(|n| parts[0].eq_ignore_ascii_case(n));
    let (profile, rest) = if nested {
        (parts[..2].join("/"), &parts[2..])
    } else {
        ("main".to_string(), &parts[..])
    };
    let depth = match rest.first().map(|s| s.as_ref()) {
        Some(p) if p.eq_ignore_ascii_case("appdata") => 3,
        Some("codex-home") => 2,
        _ => 1,
    };
    let area = rest[..rest.len().min(depth)].join("/");
    (profile, area, rest.join("/").to_ascii_lowercase())
}

impl<F: FnMut(&Path, u64, u64)> Scan<'_, F> {
    fn tick(&mut self, path: &Path) -> Result<(), CoreError> {
        if self.cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        if self.last.elapsed() >= Duration::from_millis(200) {
            (self.progress)(path, self.files, self.bytes);
            self.last = Instant::now();
        }
        Ok(())
    }

    fn add(&mut self, profile: &str, path: &Path, kind: Kind) -> usize {
        let n = self.report.items.len();
        self.report
            .items
            .push(Finding::new(profile, path, kind, self.report.captured_at));
        n
    }

    fn count_file(&mut self, index: usize, path: &Path, m: &fs::Metadata) {
        let row = &mut self.report.items[index];
        row.observe(path, m, self.report.captured_at);
        if !matches!(row.kind, Kind::Npm | Kind::CargoArchives) || m.len() == 0 {
            return;
        }
        let Ok(rel) = path.strip_prefix(&row.path) else {
            return;
        };
        if row.kind == Kind::Npm && !rel.starts_with("content-v2") {
            return;
        }
        if row.kind == Kind::CargoArchives && !rel.extension().is_some_and(|e| e == "crate") {
            return;
        }
        match self.platform.get_file_identity(path) {
            Ok(id) if id.link_count == 1 && !id.is_reparse_or_symlink => {}
            Ok(_) => {
                row.signal(Signal::Linked);
                return;
            }
            Err(_) => {
                row.signal(Signal::Incomplete);
                return;
            }
        }
        let mut hash = blake3::Hasher::new();
        hash.update(rel.as_os_str().as_encoded_bytes())
            .update(&m.len().to_le_bytes());
        let key = *hash.finalize().as_bytes();
        if let Some(&first) = self.keys.get(&key) {
            if first != index {
                let pair = self.pairs.entry((first, index)).or_default();
                pair.0 += 1;
                pair.1 += m.len();
            }
        } else if self.keys.len() < MAX_KEYS {
            self.keys.insert(key, index);
        } else {
            self.report.comparison_limited = true;
        }
    }

    fn visit(
        &mut self,
        home: &Path,
        path: &Path,
        level: usize,
        inherited: Option<usize>,
    ) -> Result<(), CoreError> {
        self.tick(path)?;
        if level > 96 {
            self.problem(inherited);
            return Ok(());
        }
        let relative = path.strip_prefix(home).unwrap_or(path);
        let (profile, area, rel) = profile_bucket(relative);
        let current = inherited.or_else(|| {
            let kind = if profile
                .to_ascii_lowercase()
                .starts_with(".claude-accounts/")
            {
                rules::directory(&format!(".claude-accounts/{rel}"))?
            } else {
                rules::directory(&rel)?
            };
            Some(self.add(&profile, path, kind))
        });
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(e) if level == 0 => return Err(e.into()),
            Err(_) => {
                self.problem(current);
                return Ok(());
            }
        };
        let mut files = 0;
        let mut bytes = 0u64;
        for result in entries {
            self.tick(path)?;
            let Ok(entry) = result else {
                self.problem(current);
                continue;
            };
            let name = entry.file_name();
            if name.eq_ignore_ascii_case("AntigravityProxyBridge") {
                self.report.skipped += 1;
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                self.problem(current);
                continue;
            };
            if excluded(&meta) {
                self.report.skipped += 1;
                if let Some(i) = current {
                    self.report.items[i].signal(Signal::Linked);
                }
                continue;
            }
            if meta.is_dir() {
                if name.eq_ignore_ascii_case(".git") {
                    if let Some(i) = current {
                        self.report.items[i].signal(Signal::LocalData);
                    }
                }
                self.visit(home, &entry.path(), level + 1, current)?;
            } else if meta.is_file() {
                files += 1;
                bytes = bytes.saturating_add(meta.len());
                self.files += 1;
                self.bytes = self.bytes.saturating_add(meta.len());
                let index = current.or_else(|| {
                    let kind = rules::file(&rel, name.to_str()?)?;
                    Some(self.add(&profile, &entry.path(), kind))
                });
                if let Some(i) = index {
                    self.count_file(i, &entry.path(), &meta);
                }
            }
        }
        if files > 0 && path.starts_with(home) {
            let profile = self.report.profiles.entry(profile).or_default();
            profile.files += files;
            profile.bytes = profile.bytes.saturating_add(bytes);
            *profile.areas.entry(area).or_default() += bytes;
        }
        Ok(())
    }

    fn problem(&mut self, current: Option<usize>) {
        self.report.errors += 1;
        if let Some(i) = current {
            self.report.items[i].signal(Signal::Incomplete);
        }
    }
}

pub fn scan(
    home: &Path,
    projects: &[PathBuf],
    cancel: &CancellationToken,
    progress: impl FnMut(&Path, u64, u64),
) -> Result<Report, CoreError> {
    let volumes = get_platform().list_volumes();
    let roots: Vec<_> = volumes
        .as_ref()
        .map(|list| {
            list.iter()
                .filter(|v| !v.is_removable)
                .map(|v| PathBuf::from(&v.mount_point))
                .collect()
        })
        .unwrap_or_default();
    let mut report = scan_roots(home, projects, &roots, cancel, progress)?;
    if volumes.is_err() {
        report.comparison_limited = true;
    }
    Ok(report)
}

fn scan_roots(
    home: &Path,
    projects: &[PathBuf],
    disks: &[PathBuf],
    cancel: &CancellationToken,
    progress: impl FnMut(&Path, u64, u64),
) -> Result<Report, CoreError> {
    if !home.is_absolute()
        || home.parent().is_none()
        || home.ancestors().any(is_link_or_reparse_point)
    {
        return Err(CoreError::Validation("Unverified user profile".into()));
    }
    for root in projects {
        tools::validate_root(root)?;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let platform = get_platform();
    let before = platform.list_running_processes();
    let mut scan = Scan {
        cancel,
        progress,
        platform: &platform,
        last: Instant::now(),
        files: 0,
        bytes: 0,
        report: Report {
            captured_at: now,
            ..Report::default()
        },
        keys: HashMap::new(),
        pairs: BTreeMap::new(),
    };
    scan.visit(home, home, 0, None)?;
    for disk in disks {
        let cache = disk.join("cache/npm/_cacache");
        if !cache.starts_with(home)
            && cache.is_dir()
            && !cache.ancestors().any(is_link_or_reparse_point)
        {
            let profile = format!("npm {}", disk.display());
            let id = scan.add(&profile, &cache, Kind::Npm);
            scan.visit(home, &cache, 1, Some(id))?;
        }
    }
    for ((a, b), (files, bytes)) in scan.pairs {
        scan.report.matches.push(Match {
            first: scan.report.items[a].path.to_owned(),
            second: scan.report.items[b].path.to_owned(),
            files,
            bytes,
        });
    }
    scan.report
        .matches
        .sort_by_key(|m| std::cmp::Reverse(m.bytes));
    scan.report
        .items
        .retain(|item| item.files > 0 || !item.signals.is_empty());
    let mut inspected = scan.files;
    tools::annotate(&mut scan.report, home, projects, cancel, |path, depth| {
        inspected += 1;
        if depth == 0 || scan.last.elapsed() >= Duration::from_millis(200) {
            let current = if depth == 0 {
                path
            } else {
                path.parent().unwrap_or(path)
            };
            (scan.progress)(current, inspected, scan.bytes);
            scan.last = Instant::now();
        }
    })?;
    scan.report.inspected_entries = inspected;
    let after = platform.list_running_processes();
    let incomplete = before.is_err() || after.is_err();
    let procs: Vec<_> = before
        .into_iter()
        .flatten()
        .chain(after.into_iter().flatten())
        .collect();
    let names = rules::process_names(&procs);
    for item in &mut scan.report.items {
        if incomplete {
            item.signal(Signal::ProcessUnknown);
        }
        rules::activity(item, &procs, &names);
    }
    scan.report
        .items
        .sort_by_key(|i| std::cmp::Reverse(i.bytes));
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    (scan.progress)(home, inspected, scan.bytes);
    Ok(scan.report)
}

#[cfg(test)]
mod tests;
