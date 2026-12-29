use freemydisk_core::cleanup::project_artifacts::{
    ProjectArtifactScanner, ProjectCrawler, ProjectDetector,
};
use freemydisk_core::shared::progress::CancellationToken;
use std::fs::{self, File};
use std::io::Write;
use tempfile::TempDir;

#[test]
fn mixed_project_counts_each_artifact_once_and_keeps_nested_projects() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for file in [
        "package.json",
        "vite.config.ts",
        "Cargo.toml",
        "pyproject.toml",
    ] {
        fs::write(root.join(file), "").unwrap();
    }
    for folder in [
        "dist",
        "node_modules/.vite",
        "target",
        ".venv",
        "child/target",
    ] {
        fs::create_dir_all(root.join(folder)).unwrap();
        fs::write(root.join(folder).join("data"), [0; 15]).unwrap();
    }
    fs::write(root.join("child/Cargo.toml"), "").unwrap();
    let result = ProjectArtifactScanner::scan(
        &[root.to_owned(), root.to_owned()],
        Some(15),
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(result.total_projects, 2);
    assert_eq!(result.total_artifacts, 5);
    assert_eq!(result.total_reclaimable_bytes, 75);
    let mixed = &result.projects[0];
    assert_eq!(mixed.project_type, "project_node");
    assert!(mixed
        .additional_types
        .iter()
        .any(|id| id == "project_python"));
    assert!(mixed.additional_types.iter().any(|id| id == "project_rust"));
    assert!(mixed
        .artifacts
        .iter()
        .all(|a| a.relative_path != "node_modules/.vite"));
}

#[test]
fn selected_gradle_root_matches_once_even_when_child_is_a_project() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("app/build")).unwrap();
    fs::write(root.join("settings.gradle.kts"), "").unwrap();
    fs::write(root.join("app/build.gradle.kts"), "").unwrap();
    fs::write(root.join("app/build/data"), [1; 80]).unwrap();
    fs::write(root.join("build"), "personal file").unwrap();
    let result =
        ProjectArtifactScanner::scan(&[root.to_owned()], Some(1), &CancellationToken::new())
            .unwrap();
    assert_eq!(result.total_artifacts, 1);
    assert_eq!(result.projects[0].project_root, root);
    assert_eq!(result.total_reclaimable_bytes, 80);
}

#[test]
fn test_builtin_project_rules_load_and_validate() {
    let rules = ProjectDetector::get_rules();
    let shipped = fs::read_dir(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/rules/project-artifacts"
    ))
    .unwrap()
    .map(|entry| entry.unwrap().path())
    .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
    .count();
    assert_eq!(rules.len(), shipped);
    assert_eq!(
        rules
            .iter()
            .map(|rule| &rule.project.id)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        shipped
    );
    assert!(
        rules.len() >= 35,
        "Expected at least 35 builtin project rules, found {}",
        rules.len()
    );

    for rule in rules {
        assert!(!rule.project.id.is_empty(), "Project ID must not be empty");
        assert!(
            !rule.project.name.is_empty(),
            "Project name must not be empty"
        );
        assert!(
            !rule.artifacts.is_empty(),
            "Project must define at least one artifact rule"
        );
        assert!(
            !rule.detection.is_empty(),
            "Project must define at least one detection rule"
        );
    }
}

#[test]
fn detects_ecosystem_caches_with_a_marker_and_respects_the_threshold() {
    for (marker, artifact, expected) in [
        ("deno.json", "node_modules", "project_deno"),
        ("elm.json", "elm-stuff", "project_elm"),
        ("gleam.toml", "build/packages", "project_gleam"),
        ("nx.json", ".nx/cache", "project_nx"),
        ("noxfile.py", ".nox", "project_nox"),
        ("pytest.ini", ".pytest_cache", "project_pytest"),
        ("ruff.toml", ".ruff_cache", "project_ruff"),
        ("yarn.lock", ".yarn/cache", "project_yarn"),
        ("build.zig", ".zig-cache", "project_zig"),
        ("library.fsproj", "obj", "project_dotnet"),
        ("test.vbproj", "obj", "project_dotnet"),
    ] {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join(artifact)).unwrap();
        fs::write(root.join(artifact).join("payload"), [0; 64]).unwrap();
        let scan = |limit| {
            ProjectArtifactScanner::scan(&[root.to_owned()], Some(limit), &CancellationToken::new())
                .unwrap()
        };
        if artifact != "node_modules" {
            assert_eq!(scan(1).total_artifacts, 0, "{marker}");
        }
        fs::write(root.join(marker), "").unwrap();
        assert_eq!(scan(65).total_artifacts, 0);
        let result = scan(64);
        assert_eq!(result.total_artifacts, 1, "{marker}");
        assert_eq!(result.projects[0].project_type, expected);
        assert_eq!(result.total_reclaimable_bytes, 64);
        assert!(!result.projects[0].artifacts[0].selected);
    }
}

