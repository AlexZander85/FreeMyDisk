//! One metadata pass per volume. Logical sizes are never a promise of reclaimed space.
use crate::cleanup::project_artifacts::git_safety;
use crate::cleanup::protected_paths::ProtectedPathRegistry;
use crate::shared::errors::CoreError;
use crate::shared::progress::CancellationToken;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
mod branch;
mod development;
mod trends;
#[cfg(target_os = "windows")]
pub mod windows_audit;

const MIB: u64 = 1024 * 1024;
const DAY: u64 = 86400;

#[derive(Debug, Serialize)]
pub struct SpaceReview {
    pub root: PathBuf,
    pub logical_bytes: u64,
    pub files: u64,
    pub unreadable: u64,
    pub skipped_links: u64,
    pub largest: Vec<ReviewEntry>,
    pub items: Vec<ReviewEntry>,
    pub omitted: usize,
    pub trends: Option<trends::Trends>,
}

#[derive(Debug, Serialize)]
pub struct ReviewEntry {
    pub path: PathBuf,
    pub kind: &'static str,
    pub bytes: u64,
    pub inactive_days: u64,
    pub build_bytes: u64,
    pub branch: Option<String>,
    pub signals: Vec<&'static str>,
}

#[derive(Default)]
struct Stats {
    compressed: bool,
    rust_target: bool,
    dep_graph: bool,
    query_cache: bool,
    incremental: bool,
    size: u64,
    builds: u64,
    newest: Option<SystemTime>,
    has_env: bool,
    env_template: bool,
    contains_repo: bool,
    partial: bool,
    linked: bool,
}

impl Stats {
    fn add(&mut self, child: Self) {
        self.compressed |= child.compressed;
        self.incremental |= child.incremental || (child.dep_graph && child.query_cache);
        self.size = self.size.saturating_add(child.size);
        self.builds = self.builds.saturating_add(child.builds);
        self.newest = self.newest.max(child.newest);
        self.has_env |= child.has_env;
        self.env_template |= child.env_template;
        self.contains_repo |= child.contains_repo;
        self.partial |= child.partial;
        self.linked |= child.linked;
    }

    fn entry(&self, path: &Path, kind: &'static str, now: SystemTime) -> ReviewEntry {
        let mut signals = Vec::new();
        if self.compressed {
            signals.push("compressed");
        }
        if self.partial {
            signals.push("partial");
        }
        if self.linked {
            signals.push("links");
        }
        if self.has_env {
            signals.push("env");
        } else if self.env_template {
            signals.push("env_template");
        }
        if self.contains_repo {
            signals.push("nested");
        }
        let inactive_days = self
            .newest
            .and_then(|last| now.duration_since(last).ok())
            .map_or(0, |d| d.as_secs() / DAY);
        ReviewEntry {
            path: path.to_owned(),
            kind,
            bytes: self.size,
            inactive_days,
            build_bytes: self.builds,
            branch: None,
            signals,
        }
    }
}

fn windows_kind(relative: &str) -> Option<&'static str> {
    match relative {
        "windows/winsxs" => Some("components"),
        "windows/installer" | "windows/system32/driverstore" | "programdata/package cache" => {
            Some("installer")
        }
        "windows/softwaredistribution/download" => Some("updates"),
        "windows/temp" => Some("system_temp"),
        "windows/minidump" | "windows/livekernelreports" | "programdata/microsoft/windows/wer" => {
            Some("dumps")
        }
        "$recycle.bin" => Some("bin"),
        "windows.old" => Some("previous"),
        "$windows.~bt" | "$windows.~ws" | "$winreagent" | "$sysreset" | "esd" => Some("setup"),
        _ if ProtectedPathRegistry::is_windows_backup(relative) => Some("backup"),
        _ => None,
    }
}

