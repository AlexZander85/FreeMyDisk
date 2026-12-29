use super::*;
type TestResult = Result<(), Box<dyn std::error::Error>>;

fn create(root: &Path, name: &str, bytes: &[u8]) -> TestResult {
    let path = root.join(name);
    fs::create_dir_all(path.parent().ok_or("missing parent")?)?;
    fs::write(path, bytes)?;
    Ok(())
}

#[test]
fn profiles_match_only_cache_keys_and_preserve_installers_and_user_data() -> TestResult {
    let d = tempfile::tempdir()?;
    let home = d.path().join("home");
    let disk = d.path().join("other");
    let npm = "AppData/Local/npm-cache/_cacache/content-v2/sha512/aa/bb/data";
    create(&home, npm, b"same")?;
    create(&home, &format!("AntigravityProfiles/acc1/{npm}"), b"same")?;
    create(
        &home,
        &format!("AntigravityProfiles/acc2/{npm}"),
        b"different",
    )?;
    create(
        &disk,
        "cache/npm/_cacache/content-v2/sha512/aa/bb/data",
        b"same",
    )?;
    create(
        &home,
        "CodexProfiles/main/codex-home/sessions/abc.jsonl",
        b"history",
    )?;
    create(&home, "AppData/Local/editor-updater/installer.exe", b"exe")?;
    create(
        &home,
        "AppData/Local/editor-updater/pending/installer.exe",
        b"pending",
    )?;
    create(&home, ".claude-accounts/one/Code Cache/cache", b"cache")?;
    create(&home, ".qoder/logs/messages.log", b"log")?;
    create(&home, ".qoder/tmp/sample", b"temp")?;
    create(
        &home,
        "AppData/Local/Docker/wsl/disk/docker_data.vhdx",
        b"vhdx",
    )?;
    create(
        &home,
        "AppData/Local/UchitopiaDot/shift-test/test.stderr",
        b"hello",
    )?;
    let report = scan_roots(&home, &[], &[disk], &CancellationToken::new(), |_, _, _| {})?;
    assert_eq!(report.profiles.len(), 5);
    assert_eq!(report.profiles.values().map(|p| p.files).sum::<u64>(), 11);
    assert_eq!(report.matches.len(), 2);
    assert!(report.matches.iter().all(|m| m.bytes == 4 && m.files == 1));
    for k in [
        Kind::WebCache,
        Kind::QoderTemp,
        Kind::History,
        Kind::Docker,
        Kind::Installer,
    ] {
        assert_eq!(
            report.items.iter().filter(|item| item.kind == k).count(),
            1,
            "{k:?}"
        );
    }
    let installer = report
        .items
        .iter()
        .find(|r| r.kind == Kind::Installer)
        .ok_or("missing installer")?;
    assert_eq!(installer.bytes, 3);
    assert!(installer.signals.contains(&Signal::UpdateState));
    assert_eq!(
        report.items.iter().filter(|i| i.kind == Kind::Logs).count(),
        2
    );
    Ok(())
}

#[test]
fn installed_tools_show_project_references_even_when_no_process_runs() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    create(
        root,
        "AppData/Local/nvm/v22.11.0/node_modules/cli/bin",
        b"node",
    )?;
    create(
        root,
        ".rustup/toolchains/1.96.1-x86_64-pc-windows-msvc/bin/rustc.exe",
        b"rust",
    )?;
    create(
        root,
        ".rustup/toolchains/stable-x86_64-pc-windows-msvc/bin/rustc.exe",
        b"stable",
    )?;
    create(
        root,
        ".rustup/settings.toml",
        b"default_toolchain='stable-x86_64-pc-windows-msvc'",
    )?;
    create(
        root,
        "AppData/Local/Android/Sdk/system-images/android-36.1/google_apis/x86_64/system.img",
        b"img",
    )?;
    create(
        root,
        ".android/avd/test.ini",
        b"target=android-36.1\npath=not-available",
    )?;
    create(root, "Projects/a/.nvmrc", b"22")?;
    create(
        root,
        "Projects/b/rust-toolchain.toml",
        b"[toolchain]\nchannel='1.96.1'",
    )?;
    create(root, "Projects/b/target/test/.node-version", b"18")?;
    let roots = [root.join("Projects/a"), root.join("Projects/b")];
    let mut events = Vec::new();
    let r = scan_roots(
        root,
        &roots,
        &[],
        &CancellationToken::new(),
        |path, count, _| {
            events.push((path.to_owned(), count));
        },
    )?;
    for project in &roots {
        assert!(events.iter().any(|(path, _)| path == project));
    }
    assert!(events.windows(2).all(|w| w[0].1 <= w[1].1));
    assert_eq!(events.last().map(|e| e.1), Some(r.inspected_entries));
    assert!(r
        .items
        .iter()
        .any(|row| row.references.contains(&root.join("Projects/a/.nvmrc"))));
    assert!(r.items.iter().any(|row| row
        .references
        .contains(&root.join("Projects/b/rust-toolchain.toml"))));
    assert_eq!(r.manifests, 2);
    assert_eq!(
        r.items
            .iter()
            .filter(|i| i.signals.contains(&Signal::ProjectPin))
            .count(),
        2
    );
    let android = r
        .items
        .iter()
        .find(|r| r.kind == Kind::AndroidImage)
        .ok_or("missing system image")?;
    assert!(android.signals.contains(&Signal::AvdReference));
    assert!(android.signals.contains(&Signal::NoAvdPath));
    assert!(r
        .items
        .iter()
        .any(|r| r.kind == Kind::Rust && r.signals.contains(&Signal::DefaultTool)));
    assert!(r
        .items
        .iter()
        .any(|r| r.kind == Kind::Node && r.signals.contains(&Signal::HasPackages)));
    Ok(())
}

#[test]
fn shared_packages_are_not_extra_copies_and_cancel_stops_scan() -> TestResult {
    let dir = tempfile::tempdir()?;
    let rel = ".cargo/registry/cache/registry/one.crate";
    create(dir.path(), rel, b"archive")?;
    let alias = dir.path().join("AntigravityProfiles/agent").join(rel);
    fs::create_dir_all(alias.parent().ok_or("missing parent")?)?;
    fs::hard_link(dir.path().join(rel), alias)?;
    let token = CancellationToken::new();
    let r = scan_roots(dir.path(), &[], &[], &token, |_, _, _| {})?;
    assert!(r.matches.is_empty());
    assert!(r.items.iter().all(|r| r.signals.contains(&Signal::Linked)));
    token.cancel();
    assert!(matches!(
        scan_roots(dir.path(), &[], &[], &token, |_, _, _| {}),
        Err(CoreError::Cancelled)
    ));
    Ok(())
}

#[test]
fn dependency_manifests_are_not_process_locks() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("Cargo.lock");
    fs::write(&path, b"test")?;
    let meta = fs::metadata(&path)?;
    let mut item = Finding::new("test", tmp.path(), Kind::Rust, 0);
    item.observe(&path, &meta, 0);
    assert!(!item.signals.contains(&Signal::Lock));
    item.observe(Path::new("index.lock"), &meta, 0);
    assert!(item.signals.contains(&Signal::Lock));
    Ok(())
}
