//! Process-wide state shared by IPC commands.

use freemydisk_core::cleanup::rule_engine::RuleScanCandidate;
use freemydisk_core::filesystem::journal::CrashRecoveryJournal;
use freemydisk_core::shared::progress::CancellationToken;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The single crash-recovery journal connection for this process.
/// `Err` holds the reason the journal could not be opened at startup.
pub struct JournalState(pub Result<CrashRecoveryJournal, String>);

/// Journal used by the panic hook, set once the app has resolved its data folder.
pub static PANIC_JOURNAL: OnceLock<CrashRecoveryJournal> = OnceLock::new();

/// Tracks running scans and disposals so each can be cancelled on its own,
/// and so shutdown can wait for them to stop.
#[derive(Default, Clone)]
pub struct OperationRegistry {
    next_id: Arc<AtomicU64>,
    running: Arc<Mutex<HashMap<u64, (String, CancellationToken)>>>,
}

impl OperationRegistry {
    /// Registers an operation of the given kind. It stays registered until the
    /// returned guard is dropped.
    pub fn begin(&self, kind: &str) -> OperationGuard {
        self.register(kind, &mut lock(&self.running))
    }

    fn register(
        &self,
        kind: &str,
        running: &mut HashMap<u64, (String, CancellationToken)>,
    ) -> OperationGuard {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let token = CancellationToken::new();
        running.insert(id, (kind.to_string(), token.clone()));
        OperationGuard {
            registry: self.clone(),
            id,
            token,
        }
    }

    /// Registers a scan of `kind`, cancelling an earlier scan of the same kind
    /// first. Two scans of one kind would only duplicate work and progress
    /// events, and the newer one replaces the older result anyway.
    pub fn begin_exclusive(&self, kind: &str) -> OperationGuard {
        let mut running = lock(&self.running);
        for (current, token) in running.values() {
            if current == kind {
                token.cancel();
            }
        }
        self.register(kind, &mut running)
    }

    /// Kinds of the operations currently registered, sorted and deduplicated.
    pub fn active_kinds(&self) -> Vec<String> {
        let running = lock(&self.running);
        let mut kinds: Vec<String> = running.values().map(|(kind, _)| kind.clone()).collect();
        kinds.sort();
        kinds.dedup();
        kinds
    }

    /// Cancels running operations of `kind`, or all of them when `kind` is `None`.
    /// Returns how many were signalled.
    pub fn cancel(&self, kind: Option<&str>) -> usize {
        let running = lock(&self.running);
        let mut count = 0;
        for (op_kind, token) in running.values() {
            if kind.is_none_or(|k| k == op_kind) {
                token.cancel();
                count += 1;
            }
        }
        count
    }

    pub fn active_count(&self) -> usize {
        lock(&self.running).len()
    }
}

pub struct OperationGuard {
    registry: OperationRegistry,
    id: u64,
    token: CancellationToken,
}

impl OperationGuard {
    pub fn publish(&self, publish: impl FnOnce()) -> Result<(), String> {
        let _running = lock(&self.registry.running);
        if self.token.is_cancelled() {
            return Err("Operation cancelled".into());
        }
        publish();
        Ok(())
    }

    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }
}

impl Drop for OperationGuard {
    fn drop(&mut self) {
        lock(&self.registry.running).remove(&self.id);
    }
}

/// Items found by the last cleanup scan, per rule. Cleanup only disposes of
/// these, so files created after the scan, or never shown to the user, are left alone.
#[derive(Default, Clone)]
pub struct RuleScanCache(Arc<Mutex<HashMap<String, Vec<RuleScanCandidate>>>>);

enum SelectionMode {
    Preview,
    Consume,
}

impl RuleScanCache {
    pub fn replace(&self, entries: HashMap<String, Vec<RuleScanCandidate>>) {
        *lock(&self.0) = entries;
    }

    /// Takes the cached candidates for `rule_ids`. Returns the ids that have no
    /// cached scan as the error.
    pub fn take(&self, rule_ids: &[String]) -> Result<Vec<RuleScanCandidate>, Vec<String>> {
        self.selected(rule_ids, SelectionMode::Consume)
    }

    pub fn preview(&self, rule_ids: &[String]) -> Result<Vec<RuleScanCandidate>, Vec<String>> {
        self.selected(rule_ids, SelectionMode::Preview)
    }

