//! Disk Space Changes ("What Grew?") — persistent storage tree snapshots & diff engine.
//!
//! Inspired by MangoDisk Space Changes (GPL-3.0). Captures compact directory-level snapshots
//! from `StorageTreeNode` scans and computes exact growth/shrinkage deltas between any two
//! points in time so developers can immediately spot which agent, build, or cache grew.

use crate::storage::analyzer::StorageTreeNode;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_SNAPSHOTS_PER_ROOT: usize = 20;
const MAX_DIFF_ITEMS_PER_BUCKET: usize = 150;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotDirEntry {
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub size_bytes: u64,
    pub file_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpaceSnapshot {
    pub id: String,
    pub root: String,
    pub captured_at_ms: u64,
    pub total_bytes: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub entries: Vec<SnapshotDirEntry>,
    #[serde(default)]
    pub incomplete_dirs: Option<HashSet<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpaceSnapshotSummary {
    pub id: String,
    pub root: String,
    pub captured_at_ms: u64,
    pub total_bytes: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub entry_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SpaceChangeStatus {
    Grown,
    New,
    Shrunk,
    Removed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpaceChangeItem {
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub delta_bytes: i64,
    pub before_files: u64,
    pub after_files: u64,
    pub status: SpaceChangeStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpaceDiffResult {
    pub before_id: String,
    pub after_id: String,
    pub root: String,
    pub before_at_ms: u64,
    pub after_at_ms: u64,
    pub before_total_bytes: u64,
    pub after_total_bytes: u64,
    pub total_delta_bytes: i64,
    pub grown_count: usize,
    pub new_count: usize,
    pub shrunk_count: usize,
    pub removed_count: usize,
    pub grown: Vec<SpaceChangeItem>,
    pub shrunk: Vec<SpaceChangeItem>,
}

fn default_snapshot_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("DiskSpace").join("space_snapshots")
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn normalize_root_key(root: &str) -> String {
    let trimmed = root.trim().replace('/', "\\");
    if trimmed.len() == 2 && trimmed.ends_with(':') {
        format!("{}\\", trimmed.to_ascii_uppercase())
    } else if trimmed.len() == 3 && trimmed.ends_with(":\\") {
        trimmed.to_ascii_uppercase()
    } else {
        trimmed.trim_end_matches('\\').to_ascii_lowercase()
    }
}

fn is_valid_snapshot_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn root_slug(root: &str) -> String {
    let clean: String = root
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(16)
        .collect();
    if clean.is_empty() {
        "root".to_string()
    } else {
        clean.to_ascii_lowercase()
    }
}

fn flatten_tree_dirs(
    node: &StorageTreeNode,
    depth: usize,
    out: &mut Vec<SnapshotDirEntry>,
    incomplete: &mut HashSet<String>,
) {
    if !node.is_dir {
        return;
    }
    if (node.children.is_empty() && node.dir_count > 0)
        || node
            .children
            .iter()
            .any(|child| !child.is_dir && child.dir_count > 0)
    {
        incomplete.insert(normalize_root_key(&node.path.to_string_lossy()));
    }
    if depth > 0 {
        out.push(SnapshotDirEntry {
            path: node.path.to_string_lossy().into_owned(),
            name: node.name.clone(),
            depth,
            size_bytes: node.size_bytes,
            file_count: node.file_count,
        });
    }
    for child in &node.children {
        if child.is_dir {
            flatten_tree_dirs(child, depth + 1, out, incomplete);
        }
    }
}

fn summary_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.summary.json"))
}

fn snapshot_summary(s: SpaceSnapshot) -> SpaceSnapshotSummary {
    SpaceSnapshotSummary {
        id: s.id,
        root: s.root,
        captured_at_ms: s.captured_at_ms,
        total_bytes: s.total_bytes,
        file_count: s.file_count,
        dir_count: s.dir_count,
        entry_count: s.entries.len(),
    }
}

pub fn save_snapshot_from_tree(tree: &StorageTreeNode) -> Result<SpaceSnapshotSummary, String> {
    save_snapshot_in_dir(&default_snapshot_dir(), tree)
}

pub fn save_snapshot_in_dir(
    dir: &Path,
    tree: &StorageTreeNode,
) -> Result<SpaceSnapshotSummary, String> {
    fs::create_dir_all(dir).map_err(|e| format!("Failed to create snapshot dir: {e}"))?;

    let root_str = tree.path.to_string_lossy().into_owned();
    let captured_at_ms = now_unix_ms();
    let id = format!(
        "snap_{}_{}_{}",
        captured_at_ms,
        root_slug(&root_str),
        &uuid::Uuid::new_v4().simple().to_string()[..6]
    );

    let mut entries = Vec::new();
    let mut incomplete = HashSet::new();
    flatten_tree_dirs(tree, 0, &mut entries, &mut incomplete);

    let snapshot = SpaceSnapshot {
        id,
        root: root_str,
        captured_at_ms,
        total_bytes: tree.size_bytes,
        file_count: tree.file_count,
        dir_count: tree.dir_count,
        entries,
        incomplete_dirs: Some(incomplete),
    };

    let json = serde_json::to_vec(&snapshot)
        .map_err(|e| format!("Failed to serialize space snapshot: {e}"))?;
    let id = &snapshot.id;
    let target = dir.join(format!("{id}.json"));
    let tmp = dir.join(format!("{id}.json.tmp"));
    fs::write(&tmp, &json).map_err(|e| format!("Failed to write temporary snapshot: {e}"))?;
    fs::rename(&tmp, &target).map_err(|e| format!("Failed to commit space snapshot: {e}"))?;

    // Small sidecar summary: listing and pruning snapshots must not parse every
    // full tree again just to show their totals.
    let summary = snapshot_summary(snapshot);
    if let Err(e) = write_summary(dir, &summary) {
        log::warn!("Could not write snapshot summary: {e}");
    }
    prune_old_snapshots_for_root(dir, &summary.root);
    Ok(summary)
}

fn write_summary(dir: &Path, summary: &SpaceSnapshotSummary) -> std::io::Result<()> {
    let tmp = dir.join(format!("{}.summary.json.tmp", summary.id));
    fs::write(&tmp, serde_json::to_vec(summary)?)?;
    fs::rename(tmp, summary_path(dir, &summary.id))
}

fn prune_old_snapshots_for_root(dir: &Path, root: &str) {
    let target_key = normalize_root_key(root);
    let mut matching: Vec<SpaceSnapshotSummary> = list_snapshots_in_dir(dir, None)
        .into_iter()
        .filter(|s| normalize_root_key(&s.root) == target_key)
        .collect();
    if matching.len() <= MAX_SNAPSHOTS_PER_ROOT {
        return;
    }
    matching.sort_by_key(|s| std::cmp::Reverse(s.captured_at_ms));
    for old in matching.into_iter().skip(MAX_SNAPSHOTS_PER_ROOT) {
        let Ok(snapshot) = load_snapshot(dir, &old.id) else {
            continue;
        };
        if normalize_root_key(&snapshot.root) != target_key
            || snapshot.captured_at_ms != old.captured_at_ms
        {
            continue;
        }
        if let Err(e) = delete_snapshot_in_dir(dir, &old.id) {
            log::warn!("Failed to prune {}: {e}", old.id);
        }
    }
}

pub fn list_snapshots(root_filter: Option<&str>) -> Vec<SpaceSnapshotSummary> {
    list_snapshots_in_dir(&default_snapshot_dir(), root_filter)
}

pub fn list_snapshots_in_dir(dir: &Path, root_filter: Option<&str>) -> Vec<SpaceSnapshotSummary> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let filter_key = root_filter
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_root_key);

    let mut out = Vec::new();
    for entry in rd.flatten() {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if !file_name.ends_with(".json") || file_name.ends_with(".summary.json") {
            continue;
        }
        let Some(id) = file_name
            .strip_suffix(".json")
            .filter(|id| is_valid_snapshot_id(id))
        else {
            continue;
        };
        // The sidecar summary written next to each snapshot avoids parsing the
        // whole tree; older snapshots without one still work through the fallback.
        let summary = fs::read(summary_path(dir, id))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<SpaceSnapshotSummary>(&bytes).ok())
            .filter(|s| s.id == id)
            .or_else(|| {
                let snap = load_snapshot(dir, id).ok()?;
                let summary = snapshot_summary(snap);
                if let Err(e) = write_summary(dir, &summary) {
                    log::debug!("Summary rebuild failed: {e}");
                }
                Some(summary)
            });
        let Some(summary) = summary else {
            continue;
        };
        if let Some(ref fk) = filter_key {
            if normalize_root_key(&summary.root) != *fk {
                continue;
            }
        }
        out.push(summary);
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.captured_at_ms));
    out
}

