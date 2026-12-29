use super::{CancellationToken, Duration, Instant, Path, Serialize};
use crate::shared::process::hidden_command;
use std::process::{Output, Stdio};

#[derive(Debug, Serialize)]
pub struct BranchFacts {
    staged: Option<bool>,
    local_only: Option<u64>,
    base: Option<&'static str>,
    merged: Option<bool>,
}

#[cfg(windows)]
const GIT: &str = r"C:\Program Files\Git\cmd\git.exe";
#[cfg(not(windows))]
const GIT: &str = "/usr/bin/git";

struct GitRead<'a> {
    admin: &'a Path,
    root: &'a Path,
    cancel: &'a CancellationToken,
    started: Instant,
}

impl GitRead<'_> {
    fn expired(&self) -> bool {
        self.cancel.is_cancelled() || self.started.elapsed() >= Duration::from_secs(8)
    }

    // Only bounded-output plumbing on local refs and the index. No working-tree filters.
    fn run(&self, args: &[&str]) -> Option<Output> {
        if self.expired() {
            return None;
        }
        let mut command = hidden_command(GIT);
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                command.env_remove(key);
            }
        }
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        let mut child = command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", null)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .args([
                "--no-optional-locks",
                "--no-lazy-fetch",
                "--no-replace-objects",
                "--git-dir",
            ])
            .arg(self.admin)
            .arg("--work-tree")
            .arg(self.root)
            .args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                &format!("core.hooksPath={null}"),
                "-c",
                "maintenance.auto=false",
            ])
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return child.wait_with_output().ok(),
                Ok(None) if !self.expired() => std::thread::sleep(Duration::from_millis(15)),
                _ => {
                    if let Err(error) = child.kill().and_then(|()| child.wait().map(|_| ())) {
                        log::warn!("Failed to stop Git probe: {error}");
                    }
                    return None;
                }
            }
        }
    }

    fn value(&self, args: &[&str]) -> Option<String> {
        let result = self.run(args)?;
        result
            .status
            .success()
            .then(|| String::from_utf8_lossy(&result.stdout).trim().to_owned())
    }

    fn code(&self, args: &[&str]) -> Option<i32> {
        self.run(args)?.status.code().filter(|n| matches!(n, 0 | 1))
    }
}

pub(super) fn inspect(
    root: &Path,
    admin: &Path,
    cancel: &CancellationToken,
) -> Option<BranchFacts> {
    if admin
        .ancestors()
        .any(freemydisk_platform::is_link_or_reparse_point)
        || !Path::new(GIT).is_file()
    {
        return None;
    }
    let git = GitRead {
        root,
        admin,
        cancel,
        started: Instant::now(),
    };
    let head = || git.value(&["rev-parse", "--verify", "HEAD"]);
    let before = head()?;
    let staged = git
        .code(&[
            "diff-index",
            "--cached",
            "--quiet",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "HEAD",
            "--",
        ])
        .map(|c| c == 1);
    let local_only = git
        .value(&[
            "for-each-ref",
            "--count=1",
            "--format=%(objectname)",
            "refs/remotes",
        ])
        .filter(|v| !v.is_empty())
        .and_then(|_| {
            git.value(&["rev-list", "--count", "HEAD", "--not", "--remotes"])?
                .parse()
                .ok()
        });
    let base = [
        "refs/heads/main",
        "refs/heads/master",
        "refs/remotes/origin/main",
        "refs/remotes/origin/master",
    ]
    .into_iter()
    .find(|branch| git.code(&["show-ref", "--verify", "--quiet", branch]) == Some(0));
    let merged = base
        .and_then(|branch| git.code(&["merge-base", "--is-ancestor", "HEAD", branch]))
        .map(|code| code == 0);
    if git.expired() || before != head()? {
        return None;
    }
    Some(BranchFacts {
        staged,
        local_only,
        base,
        merged,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::review::inspect_index;

    #[test]
    fn local_refs_and_staged_changes_are_distinct_from_index_metadata() {
        if !Path::new(GIT).is_file() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("linked checkout");
        std::fs::create_dir(&repo).unwrap();
        let run = |cwd: &Path, args: &[&str]| {
            let result = hidden_command(GIT)
                .current_dir(cwd)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env(
                    "GIT_CONFIG_GLOBAL",
                    if cfg!(windows) { "NUL" } else { "/dev/null" },
                )
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{args:?} {}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        run(&repo, &["init", "-b", "main"]);
        run(&repo, &["commit", "--allow-empty", "-m", "base"]);
        run(
            &repo,
            &["worktree", "add", "-b", "topic", wt.to_str().unwrap()],
        );
        let token = CancellationToken::new();
        let facts = || inspect_index(&wt, &token).unwrap().branch_facts.unwrap();
        let first = facts();
        assert_eq!(first.local_only, None);
        assert_eq!(first.merged, Some(true));
        assert_eq!(first.staged, Some(false));
        run(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        run(&wt, &["commit", "--allow-empty", "-m", "local"]);
        std::fs::write(wt.join("added"), b"test").unwrap();
        run(&wt, &["add", "added"]);
        let second = facts();
        assert_eq!(second.staged, Some(true));
        assert_eq!(second.local_only, Some(1));
        assert_eq!(second.merged, Some(false));
    }
}
