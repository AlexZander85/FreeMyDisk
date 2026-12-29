//! Git repository & linked worktree safety inspection, CACHEDIR.TAG verification,
//! and 7-tier safety classification (adapted from devCleanup MIT + poo + voom).

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::Match;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Exact 43-byte standard prefix defined by https://bford.info/cachedir/
pub const CACHEDIR_TAG_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// 7-tier safety classification inspired by `poo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SafetyTier {
    /// Zero-cost rebuildable caches (CACHEDIR.TAG, pure temp caches).
    Junk,
    /// Unused for >= 7 days, git-ignored, zero tracked files.
    Cold,
    /// Unused for >= 24 hours, git-ignored, zero tracked files.
    #[default]
    Idle,
    /// Active within the last 24 hours.
    Warm,
    /// Active lock file (.git/index.lock, .cargo-lock) or modified < 1 hour ago.
    Hot,
    /// Inside a Git repo but not ignored by .gitignore, or ambiguous artifact.
    Review,
    /// Contains git-tracked files or protected path — NEVER auto-selected or deleted.
    Protected,
}

impl SafetyTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            SafetyTier::Junk => "junk",
            SafetyTier::Cold => "cold",
            SafetyTier::Idle => "idle",
            SafetyTier::Warm => "warm",
            SafetyTier::Hot => "hot",
            SafetyTier::Review => "review",
            SafetyTier::Protected => "protected",
        }
    }

    pub fn is_auto_selectable(&self) -> bool {
        matches!(self, SafetyTier::Junk | SafetyTier::Cold)
    }

    pub fn is_blocked(&self) -> bool {
        matches!(self, SafetyTier::Protected)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GitArtifactStatus {
    /// Directory is outside any Git repository.
    #[default]
    NoRepo,
    /// Verified ignored by `.gitignore` / `info/exclude` AND contains 0 tracked files.
    Ignored,
    /// Inside a Git repo, 0 tracked files, but NOT matched by `.gitignore`.
    NotIgnored,
    /// Contains one or more files tracked in `.git/index` — strictly protected.
    Tracked,
}

/// Immutable Git state shared down a directory subtree.
#[derive(Default, Clone)]
pub struct GitRepoState {
    pub in_repo: bool,
    pub is_worktree: bool,
    pub branch: Option<String>,
    pub repo_root: Option<PathBuf>,
    pub git_dir: Option<PathBuf>,
    index_unreadable: bool,
    tracked_files: Arc<Vec<String>>,
    matchers: Vec<Arc<Gitignore>>,
}

impl GitRepoState {
    pub fn root() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Derive state when entering `dir` with its direct `.git` / `.gitignore` markers.
    pub fn enter(
        self: &Arc<Self>,
        dir: &Path,
        has_dot_git: bool,
        has_gitignore: bool,
    ) -> Arc<Self> {
        if !has_dot_git && !has_gitignore {
            return Arc::clone(self);
        }

        let mut next = if has_dot_git {
            let dot_git = dir.join(".git");
            let git_dir = if dot_git.is_file() {
                git_pointer(&dot_git).unwrap_or(dot_git)
            } else {
                dot_git
            };
            let common_dir = resolve_common_dir(&git_dir);
            let is_worktree = is_linked_checkout(&git_dir, dir);
            let invalid_link =
                !is_worktree && (common_dir.is_some() || is_worktree_admin(&git_dir));
            let branch = read_head_branch(&git_dir);

            let tracked = match fs::read(git_dir.join("index")) {
                Ok(bytes) => checked_index(&bytes),
                Err(_) => None,
            };

            let mut matchers = Vec::new();
            let mut exclude_files = vec![git_dir.join("info").join("exclude")];
            if let Some(ref common) = common_dir {
                let common_exclude = common.join("info").join("exclude");
                if common_exclude != exclude_files[0] {
                    exclude_files.push(common_exclude);
                }
            }
            if let Some(m) = build_gitignore(dir, &exclude_files) {
                matchers.push(m);
            }

            GitRepoState {
                in_repo: true,
                is_worktree,
                branch,
                repo_root: Some(dir.to_path_buf()),
                git_dir: Some(git_dir),
                index_unreadable: invalid_link || tracked.is_none(),
                tracked_files: Arc::new(tracked.unwrap_or_default()),
                matchers,
            }
        } else {
            GitRepoState {
                in_repo: self.in_repo,
                is_worktree: self.is_worktree,
                branch: self.branch.clone(),
                repo_root: self.repo_root.clone(),
                git_dir: self.git_dir.clone(),
                index_unreadable: self.index_unreadable,
                tracked_files: Arc::clone(&self.tracked_files),
                matchers: self.matchers.clone(),
            }
        };

        if has_gitignore && next.in_repo {
            if let Some(m) = build_gitignore(dir, &[dir.join(".gitignore")]) {
                next.matchers.push(m);
            }
        }

        Arc::new(next)
    }

    /// Returns true if `.git/index` tracks `dir_path` or any file beneath it.
    pub fn has_tracked_files(&self, dir_path: &Path) -> bool {
        if self.tracked_files.is_empty() {
            return false;
        }
        let Some(ref root) = self.repo_root else {
            return false;
        };
        let Ok(rel) = dir_path.strip_prefix(root) else {
            return false;
        };
        let rel_str = rel
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        let rel_str = rel_str.trim_matches('/');
        if rel_str.is_empty() {
            return !self.tracked_files.is_empty();
        }
        let prefix = format!("{rel_str}/");
        for idx in [
            self.tracked_files
                .partition_point(|p| p.as_str() < prefix.as_str()),
            self.tracked_files.partition_point(|p| p.as_str() < rel_str),
        ] {
            if let Some(item) = self.tracked_files.get(idx) {
                if item == rel_str || item.starts_with(&prefix) {
                    return true;
                }
            }
        }
        false
    }

    /// Evaluates Git safety status for an artifact directory.
    pub fn artifact_status(&self, dir_path: &Path) -> GitArtifactStatus {
        if !self.in_repo {
            return GitArtifactStatus::NoRepo;
        }
        if self.index_unreadable || self.has_tracked_files(dir_path) {
            return GitArtifactStatus::Tracked;
        }
        for m in self.matchers.iter().rev() {
            match m.matched_path_or_any_parents(dir_path, true) {
                Match::Ignore(_) => return GitArtifactStatus::Ignored,
                Match::Whitelist(_) => return GitArtifactStatus::NotIgnored,
                Match::None => {}
            }
        }
        GitArtifactStatus::NotIgnored
    }

    /// Checks whether the repo/worktree currently has an active `.git/index.lock`.
    pub fn has_git_lock(&self) -> bool {
        self.git_dir.as_ref().is_some_and(|g| has_operation_lock(g))
    }
}

/// Inspects an arbitrary artifact path directly (used as a pre-deletion safety re-check).
pub fn inspect_path_git_status(artifact_path: &Path) -> GitArtifactStatus {
    inspect_repository(artifact_path).artifact_status(artifact_path)
}

pub(crate) fn inspect_repository(artifact_path: &Path) -> Arc<GitRepoState> {
    let mut ancestors = Vec::new();
    let mut cur = artifact_path.parent();
    while let Some(p) = cur {
        ancestors.push(p.to_path_buf());
        if p.join(".git").exists() {
            break;
        }
        cur = p.parent();
    }
    ancestors.reverse();
    let mut state = GitRepoState::root();
    for dir in ancestors {
        let has_git = dir.join(".git").exists();
        let has_ignore = dir.join(".gitignore").is_file();
        state = state.enter(&dir, has_git, has_ignore);
    }
    state
}

/// Checks if `dir` contains a valid signature-verified `CACHEDIR.TAG` file.
pub fn has_valid_cachedir_tag(dir: &Path) -> bool {
    let tag_path = dir.join("CACHEDIR.TAG");
    let Ok(meta) = fs::symlink_metadata(&tag_path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < CACHEDIR_TAG_SIGNATURE.len() as u64 {
        return false;
    }
    let Ok(mut f) = fs::File::open(&tag_path) else {
        return false;
    };
    let mut buf = [0u8; 43];
    f.read_exact(&mut buf).is_ok() && buf.as_slice() == CACHEDIR_TAG_SIGNATURE
}

/// Checks if an artifact folder or its repository has an active build/git lock.
pub fn has_active_workspace_lock(artifact_path: &Path, git_state: &GitRepoState) -> bool {
    if git_state.has_git_lock() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let active = |dir: &Path| {
            let path = dir.join(".cargo-lock");
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound)
        };
        if !artifact_path.is_dir() {
            return false;
        }
        if active(artifact_path) {
            return true;
        }
        if artifact_path.join("CACHEDIR.TAG").is_file() || artifact_path.ends_with("target") {
            if let Ok(children) = fs::read_dir(artifact_path) {
                return children
                    .flatten()
                    .filter(|entry| entry.file_type().is_ok_and(|ft| ft.is_dir()))
                    .any(|entry| active(&entry.path()));
            }
        }
    }
    false
}