pub fn delete_snapshot(id: &str) -> Result<bool, String> {
    delete_snapshot_in_dir(&default_snapshot_dir(), id)
}

pub fn delete_snapshot_in_dir(dir: &Path, id: &str) -> Result<bool, String> {
    if !is_valid_snapshot_id(id) {
        return Err("Invalid snapshot identifier".to_string());
    }
    let path = dir.join(format!("{id}.json"));
    if !path.exists() {
        return Ok(false);
    }
    fs::remove_file(&path).map_err(|e| format!("Failed to delete snapshot: {e}"))?;
    if let Err(e) = fs::remove_file(summary_path(dir, id)) {
        if e.kind() != std::io::ErrorKind::NotFound {
            log::warn!("Could not remove summary {id}: {e}");
        }
    }
    Ok(true)
}

pub fn compare_snapshots(before_id: &str, after_id: &str) -> Result<SpaceDiffResult, String> {
    compare_snapshots_in_dir(&default_snapshot_dir(), before_id, after_id)
}

pub fn compare_snapshots_in_dir(
    dir: &Path,
    before_id: &str,
    after_id: &str,
) -> Result<SpaceDiffResult, String> {
    let before = load_snapshot(dir, before_id)?;
    let after = load_snapshot(dir, after_id)?;
    Ok(diff_snapshots(&before, &after))
}