fn folder_kind(path: &Path, root: &Path) -> Option<&'static str> {
    let leaf = path.file_name()?.to_str()?.to_ascii_lowercase();
    if path.parent() == Some(root)
        || matches!(
            leaf.as_str(),
            "winsxs"
                | "installer"
                | "driverstore"
                | "cache"
                | "download"
                | "temp"
                | "minidump"
                | "livekernelreports"
                | "wer"
        )
    {
        let relative = path
            .strip_prefix(root)
            .ok()?
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        if let Some(kind) = windows_kind(&relative) {
            return Some(kind);
        }
    }
    let parent = path
        .parent()?
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let kind = match leaf.as_str() {
        "node_modules" | "target" | ".next" | ".gradle" | ".venv" | ".turbo" | ".zig-cache"
        | ".nox" => "build",
        ".git" => "history",
        "conversations" | "brain" | "codex-home" | ".claude" | "sessions" => "agent_data",
        "backup" | "backups" | "filehistory" | "windowsimagebackup" => "backup",
        "dxcache" if parent == "nvidia" => "shaders",
        "npm-cache" | ".pnpm-store" | "pnpm-store" | "uv_cache" | "uv-cache" | ".cache"
        | "cache" | "caches" => "cache",
        "temp" | "tmp" | "uch-tmp" => "temp",
        "downloads" => "downloads",
        _ if development::category(path, &parent, &leaf).is_some() => "dev",
        _ if parent == "downloads" => "download",
        _ if matches!(parent.as_str(), "tmp" | "temp" | "uch-tmp") => "scratch",
        _ if parent.ends_with("-qa") && leaf.starts_with("night-") => "qa",
        _ if leaf.contains("-backup-") || leaf.ends_with("-backups") => "backup",
        _ if path.parent() == Some(root)
            && (leaf.ends_with("-wt") || leaf.ends_with("-acc") || leaf.ends_with("-qa")) =>
        {
            "agents"
        }
        _ => return None,
    };
    Some(kind)
}

fn old_download(path: &Path, age: Duration) -> bool {
    age.as_secs() >= 30 * DAY
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|p| p.eq_ignore_ascii_case("downloads"))
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "exe" | "msi" | "iso" | "rar" | "zip" | "7z"
                )
            })
}