    fn selected(
        &self,
        rule_ids: &[String],
        mode: SelectionMode,
    ) -> Result<Vec<RuleScanCandidate>, Vec<String>> {
        let mut cache = lock(&self.0);
        let missing: Vec<String> = rule_ids
            .iter()
            .filter(|id| !cache.contains_key(id.as_str()))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err(missing);
        }
        Ok(rule_ids
            .iter()
            .filter_map(|id| match mode {
                SelectionMode::Preview => cache.get(id).cloned(),
                SelectionMode::Consume => cache.remove(id),
            })
            .flatten()
            .collect())
    }

    /// Runs `f` over the candidates of `rule_ids` without cloning them. Rules
    /// without a current scan contribute nothing.
    pub fn with_candidates<T>(
        &self,
        rule_ids: &[String],
        f: impl FnOnce(Vec<&RuleScanCandidate>) -> T,
    ) -> T {
        let cache = lock(&self.0);
        let candidates: Vec<&RuleScanCandidate> = rule_ids
            .iter()
            .filter_map(|id| cache.get(id))
            .flatten()
            .collect();
        f(candidates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_one_kind_leaves_others_running() {
        let ops = OperationRegistry::default();
        let scan = ops.begin("duplicates");
        let disposal = ops.begin("disposal");
        assert_eq!(ops.cancel(Some("duplicates")), 1);
        assert!(scan.token().is_cancelled());
        assert!(!disposal.token().is_cancelled());
    }

    #[test]
    fn a_finished_operation_does_not_unregister_a_newer_one() {
        let ops = OperationRegistry::default();
        let first = ops.begin("storage");
        let second = ops.begin("storage");
        drop(first);
        assert_eq!(ops.active_count(), 1);
        assert_eq!(ops.cancel(Some("storage")), 1);
        assert!(second.token().is_cancelled());
    }

    #[test]
    fn exclusive_scan_cancels_only_the_same_kind() {
        let ops = OperationRegistry::default();
        let old_scan = ops.begin_exclusive("storage");
        let disposal = ops.begin("disposal");
        let new_scan = ops.begin_exclusive("storage");
        assert!(old_scan.token().is_cancelled());
        assert!(!new_scan.token().is_cancelled());
        assert!(!disposal.token().is_cancelled());
        assert_eq!(ops.active_kinds(), vec!["disposal", "storage"]);
    }

    #[test]
    fn scan_cache_refuses_rules_without_a_current_scan() {
        let cache = RuleScanCache::default();
        cache.replace(HashMap::from([("chrome".to_string(), Vec::new())]));
        assert_eq!(
            cache.take(&["chrome".to_string(), "edge".to_string()]),
            Err(vec!["edge".to_string()])
        );
        assert!(cache.take(&["chrome".to_string()]).is_ok());
        assert!(
            cache.take(&["chrome".to_string()]).is_err(),
            "results are used once"
        );
    }

    #[test]
    fn late_scan_cannot_publish_after_replacement() {
        let ops = OperationRegistry::default();
        let old = ops.begin_exclusive("projects");
        let mut published = 0;
        let new = ops.begin_exclusive("projects");
        new.publish(|| published = 2).unwrap();
        drop(new);
        assert!(old.publish(|| published = 1).is_err());
        assert_eq!(published, 2);
    }

    #[test]
    fn preview_requires_current_results_without_consuming_them() {
        let cache = RuleScanCache::default();
        let ids = vec!["project".to_string()];
        assert!(cache.preview(&ids).is_err());
        cache.replace(HashMap::from([(ids[0].clone(), vec![])]));
        assert_eq!(cache.preview(&ids), cache.take(&ids));
        assert!(cache.preview(&ids).is_err());
    }

    #[test]
    fn preview_and_execution_share_targets_and_nested_bytes() {
        use freemydisk_core::cleanup::plan::CleanupPlan;
        let cache = RuleScanCache::default();
        let ids = vec!["cache".into()];
        let item = |path: &str, size_bytes| RuleScanCandidate {
            path: path.into(),
            size_bytes,
            is_dir: true,
            rule_id: "cache".into(),
            rule_name: "cache".into(),
            category: "cache".into(),
            risk: "safe".into(),
            verified_rebuildable: true,
            default_action: "trash".into(),
            protect_subpaths: vec![],
        };
        cache.replace(HashMap::from([(
            "cache".into(),
            vec![item("root", 100), item("root/sub", 20), item("root", 100)],
        )]));
        let preview = CleanupPlan::from_candidates(cache.preview(&ids).unwrap());
        let actual = CleanupPlan::from_candidates(cache.take(&ids).unwrap());
        assert_eq!(preview.items, actual.items);
        assert_eq!(preview.total_reclaimable_bytes, 100);
    }
}