fn load_snapshot(dir: &Path, id: &str) -> Result<SpaceSnapshot, String> {
    if !is_valid_snapshot_id(id) {
        return Err(format!("Invalid snapshot id: {id}"));
    }
    let path = dir.join(format!("{id}.json"));
    let bytes = fs::read(&path).map_err(|e| format!("Snapshot '{id}' could not be read: {e}"))?;
    let snap: SpaceSnapshot = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Snapshot '{id}' is corrupted or invalid JSON: {e}"))?;
    if snap.id != id {
        return Err("Snapshot filename and ID disagree".into());
    }
    Ok(snap)
}

fn covers_path(snapshot: &SpaceSnapshot, entry: &SnapshotDirEntry) -> bool {
    let Some(incomplete) = &snapshot.incomplete_dirs else {
        return snapshot.dir_count == snapshot.entries.len() as u64;
    };
    let normalized = entry.path.replace('/', "\\");
    normalized
        .match_indices('\\')
        .all(|(idx, _)| !incomplete.contains(&normalize_root_key(&normalized[..idx])))
}

pub fn diff_snapshots(before: &SpaceSnapshot, after: &SpaceSnapshot) -> SpaceDiffResult {
    let mut before_map: HashMap<String, &SnapshotDirEntry> =
        HashMap::with_capacity(before.entries.len());
    for entry in &before.entries {
        before_map.insert(entry.path.to_ascii_lowercase(), entry);
    }

    let mut after_map: HashMap<String, &SnapshotDirEntry> =
        HashMap::with_capacity(after.entries.len());
    for entry in &after.entries {
        after_map.insert(entry.path.to_ascii_lowercase(), entry);
    }

    let all_keys = before_map.keys().chain(
        after_map
            .keys()
            .filter(|key| !before_map.contains_key(*key)),
    );

    let mut grown = Vec::new();
    let mut shrunk = Vec::new();
    let mut grown_count = 0usize;
    let mut new_count = 0usize;
    let mut shrunk_count = 0usize;
    let mut removed_count = 0usize;

    for key in all_keys {
        let old = before_map.get(key).copied();
        let new = after_map.get(key).copied();
        let before_bytes = old.map_or(0, |e| e.size_bytes);
        let after_bytes = new.map_or(0, |e| e.size_bytes);
        if before_bytes == after_bytes {
            continue;
        }
        let (entry, status) = match (old, new) {
            (Some(_), Some(a)) if after_bytes > before_bytes => {
                grown_count += 1;
                (a, SpaceChangeStatus::Grown)
            }
            (Some(_), Some(a)) => {
                shrunk_count += 1;
                (a, SpaceChangeStatus::Shrunk)
            }
            (None, Some(a)) if covers_path(before, a) => {
                new_count += 1;
                (a, SpaceChangeStatus::New)
            }
            (Some(b), None) if covers_path(after, b) => {
                removed_count += 1;
                (b, SpaceChangeStatus::Removed)
            }
            _ => continue,
        };
        let delta_bytes = (i128::from(after_bytes) - i128::from(before_bytes))
            .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
        let bucket = if delta_bytes > 0 {
            &mut grown
        } else {
            &mut shrunk
        };
        bucket.push(SpaceChangeItem {
            path: entry.path.clone(),
            name: entry.name.clone(),
            depth: entry.depth,
            before_bytes,
            after_bytes,
            delta_bytes,
            before_files: old.map_or(0, |e| e.file_count),
            after_files: new.map_or(0, |e| e.file_count),
            status,
        });
    }

    grown.sort_by_key(|item| std::cmp::Reverse(item.delta_bytes));
    grown.truncate(MAX_DIFF_ITEMS_PER_BUCKET);

    shrunk.sort_by_key(|item| item.delta_bytes);
    shrunk.truncate(MAX_DIFF_ITEMS_PER_BUCKET);

    let total_delta_bytes = (after.total_bytes as i128 - before.total_bytes as i128)
        .clamp(i64::MIN as i128, i64::MAX as i128) as i64;

    SpaceDiffResult {
        before_id: before.id.clone(),
        after_id: after.id.clone(),
        root: after.root.clone(),
        before_at_ms: before.captured_at_ms,
        after_at_ms: after.captured_at_ms,
        before_total_bytes: before.total_bytes,
        after_total_bytes: after.total_bytes,
        total_delta_bytes,
        grown_count,
        new_count,
        shrunk_count,
        removed_count,
        grown,
        shrunk,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_node(
        path: &str,
        name: &str,
        size: u64,
        files: u64,
        children: Vec<StorageTreeNode>,
    ) -> StorageTreeNode {
        StorageTreeNode {
            path: PathBuf::from(path),
            name: name.to_string(),
            size_bytes: size,
            file_count: files,
            dir_count: children.len() as u64,
            is_dir: true,
            is_system_protected: false,
            children,
        }
    }

    #[test]
    fn save_list_diff_and_delete_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let tree_before = sample_node(
            r"D:\",
            r"D:\",
            1500,
            15,
            vec![
                sample_node(r"D:\uch-wt", "uch-wt", 1000, 10, vec![]),
                sample_node(r"D:\old-cache", "old-cache", 500, 5, vec![]),
            ],
        );
        let s1 = save_snapshot_in_dir(tmp.path(), &tree_before).unwrap();

        let tree_after = sample_node(
            r"D:\",
            r"D:\",
            4200,
            40,
            vec![
                sample_node(r"D:\uch-wt", "uch-wt", 3000, 30, vec![]),
                sample_node(r"D:\new-build", "new-build", 1200, 10, vec![]),
            ],
        );
        let s2 = save_snapshot_in_dir(tmp.path(), &tree_after).unwrap();

        let listed = list_snapshots_in_dir(tmp.path(), Some("D:"));
        assert_eq!(listed.len(), 2);

        let diff = compare_snapshots_in_dir(tmp.path(), &s1.id, &s2.id).unwrap();
        assert_eq!(diff.total_delta_bytes, 2700);
        assert_eq!(diff.grown_count, 1);
        assert_eq!(diff.new_count, 1);
        assert_eq!(diff.removed_count, 1);
        assert_eq!(diff.grown[0].name, "uch-wt");
        assert_eq!(diff.grown[0].delta_bytes, 2000);
        assert_eq!(diff.grown[1].status, SpaceChangeStatus::New);
        assert_eq!(diff.shrunk[0].name, "old-cache");
        assert_eq!(diff.shrunk[0].status, SpaceChangeStatus::Removed);

        assert!(delete_snapshot_in_dir(tmp.path(), "../evil").is_err());
        assert!(delete_snapshot_in_dir(tmp.path(), &s1.id).unwrap());
        assert_eq!(list_snapshots_in_dir(tmp.path(), Some("D:")).len(), 1);
    }

    #[test]
    fn unseen_children_and_grouped_directories_are_not_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let child = sample_node(r"D:\a\b", "b", 10, 1, vec![]);
        let parent = sample_node(r"D:\a", "a", 10, 1, vec![child]);
        let full = sample_node(r"D:\", "D", 10, 1, vec![parent]);
        let a = save_snapshot_in_dir(tmp.path(), &full).unwrap();
        let mut shallow = full.clone();
        shallow.children[0].children.clear();
        let mut grouped = full.clone();
        grouped.children[0].is_dir = false;
        for tree in [shallow, grouped] {
            let b = save_snapshot_in_dir(tmp.path(), &tree).unwrap();
            for (left, right) in [(&a, &b), (&b, &a)] {
                let diff = compare_snapshots_in_dir(tmp.path(), &left.id, &right.id).unwrap();
                assert_eq!((diff.new_count, diff.removed_count), (0, 0));
            }
        }
    }

    #[test]
    fn mismatched_summary_is_rebuilt_from_verified_filename() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = sample_node(r"D:\", "D", 10, 1, vec![]);
        let a = save_snapshot_in_dir(tmp.path(), &tree).unwrap();
        let b = save_snapshot_in_dir(tmp.path(), &tree).unwrap();
        fs::write(
            summary_path(tmp.path(), &a.id),
            serde_json::to_vec(&b).unwrap(),
        )
        .unwrap();
        let listed = list_snapshots_in_dir(tmp.path(), None);
        assert_eq!(listed.iter().filter(|s| s.id == a.id).count(), 1);
        let fixed: SpaceSnapshotSummary =
            serde_json::from_slice(&fs::read(summary_path(tmp.path(), &a.id)).unwrap()).unwrap();
        assert_eq!(fixed.id, a.id);
    }
}