#[test]
fn yarn_cache_is_manual_and_a_nested_repository_is_never_a_candidate() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    fs::write(root.join("yarn.lock"), "").unwrap();
    let cache = root.join(".yarn/cache");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("archive.zip"), [0; 64]).unwrap();
    let scan = || ProjectCrawler::crawl(&[root.to_owned()], 1, &CancellationToken::new()).unwrap();
    assert!(!scan()[0].artifacts[0].verified_rebuildable);
    fs::create_dir(cache.join(".git")).unwrap();
    assert!(scan().is_empty());
}

#[cfg(windows)]
#[test]
fn nested_cache_does_not_follow_a_junction() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("project");
    let other = tmp.path().join("external");
    fs::create_dir(&root).unwrap();
    fs::create_dir_all(other.join("cache")).unwrap();
    fs::write(other.join("cache/keep"), [1; 50]).unwrap();
    fs::write(root.join("nx.json"), "{}").unwrap();
    let status = std::process::Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(root.join(".nx"))
        .arg(&other)
        .output()
        .unwrap()
        .status;
    assert!(status.success());
    assert!(ProjectCrawler::crawl(&[root], 1, &CancellationToken::new())
        .unwrap()
        .is_empty());
    assert_eq!(fs::read(other.join("cache/keep")).unwrap(), [1; 50]);
}

#[test]
fn test_project_detection_and_crawler() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();

    // 1. Create a mock Node.js project:
    let node_proj = root.join("my-node-app");
    fs::create_dir_all(&node_proj).unwrap();
    File::create(node_proj.join("package.json"))
        .unwrap()
        .write_all(b"{\"name\": \"test\"}")
        .unwrap();

    let nm_dir = node_proj.join("node_modules").join("dummy-pkg");
    fs::create_dir_all(&nm_dir).unwrap();
    File::create(nm_dir.join("index.js"))
        .unwrap()
        .write_all(vec![0u8; 4096].as_slice())
        .unwrap();

    let next_dir = node_proj.join(".next");
    fs::create_dir_all(&next_dir).unwrap();
    File::create(next_dir.join("build-manifest.json"))
        .unwrap()
        .write_all(vec![0u8; 2048].as_slice())
        .unwrap();

    // 2. Create a mock Rust project:
    let rust_proj = root.join("my-rust-crate");
    fs::create_dir_all(&rust_proj).unwrap();
    File::create(rust_proj.join("Cargo.toml"))
        .unwrap()
        .write_all(b"[package]\nname=\"foo\"\n")
        .unwrap();

    let target_dir = rust_proj.join("target").join("debug");
    fs::create_dir_all(&target_dir).unwrap();
    File::create(target_dir.join("app.exe"))
        .unwrap()
        .write_all(vec![0u8; 8192].as_slice())
        .unwrap();

    // 3. Create a .git folder which should be strictly pruned:
    let git_dir = node_proj.join(".git").join("objects");
    fs::create_dir_all(&git_dir).unwrap();
    let mut index = b"DIRC\0\0\0\x02\0\0\0\0".to_vec();
    index.extend_from_slice(&[0; 20]);
    fs::write(node_proj.join(".git/index"), index).unwrap();
    File::create(git_dir.join("pack.idx"))
        .unwrap()
        .write_all(vec![0u8; 1024].as_slice())
        .unwrap();

    let cancel = CancellationToken::new();
    let results = ProjectCrawler::crawl(&[root.to_path_buf()], 100, &cancel).unwrap();

    assert_eq!(results.len(), 2, "Expected 2 projects discovered");

    let node_match = results
        .iter()
        .find(|p| p.project_type == "project_node")
        .expect("Node project found");
    assert_eq!(node_match.project_name, "my-node-app");
    assert!(node_match
        .artifacts
        .iter()
        .any(|a| a.relative_path == "node_modules"));
    assert!(node_match
        .artifacts
        .iter()
        .any(|a| a.relative_path == ".next"));
    assert!(node_match.total_reclaimable_bytes >= 6144);

    let rust_match = results
        .iter()
        .find(|p| p.project_type == "project_rust")
        .expect("Rust project found");
    assert_eq!(rust_match.project_name, "my-rust-crate");
    assert!(rust_match
        .artifacts
        .iter()
        .any(|a| a.relative_path == "target"));
    assert!(rust_match.total_reclaimable_bytes >= 8192);

    // Test scanner orchestrator with sorting
    let scan_res = ProjectArtifactScanner::scan(&[root.to_path_buf()], Some(100), &cancel).unwrap();
    assert_eq!(scan_res.total_projects, 2);
    assert_eq!(scan_res.total_artifacts, 3);
    assert!(scan_res.total_reclaimable_bytes >= 14336);
}