fn skip(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

fn inspect_checkout(path: &Path, stats: &mut Stats, now: SystemTime) -> Option<ReviewEntry> {
    let Some(admin) = git_safety::git_pointer(&path.join(".git")) else {
        return Some(stats.entry(path, "broken", now));
    };
    if !git_safety::is_worktree_admin(&admin) {
        return None;
    }
    if !git_safety::is_linked_checkout(&admin, path) {
        return Some(stats.entry(path, "broken", now));
    }
    for name in ["HEAD", "logs/HEAD", "ORIG_HEAD"] {
        let file = admin.join(name);
        match fs::symlink_metadata(file) {
            Ok(m) if !skip(&m) => stats.newest = stats.newest.max(m.modified().ok()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound && name != "HEAD" => {}
            _ => stats.partial = true,
        }
    }
    let mut row = stats.entry(path, "worktree", now);
    row.branch = git_safety::read_head_branch(&admin);
    if git_safety::has_operation_lock(&admin) {
        row.signals.push("locked");
    }
    if !admin.join("index").is_file() || row.branch.is_none() {
        row.signals.push("unknown");
    }
    if row
        .branch
        .as_deref()
        .is_some_and(|b| b.starts_with("detached@"))
    {
        row.signals.push("detached");
    }
    Some(row)
}

struct Scan<'a, F> {
    configured: Vec<(PathBuf, &'static str)>,
    cancel: &'a CancellationToken,
    progress: F,
    last: Instant,
    now: SystemTime,
    report: SpaceReview,
}

impl<F: FnMut(&Path, u64, u64)> Scan<'_, F> {
    fn record(&mut self, row: ReviewEntry) {
        self.report.items.push(row);
        if self.report.items.len() >= 4096 {
            self.trim(2048);
        }
    }

    fn trim(&mut self, limit: usize) {
        let items = &mut self.report.items;
        items.sort_by_key(|row| {
            (
                !matches!(
                    row.kind,
                    "worktree"
                        | "broken"
                        | "previous"
                        | "setup"
                        | "components"
                        | "installer"
                        | "updates"
                        | "system_temp"
                        | "dumps"
                ),
                std::cmp::Reverse(row.bytes),
            )
        });
        self.report.omitted += items.len().saturating_sub(limit);
        items.truncate(limit);
    }

    fn walk(&mut self, path: &Path, depth: usize) -> Result<Stats, CoreError> {
        if self.cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let mut stats = Stats::default();
        if depth > 96 {
            self.report.unreadable += 1;
            stats.partial = true;
            return Ok(stats);
        }
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(e) if depth == 0 => return Err(e.into()),
            Err(_) => {
                self.report.unreadable += 1;
                stats.partial = true;
                return Ok(stats);
            }
        };
        let mut git_file = false;
        let mut repo = false;
        for result in entries {
            if self.cancel.is_cancelled() {
                return Err(CoreError::Cancelled);
            }
            let Some((entry, meta)) = result
                .ok()
                .and_then(|entry| entry.metadata().ok().map(|m| (entry, m)))
            else {
                self.report.unreadable += 1;
                stats.partial = true;
                continue;
            };
            if skip(&meta) {
                self.report.skipped_links += 1;
                stats.linked = true;
                continue;
            }
            if let Ok(t) = meta.modified() {
                stats.newest = stats.newest.max(Some(t));
                stats.newest = stats.newest.max(meta.created().ok());
            } else {
                stats.partial = true;
            }
            let name = entry.file_name();
            if name.eq_ignore_ascii_case(".git") {
                repo = true;
                git_file = meta.is_file();
            }
            if meta.is_dir() {
                let child_path = entry.path();
                let child = self.walk(&child_path, depth + 1)?;
                if depth == 0 {
                    self.report
                        .largest
                        .push(child.entry(&child_path, "folder", self.now));
                }
                stats.add(child);
            } else {
                self.file(&entry, &meta, &mut stats, depth);
            }
            if self.last.elapsed() >= Duration::from_millis(200) {
                (self.progress)(path, self.report.files, self.report.logical_bytes);
                self.last = Instant::now();
            }
        }
        if git_file {
            if let Some(row) = inspect_checkout(path, &mut stats, self.now) {
                self.record(row);
            }
        }
        stats.contains_repo |= repo;
        if depth > 0 {
            self.classify(path, &mut stats);
        }
        Ok(stats)
    }

    fn file(&mut self, entry: &fs::DirEntry, meta: &fs::Metadata, stats: &mut Stats, depth: usize) {
        let size = meta.len();
        stats.size = stats.size.saturating_add(size);
        self.report.files += 1;
        self.report.logical_bytes = self.report.logical_bytes.saturating_add(size);
        let name = entry.file_name();
        let Some(text) = name.to_str() else { return };
        #[cfg(windows)]
        let compressed = {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_COMPRESSED;
            meta.file_attributes() & FILE_ATTRIBUTE_COMPRESSED != 0 && size > 0
        };
        #[cfg(not(windows))]
        let compressed = false;
        stats.compressed |= compressed;
        match text {
            ".rustc_info.json" => stats.rust_target = true,
            "dep-graph.bin" => stats.dep_graph = true,
            "query-cache.bin" => stats.query_cache = true,
            _ => {}
        }
        if text.eq_ignore_ascii_case(".env")
            || text
                .get(..5)
                .is_some_and(|s| s.eq_ignore_ascii_case(".env."))
        {
            if matches!(
                text.to_ascii_lowercase().as_str(),
                ".env.example" | ".env.sample" | ".env.template"
            ) {
                stats.env_template = true;
            } else {
                stats.has_env = true;
            }
        }
        if size < 20 * MIB {
            return;
        }
        let lower = text.to_ascii_lowercase();
        let age = meta
            .modified()
            .ok()
            .max(meta.created().ok())
            .and_then(|t| self.now.duration_since(t).ok())
            .unwrap_or_default();
        let kind = if old_download(&entry.path(), age) {
            "old_download"
        } else if development::model(&entry.path(), &lower) {
            "model_file"
        } else if size < 256 * MIB {
            return;
        } else if lower.ends_with(".vhdx") || lower.ends_with(".vhd") {
            "virtual_disk"
        } else if lower.ends_with(".dmp") {
            "dumps"
        } else if depth == 0
            && matches!(
                lower.as_str(),
                "pagefile.sys" | "hiberfil.sys" | "swapfile.sys"
            )
        {
            "paging"
        } else if size >= 1024 * MIB {
            "large_file"
        } else {
            return;
        };
        self.record(
            Stats {
                size,
                compressed,
                newest: meta.modified().ok().max(meta.created().ok()),
                ..Stats::default()
            }
            .entry(&entry.path(), kind, self.now),
        );
    }

    fn classify(&mut self, path: &Path, stats: &mut Stats) {
        let external = if stats.rust_target {
            Some("rust_target")
        } else if stats.incremental
            && path.file_name().is_some_and(|s| {
                s.to_string_lossy()
                    .to_ascii_lowercase()
                    .ends_with("incremental")
            })
        {
            Some("rust_incremental")
        } else {
            None
        };
        let detected = folder_kind(path, &self.report.root);
        let configured = (stats.size >= 8 * MIB)
            .then(|| development::configured_tool(path, &self.configured))
            .flatten();
        let Some(kind) = detected.or_else(|| external.or(configured).map(|_| "dev")) else {
            return;
        };
        if kind == "build" || external.is_some() {
            stats.builds = stats.size;
        }
        let tool = external.or(configured).or_else(|| development::tool(path));
        let threshold = if tool.is_some() { 8 } else { 64 };
        if stats.size < threshold * MIB
            && !matches!(
                kind,
                "previous"
                    | "components"
                    | "installer"
                    | "setup"
                    | "updates"
                    | "system_temp"
                    | "dumps"
                    | "backup"
                    | "shaders"
            )
        {
            return;
        }
        if stats.size > 0 || stats.partial {
            let mut row = stats.entry(path, kind, self.now);
            row.signals.extend(tool);
            if configured.is_some() {
                row.signals.push("configured");
            }
            self.record(row);
        }
    }
}