/// Classifies an artifact into one of the 7 safety tiers.
pub fn classify_safety_tier(
    git_status: GitArtifactStatus,
    has_cachedir_tag: bool,
    has_active_lock: bool,
    seconds_since_modified: u64,
    verified_rebuildable: bool,
    risk: &str,
) -> SafetyTier {
    if git_status == GitArtifactStatus::Tracked {
        return SafetyTier::Protected;
    }
    if has_active_lock || seconds_since_modified < 3600 {
        return SafetyTier::Hot;
    }
    if git_status == GitArtifactStatus::NotIgnored && !has_cachedir_tag {
        return SafetyTier::Review;
    }
    if !verified_rebuildable || risk.eq_ignore_ascii_case("caution") {
        return SafetyTier::Review;
    }
    if has_cachedir_tag && seconds_since_modified >= 3600 {
        return SafetyTier::Junk;
    }
    if seconds_since_modified < 86_400 {
        return SafetyTier::Warm;
    }
    if seconds_since_modified < 7 * 86_400 {
        return SafetyTier::Idle;
    }
    SafetyTier::Cold
}

/// Backs up small `.env*` state files from a worktree root before cleaning its artifacts.
/// Returns the backup directory if any files were saved.
pub fn backup_worktree_env_files(worktree_root: &Path, backup_base: &Path) -> Option<PathBuf> {
    match try_backup_env(worktree_root, backup_base) {
        Ok(saved) => saved,
        Err(e) => {
            log::warn!("Worktree backup failed: {e}");
            None
        }
    }
}

