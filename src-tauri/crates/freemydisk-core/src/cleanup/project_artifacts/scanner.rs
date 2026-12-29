use super::crawler::{ProjectCrawlProgress, ProjectCrawler};
use super::models::ProjectArtifactScanResult;
use crate::shared::errors::CoreError;
use crate::shared::progress::CancellationToken;
use std::path::PathBuf;
use std::time::Instant;

pub struct ProjectArtifactScanner;

fn checked_size(path: &std::path::Path, cancel: &CancellationToken) -> Result<u64, CoreError> {
    let mut bytes = 0u64;
    for entry in walkdir::WalkDir::new(path)
        .follow_links(false)
        .follow_root_links(false)
    {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let entry = entry.map_err(|e| CoreError::Validation(e.to_string()))?;
        if super::git_safety::protected_entry(entry.file_name()) {
            return Err(CoreError::ProtectedPath(entry.into_path()));
        }
        if entry.file_type().is_file() {
            bytes = bytes.saturating_add(
                entry
                    .metadata()
                    .map_err(|e| CoreError::Validation(e.to_string()))?
                    .len(),
            );
        }
    }
    Ok(bytes)
}

impl ProjectArtifactScanner {
    pub fn scan(
        roots: &[PathBuf],
        min_artifact_size: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<ProjectArtifactScanResult, CoreError> {
        Self::scan_with_progress(roots, min_artifact_size, cancel, |_| {})
    }

    pub fn scan_with_progress<F>(
        roots: &[PathBuf],
        min_artifact_size: Option<u64>,
        cancel: &CancellationToken,
        on_progress: F,
    ) -> Result<ProjectArtifactScanResult, CoreError>
    where
        F: FnMut(ProjectCrawlProgress),
    {
        let start = Instant::now();
        let min_size = min_artifact_size.unwrap_or(1024 * 1024); // Default 1 MB threshold

        let effective_roots = if roots.is_empty() {
            Self::default_dev_roots()
        } else {
            roots.to_vec()
        };

        let mut projects =
            ProjectCrawler::crawl_with_progress(&effective_roots, min_size, cancel, on_progress)?;

        // Sort projects by total reclaimable size descending
        projects.sort_by_key(|p| std::cmp::Reverse(p.total_reclaimable_bytes));

        let total_projects = projects.len();
        let total_artifacts = projects.iter().map(|p| p.artifacts.len()).sum();
        let total_reclaimable_bytes = projects.iter().map(|p| p.total_reclaimable_bytes).sum();
        let scan_duration_ms = start.elapsed().as_millis() as u64;

        Ok(ProjectArtifactScanResult {
            total_projects,
            total_artifacts,
            total_reclaimable_bytes,
            projects,
            scan_duration_ms,
        })
    }

    /// Resolves common developer folders and user drives when no custom roots are supplied.
    pub fn default_dev_roots() -> Vec<PathBuf> {
        let mut roots = Vec::new();

        if let Ok(user_profile) = std::env::var("USERPROFILE") {
            let user_path = PathBuf::from(&user_profile);
            let candidates = [
                user_path.join("Projects"),
                user_path.join("source").join("repos"),
                user_path.join("dev"),
                user_path.join("code"),
                user_path.join("workspace"),
                user_path.join("git"),
                user_path.join("Documents"),
                user_path.join("Desktop"),
            ];

            for cand in candidates {
                if cand.exists() {
                    roots.push(cand);
                }
            }
        }

        // On Windows, include local fixed secondary drives (D:\, E:\, G:\, etc.)
        // without blocking on removable, optical, or disconnected network drives.
        for letter in b'D'..=b'Z' {
            let drive_path = format!("{}:\\", letter as char);
            let pb = PathBuf::from(&drive_path);
            #[cfg(target_os = "windows")]
            {
                let wide: Vec<u16> = drive_path.encode_utf16().chain(Some(0)).collect();
                // SAFETY: `wide` is a NUL-terminated UTF-16 drive root string.
                let kind = unsafe {
                    windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(wide.as_ptr())
                };
                if kind == 3 && pb.exists() {
                    roots.push(pb);
                }
            }
            #[cfg(not(target_os = "windows"))]
            if pb.exists() {
                roots.push(pb);
            }
        }

        if roots.is_empty() {
            if let Ok(user_profile) = std::env::var("USERPROFILE") {
                roots.push(PathBuf::from(user_profile));
            } else {
                roots.push(PathBuf::from("C:\\"));
            }
        }

        roots
    }

    /// Trashes or safely disposes of the requested artifact paths.
    pub fn clean_artifacts(
        artifact_paths: &[PathBuf],
        platform: &dyn freemydisk_platform::traits::PlatformFilesystem,
        journal: &crate::filesystem::journal::CrashRecoveryJournal,
        lock_dir: &std::path::Path,
        cancel: &CancellationToken,
    ) -> Result<crate::cleanup::disposal::DisposalSummary, CoreError> {
        let mut items = Vec::new();
        let mut backed_up = std::collections::HashSet::new();
        for path in artifact_paths {
            if !path.exists()
                || crate::cleanup::protected_paths::ProtectedPathRegistry::is_protected(path)
                || crate::cleanup::protected_paths::ProtectedPathRegistry::is_reparse_point(path)
            {
                continue;
            }
            // Re-verify Git safety right before deletion: never delete tracked folders.
            let repo = super::git_safety::inspect_repository(path);
            if path.join(".git").exists()
                || repo.artifact_status(path) == super::git_safety::GitArtifactStatus::Tracked
            {
                return Err(CoreError::Validation(format!(
                    "Protected Git content: {}",
                    path.display()
                )));
            }
            if super::git_safety::has_active_workspace_lock(path, &repo) {
                return Err(CoreError::Validation(format!(
                    "Workspace locked: {}",
                    path.display()
                )));
            }
            // Back up small .env* files if this artifact belongs to a linked Git worktree.
            if let Some(root) = repo.repo_root.as_ref().filter(|_| repo.is_worktree) {
                if backed_up.insert(root.clone()) {
                    let backup_root = lock_dir
                        .parent()
                        .unwrap_or(lock_dir)
                        .join("worktree-backups");
                    super::git_safety::try_backup_env(root, &backup_root).map_err(|source| {
                        CoreError::Io {
                            path: backup_root,
                            source,
                        }
                    })?;
                }
            }
            let is_dir = path.is_dir();
            // Measured, so the result reports what actually went to the Recycle Bin.
            let size = checked_size(path, cancel)?;
            let canon =
                dunce::canonicalize(path).unwrap_or_else(|_| dunce::simplified(path).to_path_buf());
            items.push(crate::cleanup::plan::CleanupPlanItem {
                original_path: path.clone(),
                canonical_path: canon,
                size_bytes: size,
                is_dir,
                matched_rules: vec!["project_artifacts".to_string()],
                default_action: "trash".to_string(),
                verified_rebuildable: true,
                protect_subpaths: Vec::new(),
                risk: "safe".to_string(),
            });
        }

        crate::cleanup::disposal::DisposalEngine::execute_plan(
            &items, platform, journal, lock_dir,
            true, // Always route through OS Recycle Bin for safety
            cancel,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fresh_nested_checkout_and_env_block_old_scan_results() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        let nested = root.join("target/nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("app"), [1; 16]).unwrap();
        let token = CancellationToken::new();
        assert_eq!(checked_size(&root.join("target"), &token).unwrap(), 16);
        std::fs::write(nested.join(".env.local"), "local").unwrap();
        assert!(checked_size(&root.join("target"), &token).is_err());
        std::fs::create_dir(nested.join(".git")).unwrap();
        let report = ProjectArtifactScanner::scan(&[root.to_owned()], Some(1), &token).unwrap();
        assert_eq!(report.total_reclaimable_bytes, 0);
        assert!(report.projects[0].artifacts[0].safety_tier.is_blocked());
    }
}