pub fn review_space(
    root: &Path,
    cancel: &CancellationToken,
    progress: impl FnMut(&Path, u64, u64),
) -> Result<SpaceReview, CoreError> {
    if !root.is_dir()
        || root
            .ancestors()
            .any(freemydisk_platform::is_link_or_reparse_point)
    {
        return Err(CoreError::Validation(
            "Expected a local directory without links".into(),
        ));
    }
    let mut scan = Scan {
        configured: development::configured(),
        cancel,
        progress,
        last: Instant::now(),
        now: SystemTime::now(),
        report: SpaceReview {
            root: root.to_owned(),
            logical_bytes: 0,
            files: 0,
            unreadable: 0,
            skipped_links: 0,
            largest: Vec::new(),
            items: Vec::new(),
            omitted: 0,
            trends: None,
        },
    };
    let processes = development::processes();
    scan.walk(root, 0)?;
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    scan.report
        .largest
        .sort_by_key(|row| std::cmp::Reverse(row.bytes));
    scan.report.largest.truncate(12);
    scan.trim(2048);
    development::mark_activity(&mut scan.report.items, processes, development::processes());
    (scan.progress)(root, scan.report.files, scan.report.logical_bytes);
    Ok(scan.report)
}

#[derive(Debug, Default, Serialize)]
pub struct IndexReview {
    pub branch_facts: Option<branch::BranchFacts>,
    pub changed: u64,
    pub unlisted: u64,
    pub absent: usize,
    pub skipped: u64,
    pub locked: bool,
}