pub(super) fn try_backup_env(root: &Path, base: &Path) -> std::io::Result<Option<PathBuf>> {
    const MAX_ENV_BYTES: u64 = 1024 * 1024;
    let dest = base.join(uuid::Uuid::new_v4().to_string());
    let mut created = false;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let lower = name.to_string_lossy().to_ascii_lowercase();
        if lower != ".env" && !lower.starts_with(".env.") {
            continue;
        }
        let meta = fs::symlink_metadata(entry.path())?;
        if !meta.is_file() || meta.len() > MAX_ENV_BYTES {
            continue;
        }
        if !created {
            fs::create_dir_all(base)?;
            fs::create_dir(&dest)?;
            created = true;
        }
        fs::copy(entry.path(), dest.join(name))?;
    }
    Ok(created.then_some(dest))
}

pub(crate) fn has_operation_lock(dir: &Path) -> bool {
    [
        "locked",
        "index.lock",
        "HEAD.lock",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "BISECT_START",
    ]
    .iter()
    .any(|name| dir.join(name).try_exists().unwrap_or(true))
}

pub(super) fn protected_entry(name: &std::ffi::OsStr) -> bool {
    name.eq_ignore_ascii_case(".git")
        || name.eq_ignore_ascii_case(".env")
        || name
            .to_str()
            .and_then(|s| s.get(..5))
            .is_some_and(|s| s.eq_ignore_ascii_case(".env."))
}

fn local_path(base: &Path, raw: &str) -> Option<PathBuf> {
    let text = raw.trim();
    if text.is_empty()
        || text.contains(['\0', '\n', '\r'])
        || (cfg!(windows) && text.starts_with(['\\', '/']))
    {
        return None;
    }
    let path = Path::new(text);
    if !path.is_absolute() && text.contains(':') {
        return None;
    }
    Some(base.join(path))
}

fn marker_text(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 8192 || freemydisk_platform::is_link_or_reparse_point(path) {
        return None;
    }
    fs::read_to_string(path).ok()
}

pub(crate) fn git_pointer(marker: &Path) -> Option<PathBuf> {
    let raw = marker_text(marker)?;
    local_path(marker.parent()?, raw.trim().strip_prefix("gitdir:")?)
}

pub(crate) fn is_worktree_admin(dir: &Path) -> bool {
    dir.parent()
        .and_then(Path::file_name)
        .is_some_and(|s| s.eq_ignore_ascii_case("worktrees"))
}