/// Compares names, sizes and timestamps locally. Never invokes Git filters or hooks.
pub fn inspect_index(root: &Path, cancel: &CancellationToken) -> Result<IndexReview, CoreError> {
    use std::collections::HashMap;
    use std::io::Read;
    let invalid = || CoreError::Validation("Unverified worktree or unsupported Git index".into());
    if root
        .ancestors()
        .any(freemydisk_platform::is_link_or_reparse_point)
    {
        return Err(invalid());
    }
    let admin = git_safety::git_pointer(&root.join(".git")).ok_or_else(invalid)?;
    if !git_safety::is_linked_checkout(&admin, root) {
        return Err(invalid());
    }
    let index = admin.join("index");
    let before = fs::symlink_metadata(&index)?;
    if !before.is_file() || skip(&before) || before.len() > 64 * MIB {
        return Err(invalid());
    }
    let mut buf = Vec::new();
    fs::File::open(&index)?
        .take(64 * MIB + 1)
        .read_to_end(&mut buf)?;
    let mut tracked = HashMap::new();
    git_safety::visit_index(&buf, |name, time, size| {
        tracked.insert(name.to_owned(), (time, size));
    })
    .ok_or_else(invalid)?;
    let mut review = IndexReview {
        locked: git_safety::has_operation_lock(&admin),
        ..IndexReview::default()
    };
    let mut entries = walkdir::WalkDir::new(root)
        .min_depth(1)
        .follow_links(false)
        .into_iter();
    while let Some(result) = entries.next() {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let Ok(entry) = result else {
            review.skipped += 1;
            continue;
        };
        let meta = entry.metadata();
        if entry.file_name().eq_ignore_ascii_case(".git") || meta.as_ref().map_or(true, skip) {
            if entry.depth() > 1 || !entry.file_name().eq_ignore_ascii_case(".git") {
                review.skipped += 1;
            }
            if entry.file_type().is_dir() {
                entries.skip_current_dir();
            }
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry.path().strip_prefix(root).map_err(|_| invalid())?;
        let Some(name) = rel.to_str() else {
            review.skipped += 1;
            continue;
        };
        let Some((time, size)) = tracked.remove(&name.replace('\\', "/")) else {
            review.unlisted += 1;
            continue;
        };
        let meta = meta.map_err(|_| invalid())?;
        let stamp = meta.modified()?.duration_since(SystemTime::UNIX_EPOCH).ok();
        if stamp.map(|t| t.as_secs()) != Some(u64::from(time)) || meta.len() != u64::from(size) {
            review.changed += 1;
        }
    }
    review.absent = tracked.len();
    if !review.locked && !git_safety::has_operation_lock(&admin) {
        review.branch_facts = branch::inspect(root, &admin, cancel);
    }
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    let after = fs::symlink_metadata(index)?;
    if before.len() != after.len()
        || before.modified()? != after.modified()?
        || !git_safety::is_linked_checkout(&admin, root)
    {
        return Err(invalid());
    }
    review.locked |= git_safety::has_operation_lock(&admin);
    if review.locked {
        review.branch_facts = None;
    }
    Ok(review)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn agent_and_system_data_are_not_counted_twice() {
        let d = tempdir().unwrap();
        for name in [
            "Windows.old/Users",
            "Windows/Installer",
            "$Windows.~BT",
            "Windows/WinSxS",
            "WindowsImageBackup",
        ] {
            let path = d.path().join(name);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("test"), [1; 20]).unwrap();
        }
        let token = CancellationToken::new();
        let mut ticks = 0;
        let r = review_space(d.path(), &token, |_, _, _| ticks += 1).unwrap();
        assert_eq!((r.files, r.logical_bytes), (5, 100));
        for kind in ["previous", "installer", "components", "setup", "backup"] {
            assert!(r.items.iter().any(|item| item.kind == kind), "{kind}");
        }
        assert!(ticks > 0);
        token.cancel();
        assert!(matches!(
            review_space(d.path(), &token, |_, _, _| {}),
            Err(CoreError::Cancelled)
        ));
    }

    #[test]
    fn verifies_backlinks_and_reports_local_data_without_running_git() {
        let d = tempdir().unwrap();
        let repo = d.path().join("checkout");
        let admin = d.path().join("repo/.git/worktrees/task");
        fs::create_dir_all(&admin).unwrap();
        fs::create_dir_all(repo.join("target")).unwrap();
        fs::write(repo.join(".git"), format!("gitdir: {}", admin.display())).unwrap();
        fs::write(admin.join("commondir"), "../..").unwrap();
        fs::write(admin.join("HEAD"), "a".repeat(40)).unwrap();
        fs::write(admin.join("locked"), "agent").unwrap();
        fs::write(repo.join(".env"), "test").unwrap();
        fs::write(repo.join("target/temp"), [0; 100]).unwrap();
        fs::write(repo.join("source"), "changed").unwrap();
        let mut index = b"DIRC\0\0\0\x02\0\0\0\x02".to_vec();
        for name in ["missing", "source"] {
            let start = index.len();
            index.extend([0; 62]);
            index.extend(name.as_bytes());
            index.push(0);
            index.resize(start + (index.len() - start).next_multiple_of(8), 0);
        }
        index.extend([0; 20]);
        fs::write(admin.join("index"), &index).unwrap();
        let token = CancellationToken::new();
        let run = || review_space(d.path(), &token, |_, _, _| {}).unwrap();
        assert!(run().items.iter().any(|i| i.kind == "broken"));
        assert!(inspect_index(&repo, &token).is_err());
        fs::write(
            admin.join("gitdir"),
            repo.join(".git").display().to_string(),
        )
        .unwrap();
        let r = run();
        let row = r.items.iter().find(|i| i.kind == "worktree").unwrap();
        assert_eq!(row.build_bytes, 100);
        for signal in ["locked", "detached", "env"] {
            assert!(row.signals.contains(&signal));
        }
        let review = inspect_index(&repo, &token).unwrap();
        assert_eq!((review.absent, review.changed, review.unlisted), (1, 1, 2));
        assert!(review.locked);
        fs::write(admin.join("index"), "invalid").unwrap();
        assert!(inspect_index(&repo, &token).is_err());
    }

    #[test]
    fn old_installers_are_review_only_and_templates_are_not_local_env() {
        let old = Duration::from_secs(30 * DAY);
        let setup = Path::new("Downloads/setup.MSI");
        assert!(old_download(setup, old));
        assert!(!old_download(setup, old - Duration::from_secs(1)));
        assert!(!old_download(Path::new("Windows/Installer/setup.msi"), old));
        let root = tempdir().unwrap();
        let backup = root.path().join("Windows.old");
        fs::create_dir(&backup).unwrap();
        fs::write(backup.join(".env.example"), "sample").unwrap();
        let scan = || review_space(root.path(), &CancellationToken::new(), |_, _, _| {}).unwrap();
        assert_eq!(scan().items[0].signals, ["env_template"]);
        fs::write(backup.join(".env.local"), "user").unwrap();
        assert_eq!(scan().items[0].signals, ["env"]);
    }

    #[test]
    fn separate_git_dir_is_not_a_linked_worktree() {
        let d = tempdir().unwrap();
        fs::write(d.path().join(".git"), "gitdir: ../separate").unwrap();
        let r = review_space(d.path(), &CancellationToken::new(), |_, _, _| {}).unwrap();
        assert!(r.items.is_empty());
    }
    #[test]
    fn recognizes_external_rust_output_and_model_weights() {
        let home = tempfile::tempdir().unwrap();
        let output = home.path().join("custom-target");
        let cache = home.path().join("agent-incremental/crate/session");
        fs::create_dir_all(&output).unwrap();
        fs::create_dir_all(&cache).unwrap();
        fs::write(output.join(".rustc_info.json"), "{}").unwrap();
        fs::write(cache.join("query-cache.bin"), []).unwrap();
        for file in [
            output.join("app.exe"),
            cache.join("dep-graph.bin"),
            home.path().join("weights.gguf"),
        ] {
            fs::File::create(file).unwrap().set_len(20 * MIB).unwrap();
        }
        let scan = review_space(home.path(), &CancellationToken::new(), |_, _, _| {}).unwrap();
        assert!(scan.items.iter().any(|r| r.kind == "model_file"));
        for tag in ["rust_target", "rust_incremental"] {
            assert!(scan
                .items
                .iter()
                .any(|r| r.signals.contains(&tag) && r.build_bytes >= 20 * MIB));
        }
    }
}