pub(crate) fn is_linked_checkout(dir: &Path, root: &Path) -> bool {
    let check = || {
        if !is_worktree_admin(dir) || freemydisk_platform::is_link_or_reparse_point(dir) {
            return None;
        }
        let common = resolve_common_dir(dir)?;
        let expected = dir.parent()?.parent()?;
        let back = local_path(dir, &marker_text(&dir.join("gitdir"))?)?;
        Some(
            dunce::canonicalize(common).ok()? == dunce::canonicalize(expected).ok()?
                && dunce::canonicalize(back).ok()?
                    == dunce::canonicalize(root.join(".git")).ok()?,
        )
    };
    check() == Some(true)
}

fn resolve_common_dir(git_dir: &Path) -> Option<PathBuf> {
    local_path(git_dir, &marker_text(&git_dir.join("commondir"))?)
}

pub(crate) fn read_head_branch(git_dir: &Path) -> Option<String> {
    let raw = marker_text(&git_dir.join("HEAD"))?;
    let line = raw.lines().next()?.trim();
    if let Some(ref_path) = line.strip_prefix("ref:") {
        let r = ref_path.trim();
        Some(r.strip_prefix("refs/heads/").unwrap_or(r).to_string())
    } else if matches!(line.len(), 40 | 64) && line.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(format!("detached@{}", &line[..7]))
    } else {
        None
    }
}

fn build_gitignore(root: &Path, files: &[PathBuf]) -> Option<Arc<Gitignore>> {
    let mut b = GitignoreBuilder::new(root);
    b.case_insensitive(true).ok()?;
    let mut any = false;
    for f in files {
        if f.is_file() {
            let _ = b.add(f);
            any = true;
        }
    }
    if !any {
        return None;
    }
    b.build().ok().map(Arc::new)
}

/// Parses `.git/index` binary format (v2, v3, v4) and returns sorted lowercased repo-relative paths.
pub fn parse_git_index(data: &[u8]) -> Vec<String> {
    checked_index(data).unwrap_or_default()
}

fn checked_index(data: &[u8]) -> Option<Vec<String>> {
    let mut paths = Vec::new();
    visit_index(data, |name, _, _| paths.push(name.to_ascii_lowercase()))?;
    paths.sort();
    paths.dedup();
    Some(paths)
}

pub(crate) fn visit_index(data: &[u8], mut visit: impl FnMut(&str, u32, u32)) -> Option<()> {
    if data.get(..4)? != b"DIRC" {
        return None;
    }
    let version = u32::from_be_bytes(data.get(4..8)?.try_into().ok()?);
    let count = u32::from_be_bytes(data.get(8..12)?.try_into().ok()?);
    if !(2..=4).contains(&version) {
        return None;
    }
    let mut previous = Vec::new();
    let mut offset = 12usize;
    for _ in 0..count {
        let start = offset;
        let flags = u16::from_be_bytes(data.get(start + 60..start + 62)?.try_into().ok()?);
        offset += if version >= 3 && flags & 0x4000 != 0 {
            64
        } else {
            62
        };
        if version == 4 {
            // Git v4 removes bytes from the preceding name, possibly inside a UTF-8 character.
            let mut remove = 0usize;
            loop {
                let byte = *data.get(offset)?;
                offset += 1;
                remove = remove
                    .checked_mul(128)?
                    .checked_add(usize::from(byte & 127))?;
                if byte & 128 == 0 {
                    break;
                }
                remove = remove.checked_add(1)?;
            }
            previous.truncate(previous.len().checked_sub(remove)?);
        } else {
            previous.clear();
        }
        let tail = data.get(offset..)?;
        let len = tail.iter().position(|b| *b == 0)?;
        previous.extend_from_slice(&tail[..len]);
        if previous.is_empty() {
            return None;
        }
        let mtime = u32::from_be_bytes(data.get(start + 8..start + 12)?.try_into().ok()?);
        let size = u32::from_be_bytes(data.get(start + 36..start + 40)?.try_into().ok()?);
        visit(std::str::from_utf8(&previous).ok()?, mtime, size);
        offset += len + 1;
        if version != 4 {
            offset = start + (offset - start).div_ceil(8) * 8;
        }
    }
    let mut rest = data.get(offset..)?;
    while rest.len() > 20 {
        if !rest.first()?.is_ascii_uppercase() {
            return None;
        }
        let size = u32::from_be_bytes(rest.get(4..8)?.try_into().ok()?) as usize;
        rest = rest.get(8usize.checked_add(size)?..)?;
    }
    if rest.len() != 20 {
        return None;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn make_index_v2(entries: &[&str]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"DIRC");
        buf.extend_from_slice(&2u32.to_be_bytes());
        buf.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        for name in entries {
            let start = buf.len();
            buf.extend_from_slice(&[0u8; 62]);
            buf.extend_from_slice(name.as_bytes());
            buf.push(0);
            let raw = buf.len() - start;
            let pad = raw.div_ceil(8) * 8 - raw;
            buf.extend(std::iter::repeat_n(0u8, pad));
        }
        buf.extend_from_slice(&[0; 20]);
        buf
    }

    #[test]
    fn parses_git_index_and_protects_tracked_dirs() {
        let dir = tempdir().unwrap();
        let git_dir = dir.path().join(".git");
        fs::create_dir_all(&git_dir).unwrap();
        fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            git_dir.join("index"),
            make_index_v2(&["dist/app.js", "src/main.rs"]),
        )
        .unwrap();
        fs::write(
            dir.path().join(".gitignore"),
            "target/\nnode_modules/\ndist/\n",
        )
        .unwrap();

        let state = GitRepoState::root().enter(dir.path(), true, true);
        assert_eq!(state.branch.as_deref(), Some("main"));
        assert!(!state.is_worktree);
        assert_eq!(
            state.artifact_status(&dir.path().join("dist")),
            GitArtifactStatus::Tracked
        );
        assert_eq!(
            state.artifact_status(&dir.path().join("target")),
            GitArtifactStatus::Ignored
        );
        assert_eq!(
            state.artifact_status(&dir.path().join("manual_build")),
            GitArtifactStatus::NotIgnored
        );
    }

    #[test]
    fn resolves_linked_worktree_gitdir_and_commondir() {
        let dir = tempdir().unwrap();
        let common = dir.path().join("main-repo").join(".git");
        let wt_git = common.join("worktrees").join("wt-1");
        let wt_root = dir.path().join("wt-1");
        fs::create_dir_all(common.join("info")).unwrap();
        fs::create_dir_all(&wt_git).unwrap();
        fs::create_dir_all(&wt_root).unwrap();

        fs::write(common.join("info").join("exclude"), "target/\n").unwrap();
        fs::write(wt_git.join("index"), make_index_v2(&[])).unwrap();
        fs::write(wt_git.join("commondir"), "../..\n").unwrap();
        fs::write(wt_git.join("HEAD"), "ref: refs/heads/agent/task-42\n").unwrap();
        fs::write(
            wt_root.join(".git"),
            format!("gitdir: {}\n", wt_git.display()),
        )
        .unwrap();

        let broken = GitRepoState::root().enter(&wt_root, true, false);
        assert!(!broken.is_worktree);
        assert_eq!(
            broken.artifact_status(&wt_root.join("target")),
            GitArtifactStatus::Tracked
        );
        fs::write(
            wt_git.join("gitdir"),
            wt_root.join(".git").to_string_lossy().as_bytes(),
        )
        .unwrap();
        let state = GitRepoState::root().enter(&wt_root, true, false);
        assert!(!state.has_git_lock());
        fs::write(wt_git.join("locked"), "active").unwrap();
        assert!(state.has_git_lock());
        assert!(state.is_worktree);
        assert_eq!(state.branch.as_deref(), Some("agent/task-42"));
        assert_eq!(
            state.artifact_status(&wt_root.join("target")),
            GitArtifactStatus::Ignored
        );
    }

    #[test]
    fn validates_cachedir_tag_signature_strictly() {
        let dir = tempdir().unwrap();
        assert!(!has_valid_cachedir_tag(dir.path()));

        fs::write(dir.path().join("CACHEDIR.TAG"), "fake tag").unwrap();
        assert!(!has_valid_cachedir_tag(dir.path()));

        fs::write(
            dir.path().join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n# Created by cargo\n",
        )
        .unwrap();
        assert!(has_valid_cachedir_tag(dir.path()));
    }

    #[test]
    fn classifies_seven_safety_tiers_correctly() {
        assert_eq!(
            classify_safety_tier(
                GitArtifactStatus::Tracked,
                true,
                false,
                999_999,
                true,
                "safe"
            ),
            SafetyTier::Protected
        );
        assert_eq!(
            classify_safety_tier(
                GitArtifactStatus::Ignored,
                false,
                true,
                999_999,
                true,
                "safe"
            ),
            SafetyTier::Hot
        );
        assert_eq!(
            classify_safety_tier(
                GitArtifactStatus::NotIgnored,
                false,
                false,
                999_999,
                true,
                "safe"
            ),
            SafetyTier::Review
        );
        assert_eq!(
            classify_safety_tier(GitArtifactStatus::Ignored, true, false, 7200, true, "safe"),
            SafetyTier::Junk
        );
        assert_eq!(
            classify_safety_tier(
                GitArtifactStatus::Ignored,
                false,
                false,
                10 * 86_400,
                true,
                "safe"
            ),
            SafetyTier::Cold
        );
        assert_eq!(
            classify_safety_tier(
                GitArtifactStatus::Ignored,
                false,
                false,
                2 * 86_400,
                true,
                "safe"
            ),
            SafetyTier::Idle
        );
        assert_eq!(
            classify_safety_tier(
                GitArtifactStatus::Ignored,
                false,
                false,
                4 * 3600,
                true,
                "safe"
            ),
            SafetyTier::Warm
        );
    }

    #[test]
    fn backs_up_worktree_env_files() {
        let dir = tempdir().unwrap();
        let wt = dir.path().join("wt-alpha");
        let backups = dir.path().join("backups");
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join(".env"), "API_KEY=local\n").unwrap();
        fs::write(wt.join(".env.local"), "DEBUG=1\n").unwrap();

        let saved = backup_worktree_env_files(&wt, &backups).expect("backup created");
        assert!(saved.join(".env").is_file());
        assert!(saved.join(".env.local").is_file());
    }

    #[test]
    fn git_index_versions_track_ignored_files_and_reject_damage() {
        let tmp = tempdir().unwrap();
        let root = tmp.path();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(root)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{:?}", out.stderr);
            out.stdout
        };
        git(&["init", "-q"]);
        fs::create_dir(root.join("dist")).unwrap();
        fs::write(root.join(".gitignore"), "dist/\n").unwrap();
        for name in ["a", "dist/app.js", "я", "ю"] {
            fs::write(root.join(name), "x").unwrap();
        }
        git(&["add", "-f", "a", "dist/app.js", "я", "ю"]);
        for version in ["2", "3", "4"] {
            if version == "3" {
                git(&["update-index", "--skip-worktree", "a"]);
            }
            git(&["update-index", "--index-version", version]);
            let raw = git(&["ls-files", "-z"]);
            let expected: Vec<_> = std::str::from_utf8(&raw)
                .unwrap()
                .split_terminator('\0')
                .collect();
            assert_eq!(
                parse_git_index(&fs::read(root.join(".git/index")).unwrap()),
                expected
            );
            assert_eq!(
                inspect_path_git_status(&root.join("dist")),
                GitArtifactStatus::Tracked
            );
        }
        fs::write(root.join(".git/index.lock"), b"").unwrap();
        let nested = root.join("nested/target");
        assert!(has_active_workspace_lock(
            &nested,
            &inspect_repository(&nested)
        ));
        fs::write(root.join(".git/index"), b"DIRC").unwrap();
        assert_eq!(
            inspect_path_git_status(&root.join("dist")),
            GitArtifactStatus::Tracked
        );
    }

    #[test]
    fn backup_is_unique_and_reports_failure() {
        let tmp = tempdir().unwrap();
        let root = tmp.path();
        fs::write(root.join(".env"), "sample").unwrap();
        let a = try_backup_env(root, root).unwrap().unwrap();
        let b = try_backup_env(root, root).unwrap().unwrap();
        assert_ne!(a, b);
        assert!(try_backup_env(root, &root.join(".env")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn profile_lock_is_detected_only_while_held() {
        let tmp = tempdir().unwrap();
        let target = tmp.path().join("target");
        fs::create_dir_all(target.join("debug")).unwrap();
        let lock = fs::File::create(target.join("debug/.cargo-lock")).unwrap();
        assert!(has_active_workspace_lock(&target, &GitRepoState::root()));
        drop(lock);
        assert!(!has_active_workspace_lock(&target, &GitRepoState::root()));
    }
}
