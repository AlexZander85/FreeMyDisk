//! Live read-only E2E verification harness for DiskSpace M5-M9 features on real Windows.
//! Run with:
//!   cargo test -p freemydisk-core --test live_e2e_audit -- --ignored --nocapture

use std::path::PathBuf;
use std::time::Instant;

#[test]
#[ignore = "live read-only audit of all M5-M9 features on the local Windows machine"]
fn audit_all_ported_features_live() {
    println!("================ DISKSPACE LIVE E2E AUDIT ================");

    // 1. M5: Project Artifacts + Git Worktree safety (D:\diskspace + G:\uch-wt sample)
    let t = Instant::now();
    let cancel = freemydisk_core::shared::progress::CancellationToken::new();
    let res = freemydisk_core::cleanup::project_artifacts::ProjectArtifactScanner::scan(
        &[PathBuf::from(r"D:\diskspace")],
        Some(5 * 1024 * 1024),
        &cancel,
    )
    .expect("project scan D:\\diskspace");
    println!(
        "[M5 Projects D:\\diskspace] elapsed={}ms projects={} artifacts={} bytes={:.2}GB",
        t.elapsed().as_millis(),
        res.total_projects,
        res.total_artifacts,
        res.total_reclaimable_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
    );
    for p in res.projects.iter().take(5) {
        println!(
            "   - {} ({}) worktree={} branch={:?} arts={}",
            p.project_name,
            p.project_type,
            p.is_worktree,
            p.git_branch,
            p.artifacts.len()
        );
    }

    // Also test a real linked worktree under G:\uch-wt if present
    if let Ok(rd) = std::fs::read_dir(r"G:\uch-wt") {
        if let Some(first_wt) = rd
            .flatten()
            .find(|e| e.file_type().is_ok_and(|ft| ft.is_dir()))
        {
            let wt_path = first_wt.path();
            let t = Instant::now();
            let wt_res = freemydisk_core::cleanup::project_artifacts::ProjectArtifactScanner::scan(
                std::slice::from_ref(&wt_path),
                Some(5 * 1024 * 1024),
                &cancel,
            )
            .expect("project scan single worktree");
            println!(
                "[M5 Worktree {}] elapsed={}ms projects={} artifacts={} bytes={:.1}MB",
                wt_path.display(),
                t.elapsed().as_millis(),
                wt_res.total_projects,
                wt_res.total_artifacts,
                wt_res.total_reclaimable_bytes as f64 / (1024.0 * 1024.0)
            );
            for p in wt_res.projects.iter().take(3) {
                println!(
                    "   - {} worktree={} branch={:?} first_art={:?}",
                    p.project_name,
                    p.is_worktree,
                    p.git_branch,
                    p.artifacts
                        .first()
                        .map(|a| (&a.relative_path, a.safety_tier, a.git_status))
                );
            }
        }
    }

    // 2. M6: Deep C: COM Volume Caches
    #[cfg(target_os = "windows")]
    {
        use freemydisk_platform::windows::disk_cleanup::{volume_cache_estimate, VolumeCacheKind};
        let t = Instant::now();
        println!("[M6 COM Volume Caches]");
        for kind in VolumeCacheKind::ALL {
            match volume_cache_estimate(kind) {
                Ok(est) => println!(
                    "   - {:?}: status={:?} bytes={:.1}MB",
                    kind,
                    est.status,
                    est.bytes as f64 / (1024.0 * 1024.0)
                ),
                Err(e) => println!("   - {:?}: ERR {}", kind, e),
            }
        }
        println!("   elapsed={}ms", t.elapsed().as_millis());
    }

    // 3. M6: Superseded Drivers (pnputil on Russian Windows!)
    let t = Instant::now();
    let drv = freemydisk_core::system_maintenance::scan_superseded_drivers();
    println!(
        "[M6 Drivers] elapsed={}ms supported={} groups={} superseded={} bytes={:.1}MB",
        t.elapsed().as_millis(),
        drv.supported,
        drv.groups.len(),
        drv.total_superseded_count,
        drv.total_reclaimable_bytes as f64 / (1024.0 * 1024.0)
    );
    for g in drv.groups.iter().take(3) {
        println!(
            "   - {} | {} | {} | {:.1}MB",
            g.provider,
            g.original,
            g.class,
            g.reclaimable_bytes as f64 / (1024.0 * 1024.0)
        );
    }

    // 4. M6: Squirrel Old Versions
    let t = Instant::now();
    let sq = freemydisk_core::cleanup::cleaners::squirrel::scan_squirrel_old_versions();
    println!(
        "[M6 Squirrel] elapsed={}ms old_versions={}",
        t.elapsed().as_millis(),
        sq.len()
    );
    for s in sq.iter().take(3) {
        println!(
            "   - {} {} (latest {}) {:.1}MB in_use={}",
            s.app_name,
            s.version,
            s.newest_version,
            s.size_bytes as f64 / (1024.0 * 1024.0),
            s.in_use
        );
    }

    // 5. M7: Relocatable Caches (NTFS Junction) + Virtualization
    let t = Instant::now();
    let reloc = freemydisk_core::optimization::scan_relocatable_caches();
    println!(
        "[M7 Cache Relocator] elapsed={}ms caches={} target_drives={} on_C={:.2}GB",
        t.elapsed().as_millis(),
        reloc.caches.len(),
        reloc.target_drives.len(),
        reloc.total_on_system_drive_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
    );
    for c in reloc.caches.iter().take(8) {
        println!(
            "   - {} | {} | {:.1}MB | junction={} blockers={:?}",
            c.name,
            c.source_path,
            c.size_bytes as f64 / (1024.0 * 1024.0),
            c.is_already_junction,
            c.running_blockers
        );
    }
    let t = Instant::now();
    let virt = freemydisk_core::virtualization::get_virtualization_overview();
    println!(
        "[M7 Virtualization] elapsed={}ms wsl_installed={} wsl_distros={} total_wsl={:.2}GB docker={}",
        t.elapsed().as_millis(),
        virt.wsl_installed,
        virt.wsl_distributions.len(),
        virt.total_wsl_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        virt.docker.is_installed
    );

    // 6. M8: Cross-Drive Package & Cache Duplicates (scoped test on D:\diskspace + profiles)
    let t = Instant::now();
    let dup =
        freemydisk_core::storage::package_duplicates::scan_package_duplicates(&[PathBuf::from(
            r"D:\diskspace",
        )]);
    println!(
        "[M8 Package Duplicates] elapsed={}ms cache_groups={} pkg_groups={} global_waste={:.1}MB proj_waste={:.1}MB",
        t.elapsed().as_millis(),
        dup.global_cache_groups.len(),
        dup.project_package_groups.len(),
        dup.total_global_wasted_bytes as f64 / (1024.0 * 1024.0),
        dup.total_project_reclaimable_bytes as f64 / (1024.0 * 1024.0)
    );
    for g in dup.global_cache_groups.iter().take(5) {
        println!(
            "   - cache '{}' instances={} waste={:.1}MB",
            g.tool_name,
            g.instances.len(),
            g.wasted_bytes as f64 / (1024.0 * 1024.0)
        );
    }

    // 7. M9A: Services, Orphans, TCP Dev Ports
    let t = Instant::now();
    let svcs = freemydisk_core::optimization::list_windows_services();
    let dev_svcs = svcs.iter().filter(|s| s.verdict == "dev").count();
    let opt_svcs = svcs.iter().filter(|s| s.verdict == "optional").count();
    let prot_svcs = svcs.iter().filter(|s| s.verdict == "protected").count();
    let running_svcs = svcs.iter().filter(|s| s.state == "running").count();
    println!(
        "[M9A Services] elapsed={}ms total={} running={} dev={} opt={} prot={}",
        t.elapsed().as_millis(),
        svcs.len(),
        running_svcs,
        dev_svcs,
        opt_svcs,
        prot_svcs
    );
    if let Some(first) = svcs.first() {
        println!(
            "   - sample: {} ({}) state={} start={} verdict={} mem={:?}",
            first.display_name,
            first.name,
            first.state,
            first.start_type,
            first.verdict,
            first.memory_bytes
        );
    }

    let t = Instant::now();
    let orphans = freemydisk_core::optimization::list_dev_orphans();
    println!(
        "[M9A Orphans] elapsed={}ms count={}",
        t.elapsed().as_millis(),
        orphans.len()
    );
    for o in orphans.iter().take(5) {
        println!(
            "   - {} pid={} group={} mem={:.1}MB cmd={}",
            o.name,
            o.pid,
            o.group,
            o.memory_bytes as f64 / (1024.0 * 1024.0),
            o.cmd.chars().take(80).collect::<String>()
        );
    }

    let t = Instant::now();
    let ports = freemydisk_core::optimization::list_tcp_dev_ports(
        freemydisk_core::optimization::dev_runtime::PortScope::Common,
    );
    let in_use = ports
        .iter()
        .filter(|p| p.state == freemydisk_core::optimization::PortState::InUse)
        .count();
    println!(
        "[M9A TCP Ports] elapsed={}ms common_total={} in_use={}",
        t.elapsed().as_millis(),
        ports.len(),
        in_use
    );
    for p in ports
        .iter()
        .filter(|p| p.state == freemydisk_core::optimization::PortState::InUse)
        .take(5)
    {
        println!(
            "   - :{} proc={:?} pid={:?} hint={:?}",
            p.port, p.process, p.pid, p.hint
        );
    }

    // 8. M9B: Memory Pressure & Responsiveness
    let t = Instant::now();
    let mp = freemydisk_core::optimization::read_memory_pressure();
    println!(
        "[M9B Memory Pressure] elapsed={}ms level={:?} avail={:.1}/{:.1}GB commit={:.1}% pages_in={:.1} top_apps={}",
        t.elapsed().as_millis(),
        mp.level,
        mp.available_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        mp.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        mp.commit_pct,
        mp.pages_in_per_sec,
        mp.top_apps.len()
    );
    let t = Instant::now();
    let resp = freemydisk_core::optimization::get_responsiveness_overview();
    println!(
        "[M9B Responsiveness] elapsed={}ms items={} chips={:?}",
        t.elapsed().as_millis(),
        resp.items.len(),
        resp.good_chips
    );
    for item in &resp.items {
        println!("   - {}: state={} | {}", item.id, item.state, item.evidence);
    }

    // 9. M9C: Boot Optimizer
    let t = Instant::now();
    let boot = freemydisk_core::startup::get_boot_optimizer_overview();
    println!(
        "[M9C Boot Optimizer] elapsed={}ms admin={} log='{}' boots={} culprits={} broken={} store={} sched={} delayable_svcs={}",
        t.elapsed().as_millis(),
        boot.is_admin,
        boot.event_log_status,
        boot.recent_boots.len(),
        boot.slow_culprits.len(),
        boot.broken_entries.len(),
        boot.store_tasks.len(),
        boot.third_party_tasks.len(),
        boot.delayable_services.len()
    );

    // 10. M9D: Registry, Security (31), SMART Drive Health
    let t = Instant::now();
    let reg = freemydisk_core::system_maintenance::scan_orphan_registry_entries();
    println!(
        "[M9D Registry] elapsed={}ms orphans={}",
        t.elapsed().as_millis(),
        reg.len()
    );
    for r in reg.iter().take(5) {
        println!(
            "   - [{}] {} -> missing {}",
            r.kind, r.title, r.missing_target
        );
    }

    let t = Instant::now();
    let sec = freemydisk_core::system_maintenance::scan_security_checks();
    let ok_c = sec.iter().filter(|c| c.status == "compliant").count();
    let bad_c = sec.iter().filter(|c| c.status == "non_compliant").count();
    let unk_c = sec.iter().filter(|c| c.status == "unknown").count();
    println!(
        "[M9D Security 31] elapsed={}ms total={} compliant={} non_compliant={} unknown={}",
        t.elapsed().as_millis(),
        sec.len(),
        ok_c,
        bad_c,
        unk_c
    );

    let t = Instant::now();
    let health = freemydisk_core::system_maintenance::scan_drive_health();
    println!(
        "[M9D Drive Health] elapsed={}ms disks={} volumes={}",
        t.elapsed().as_millis(),
        health.disks.len(),
        health.volumes.len()
    );
    for d in &health.disks {
        println!(
            "   - {} ({}/{}) status={} wear={:?}% temp={:?}C hours={:?}",
            d.model,
            d.media_type,
            d.bus_type,
            d.health_status,
            d.wear_pct,
            d.temperature_c,
            d.power_on_hours
        );
    }
    for v in &health.volumes {
        println!("   - volume {} dirty={:?}", v.drive, v.dirty);
    }
    println!("================ AUDIT COMPLETE ================");
}

fn current_rss_mb() -> f64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: PROCESS_MEMORY_COUNTERS contains only integer fields and cb is set before use.
        let mut pmc: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: Valid current process pseudo-handle and initialized struct with cb set.
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
        if ok != 0 {
            return pmc.WorkingSetSize as f64 / (1024.0 * 1024.0);
        }
    }
    0.0
}

#[test]
#[ignore = "Live benchmark of StorageAnalyzer treemap on D:\\ (ReFS)"]
fn live_storage_treemap_drive_d() {
    use freemydisk_core::shared::progress::CancellationToken;
    use freemydisk_core::storage::analyzer::StorageAnalyzer;
    use freemydisk_platform::windows::WindowsPlatform;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let t0 = Instant::now();
    let platform = WindowsPlatform::new();
    let cancel = CancellationToken::new();
    let ticks = AtomicUsize::new(0);
    let tree = StorageAnalyzer::scan_directory_with_progress(
        Path::new("D:\\"),
        3,
        &platform,
        &cancel,
        |p| {
            let n = ticks.fetch_add(1, Ordering::Relaxed) + 1;
            if n <= 5 || n % 20 == 0 {
                println!(
                    "  [D: tick {n}] roots={}/{} items={} size={:.2} GB rss={:.1} MB path={}",
                    p.completed_roots,
                    p.total_roots,
                    p.items_scanned,
                    p.bytes_found as f64 / (1024.0 * 1024.0 * 1024.0),
                    current_rss_mb(),
                    p.current_path.display()
                );
            }
        },
    )
    .expect("scan D:\\");
    println!(
        "[Storage D:\\] {:.2}s | total={:.2} GB | files={} | dirs={} | children={} | ticks={} | rss={:.1} MB",
        t0.elapsed().as_secs_f64(),
        tree.size_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        tree.file_count,
        tree.dir_count,
        tree.children.len(),
        ticks.load(Ordering::Relaxed),
        current_rss_mb()
    );
    for c in tree.children.iter().take(8) {
        println!(
            "  - {} : {:.2} GB ({} files)",
            c.name,
            c.size_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
            c.file_count
        );
    }
    assert!(tree.size_bytes > 0);
    assert!(
        ticks.load(Ordering::Relaxed) >= 2,
        "expected live progress ticks"
    );
}

#[test]
#[ignore = "Live benchmark of DuplicateDetector on FMD_TIMING_ROOTS with RAM measurement"]
fn live_duplicates_all_drives_ram() {
    use freemydisk_core::shared::progress::CancellationToken;
    use freemydisk_core::storage::duplicates::DuplicateDetector;
    use freemydisk_platform::windows::WindowsPlatform;

    let t0 = Instant::now();
    let platform = WindowsPlatform::new();
    let cancel = CancellationToken::new();
    let roots: Vec<_> = std::env::var("FMD_TIMING_ROOTS")
        .unwrap_or_else(|_| r"C:\;D:\;E:\;G:\".to_string())
        .split(';')
        .filter(|root| !root.is_empty())
        .map(PathBuf::from)
        .collect();
    assert!(!roots.is_empty());
    let mut tick_n = 0usize;
    let mut peak_rss = 0.0f64;
    let res = DuplicateDetector::scan_duplicates_with_progress(
        &roots,
        10 * 1024 * 1024, // 10 MB default from UI
        &platform,
        None,
        &cancel,
        |stage, pct, items, path, _bytes| {
            tick_n += 1;
            let rss = current_rss_mb();
            if rss > peak_rss {
                peak_rss = rss;
            }
            if tick_n <= 5 || tick_n % 30 == 0 || pct >= 95 {
                println!(
                    "  [dup tick {tick_n}] {pct}% | {stage} | items={items} | rss={rss:.1} MB | {}",
                    path.display()
                );
            }
        },
    )
    .expect("scan duplicates all drives");
    let final_rss = current_rss_mb();
    if final_rss > peak_rss {
        peak_rss = final_rss;
    }
    println!(
        "[Duplicates {roots:?}] {:.2}s | groups={} | dup_files={} | savings={:.2} GB | ticks={} | peak_rss={:.1} MB | final_rss={:.1} MB",
        t0.elapsed().as_secs_f64(),
        res.total_groups,
        res.total_duplicate_files,
        res.total_potential_savings as f64 / (1024.0 * 1024.0 * 1024.0),
        tick_n,
        peak_rss,
        final_rss
    );
    assert!(peak_rss < 512.0, "RAM exceeded 512 MB: {peak_rss:.1} MB");
}

#[test]
#[ignore = "Live E2E test of Milestone 10 features ported from MangoDisk"]
fn live_m10_mangodisk_features() {
    use freemydisk_core::optimization::{
        get_explorer_menu_status, get_system_tweaks_overview, set_explorer_menu_enabled,
    };
    use freemydisk_core::shared::progress::CancellationToken;
    use freemydisk_core::storage::analyzer::StorageAnalyzer;
    use freemydisk_core::storage::space_changes::{
        compare_snapshots_in_dir, delete_snapshot_in_dir, list_snapshots_in_dir,
        save_snapshot_in_dir,
    };
    use freemydisk_platform::windows::file_layout::try_scan_ntfs_volume_layout;
    use freemydisk_platform::windows::WindowsPlatform;
    use std::path::Path;

    println!("\n=== M10 LIVE E2E AUDIT (MangoDisk Ports) ===");

    // 1. FSCTL_QUERY_FILE_LAYOUT on NTFS (C:\) and ReFS (D:\)
    let t = Instant::now();
    let refs_res = try_scan_ntfs_volume_layout(Path::new(r"D:\"), 3, &|| false, &|_, _| {})
        .expect("ReFS check must not error");
    assert!(
        refs_res.is_none(),
        "ReFS D:\\ must return None and fall back"
    );
    let ntfs_res = try_scan_ntfs_volume_layout(Path::new(r"C:\"), 3, &|| false, &|_, _| {})
        .expect("NTFS C:\\ check must not error");
    match ntfs_res {
        Some(layout) => println!(
            "[M10A FSCTL_QUERY_FILE_LAYOUT C:\\] ELEVATED FAST PATH! {:.2}s | pages={} entries={} dirs={}",
            t.elapsed().as_secs_f64(),
            layout.page_count,
            layout.entry_count,
            layout.directories.len()
        ),
        None => println!(
            "[M10A FSCTL_QUERY_FILE_LAYOUT C:\\] Non-elevated -> clean None fallback in {}ms (D:\\ ReFS also clean None)",
            t.elapsed().as_millis()
        ),
    }

    // 2. Space Changes real directory scan + snapshot + diff
    let t = Instant::now();
    let platform = WindowsPlatform::new();
    let cancel = CancellationToken::new();
    let sample_root = Path::new(r"D:\diskspace\src-tauri\crates\freemydisk-core\rules");
    let mut tree1 = StorageAnalyzer::scan_directory(sample_root, 3, &platform, &cancel)
        .expect("scan rules tree");
    let snap_dir = tempfile::tempdir().expect("temp snap dir");
    let s1 = save_snapshot_in_dir(snap_dir.path(), &tree1).expect("save snap 1");
    // Simulate +500 MB growth in first child and a new child dir
    if let Some(first) = tree1.children.first_mut() {
        first.size_bytes += 500 * 1024 * 1024;
        tree1.size_bytes += 500 * 1024 * 1024;
    }
    let s2 = save_snapshot_in_dir(snap_dir.path(), &tree1).expect("save snap 2");
    let listed = list_snapshots_in_dir(snap_dir.path(), Some(&sample_root.to_string_lossy()));
    assert_eq!(listed.len(), 2);
    let diff = compare_snapshots_in_dir(snap_dir.path(), &s1.id, &s2.id).expect("diff snaps");
    assert_eq!(diff.total_delta_bytes, 500 * 1024 * 1024);
    assert!(!diff.grown.is_empty());
    assert!(delete_snapshot_in_dir(snap_dir.path(), &s1.id).unwrap());
    println!(
        "[M10B Space Changes] {}ms | dirs_captured={} | delta=+{} MB | top_grown={}",
        t.elapsed().as_millis(),
        s1.entry_count,
        diff.total_delta_bytes / (1024 * 1024),
        diff.grown[0].name
    );

    // 3. Safe Windows System Tweaks (48) live readback
    let t = Instant::now();
    let tweaks = get_system_tweaks_overview();
    assert_eq!(tweaks.total_count, 48);
    assert!(
        tweaks.windows_build >= 19041,
        "expected valid Windows build"
    );
    let applicable_cnt = tweaks.items.iter().filter(|i| i.applicable).count();
    let hkcu_cnt = tweaks.items.iter().filter(|i| !i.requires_admin).count();
    let hklm_cnt = tweaks.items.iter().filter(|i| i.requires_admin).count();
    println!(
        "[M10C System Tweaks] {}ms | build={} | elevated={} | total={} (applicable={}, HKCU={}, HKLM={}) | applied={}",
        t.elapsed().as_millis(),
        tweaks.windows_build,
        tweaks.is_elevated,
        tweaks.total_count,
        applicable_cnt,
        hkcu_cnt,
        hklm_cnt,
        tweaks.applied_count
    );

    // 4. Explorer Context Menu live HKCU roundtrip (restores exact initial state!)
    let t = Instant::now();
    let initial = get_explorer_menu_status();
    assert_eq!(initial.enabled, initial.registered_executable.is_some());
    if !initial.enabled && std::env::var("FMD_TEST_WRITE_HKCU").as_deref() == Ok("1") {
        let enabled = set_explorer_menu_enabled(true, Some("Анализировать в DiskSpace"))
            .expect("enable HKCU explorer menu without UAC");
        assert!(enabled.enabled, "HKCU menu should read back as enabled");
        assert!(enabled.executable_matches, "exe path should match");
        let disabled = set_explorer_menu_enabled(false, None).expect("restore disabled state");
        assert!(!disabled.enabled, "HKCU menu should read back as disabled");
        println!(
            "[M10D Explorer Context Menu] {}ms | live HKCU enable -> verify -> clean disable roundtrip PASSED (no UAC needed!)",
            t.elapsed().as_millis()
        );
    } else {
        println!(
            "[M10D Explorer Context Menu] {}ms | read-only enabled={} (exe_matches={})",
            t.elapsed().as_millis(),
            initial.enabled,
            initial.executable_matches
        );
    }

    println!("=== M10 LIVE E2E AUDIT PASSED ===\n");
}

#[test]
#[ignore = "Live benchmark of ProjectArtifactScanner on D:\\ (ReFS) with progress & RAM measurement"]
fn live_project_artifacts_drive_d() {
    use freemydisk_core::cleanup::project_artifacts::ProjectArtifactScanner;
    use freemydisk_core::shared::progress::CancellationToken;

    let t0 = Instant::now();
    let cancel = CancellationToken::new();
    let mut ticks = 0usize;
    let mut last_pct: u8 = 2;
    let mut peak_rss = current_rss_mb();
    let mut saw_non_empty_path = false;

    let res = ProjectArtifactScanner::scan_with_progress(
        &[PathBuf::from(r"D:\")],
        Some(5 * 1024 * 1024),
        &cancel,
        |prog| {
            ticks += 1;
            let rss = current_rss_mb();
            if rss > peak_rss {
                peak_rss = rss;
            }
            if !prog.current_path.as_os_str().is_empty() {
                saw_non_empty_path = true;
            }
            let pct_by_units = prog
                .completed_units
                .saturating_mul(94)
                .checked_div(prog.total_units)
                .unwrap_or(0) as u8;
            let activity = prog.dirs_scanned.saturating_add(prog.items_scanned / 25);
            let pct_by_activity = (3
                + activity
                    .saturating_mul(92)
                    .checked_div(activity.saturating_add(15_000))
                    .unwrap_or(0)) as u8;
            let pct = pct_by_units.max(pct_by_activity).max(last_pct).clamp(3, 98);
            assert!(pct >= last_pct, "progress must be monotonic");
            last_pct = pct;
            if ticks <= 5 || ticks % 15 == 0 {
                println!(
                    "  [Projects D: tick {ticks}] {pct}% units={}/{} dirs={} items={} projs={} found={:.2} GB rss={:.1} MB path={}",
                    prog.completed_units,
                    prog.total_units,
                    prog.dirs_scanned,
                    prog.items_scanned,
                    prog.projects_found,
                    prog.bytes_found as f64 / (1024.0 * 1024.0 * 1024.0),
                    rss,
                    prog.current_path.display()
                );
            }
        },
    )
    .expect("scan D:\\ project artifacts");

    println!(
        "[Projects D:\\] {:.2}s | projects={} | artifacts={} | reclaimable={:.2} GB | ticks={} | peak_rss={:.1} MB | final_rss={:.1} MB",
        t0.elapsed().as_secs_f64(),
        res.total_projects,
        res.total_artifacts,
        res.total_reclaimable_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        ticks,
        peak_rss,
        current_rss_mb()
    );
    for p in res.projects.iter().take(10) {
        println!(
            "  - {} ({}) {:.2} GB | arts={} | worktree={} branch={:?} | {}",
            p.project_name,
            p.project_type,
            p.total_reclaimable_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
            p.artifacts.len(),
            p.is_worktree,
            p.git_branch,
            p.project_root.display()
        );
    }
    assert!(
        res.total_projects > 0,
        "expected developer projects on D:\\"
    );
    assert!(ticks >= 2, "expected multiple live progress ticks");
    assert!(saw_non_empty_path, "expected live current_path updates");
}

#[test]
#[ignore = "Live full-tab sweep across C:, D:, G: verifying speed, RAM, and live progress of every remaining scanner"]
fn live_all_tabs_full_sweep() {
    use freemydisk_core::applications::ApplicationService;
    use freemydisk_core::cleanup::cleaners::ai_models::AiModelAnalyzer;
    use freemydisk_core::cleanup::cleaners::conda::CondaCleaner;
    use freemydisk_core::cleanup::cleaners::rust_toolchains::RustToolchainCleaner;
    use freemydisk_core::cleanup::rule_engine::RuleEngine;
    use freemydisk_core::privacy::PrivacyService;
    use freemydisk_core::shared::progress::CancellationToken;
    use freemydisk_core::storage::heavy_folders::HeavyFoldersScanner;
    use freemydisk_core::storage::large_files::LargeFilesScanner;
    use freemydisk_core::storage::package_duplicates::scan_package_duplicates_with_progress;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    println!("\n================ FULL-TAB LIVE SWEEP ================");
    let cancel = CancellationToken::new();

    // 1. Cleanup Rules (Система и приложения - all 122 rules)
    let t = Instant::now();
    let mut rule_ticks = 0usize;
    let engine = RuleEngine::new();
    let summaries = engine
        .scan_all_with_progress(&cancel, |_, _, _, _| {
            rule_ticks += 1;
        })
        .expect("scan_all_with_progress");
    let rule_bytes: u64 = summaries.iter().map(|s| s.total_bytes).sum();
    println!(
        "[1. Cleanup Rules] {:.2}s | rules={} | ticks={} | found={:.2} GB | rss={:.1} MB",
        t.elapsed().as_secs_f64(),
        summaries.len(),
        rule_ticks,
        rule_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        current_rss_mb()
    );
    assert!(rule_ticks >= 10);

    // 2. AI Models + Rust Toolchains + Conda (ИИ и тулчейны)
    let t = Instant::now();
    let ai = AiModelAnalyzer::scan();
    let rust_tc = RustToolchainCleaner::scan();
    let conda = CondaCleaner::scan();
    println!(
        "[2. AI & Toolchains] {:.2}s | ai_items={} | rust_ok={} | conda_bytes={:.1} MB | rss={:.1} MB",
        t.elapsed().as_secs_f64(),
        ai.len(),
        rust_tc.is_ok(),
        conda.total_size_bytes as f64 / (1024.0 * 1024.0),
        current_rss_mb()
    );

    // 3. Heavy Folders (Тяжёлые папки >= 1 GB on G:\)
    let t = Instant::now();
    let hf_ticks = AtomicUsize::new(0);
    let hf = HeavyFoldersScanner::scan_heavy_folders_streaming(
        Path::new(r"G:\"),
        1024 * 1024 * 1024,
        6,
        &cancel,
        |_| {
            hf_ticks.fetch_add(1, Ordering::Relaxed);
        },
    )
    .expect("heavy folders G:\\");
    println!(
        "[3. Heavy Folders G:\\] {:.2}s | folders>=1GB={} | scanned={:.2} GB ({} files) | ticks={} | rss={:.1} MB",
        t.elapsed().as_secs_f64(),
        hf.heavy_folders.len(),
        hf.total_scanned_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        hf.total_scanned_files,
        hf_ticks.load(Ordering::Relaxed),
        current_rss_mb()
    );
    assert!(hf_ticks.load(Ordering::Relaxed) >= 2);

    // 4. Large Files >= 100 MB across C:\ + G:\
    let t = Instant::now();
    let mut lf_ticks = 0usize;
    let lf = LargeFilesScanner::scan_large_files_with_progress(
        &[PathBuf::from(r"C:\"), PathBuf::from(r"G:\")],
        100 * 1024 * 1024,
        &cancel,
        |_, _, _| {
            lf_ticks += 1;
        },
    )
    .expect("large files C:+G:");
    println!(
        "[4. Large Files C:+G:] {:.2}s | files>=100MB={} | total={:.2} GB | ticks={} | rss={:.1} MB",
        t.elapsed().as_secs_f64(),
        lf.total_files,
        lf.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        lf_ticks,
        current_rss_mb()
    );
    assert!(lf_ticks >= 2);

    // 5. Package & Cache Duplicates across C:\ + D:\ + G:\ (the heavy one!)
    let t = Instant::now();
    let mut pkg_ticks = 0usize;
    let mut peak_pkg_rss = current_rss_mb();
    let mut last_pkg_pct = 0u8;
    let pkg = scan_package_duplicates_with_progress(
        &[
            PathBuf::from(r"C:\"),
            PathBuf::from(r"D:\"),
            PathBuf::from(r"G:\"),
        ],
        &cancel,
        |p| {
            pkg_ticks += 1;
            let rss = current_rss_mb();
            if rss > peak_pkg_rss {
                peak_pkg_rss = rss;
            }
            if p.percent >= last_pkg_pct {
                last_pkg_pct = p.percent;
            }
            if pkg_ticks <= 5 || pkg_ticks % 20 == 0 {
                println!(
                    "   [PkgDup tick {pkg_ticks}] {}% | {} | items={} | found={:.2} GB | rss={:.1} MB",
                    p.percent,
                    p.stage,
                    p.items_scanned,
                    p.bytes_found as f64 / (1024.0 * 1024.0 * 1024.0),
                    rss
                );
            }
        },
    );
    println!(
        "[5. Package Duplicates C:+D:+G:] {:.2}s | global_groups={} ({:.2} GB) | pkg_groups={} ({:.2} GB) | ticks={} | peak_rss={:.1} MB | final_rss={:.1} MB",
        t.elapsed().as_secs_f64(),
        pkg.global_cache_groups.len(),
        pkg.total_global_wasted_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        pkg.project_package_groups.len(),
        pkg.total_project_reclaimable_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        pkg_ticks,
        peak_pkg_rss,
        current_rss_mb()
    );
    assert!(
        pkg_ticks >= 2,
        "expected live ticks from package_duplicates"
    );

    // 6. Privacy Scan (Приватность)
    let t = Instant::now();
    let mut priv_ticks = 0usize;
    let priv_res = PrivacyService::new()
        .scan_privacy_items_with_progress(|_| {
            priv_ticks += 1;
        })
        .expect("privacy scan");
    println!(
        "[6. Privacy] {:.2}s | items={} | bytes={:.1} MB | ticks={} | rss={:.1} MB",
        t.elapsed().as_secs_f64(),
        priv_res.items.len(),
        priv_res.total_size_bytes as f64 / (1024.0 * 1024.0),
        priv_ticks,
        current_rss_mb()
    );

    // 7. Installed Applications + Deep Leftovers (Программы и остатки)
    let t = Instant::now();
    let app_svc = ApplicationService::new();
    let apps = app_svc.list_applications().expect("list apps");
    let t_apps = t.elapsed().as_secs_f64();
    let t2 = Instant::now();
    let leftovers = app_svc.scan_deep_leftovers().expect("deep leftovers");
    println!(
        "[7. Apps & Leftovers] apps={:.2}s ({} apps) | leftovers={:.2}s ({} groups) | rss={:.1} MB",
        t_apps,
        apps.len(),
        t2.elapsed().as_secs_f64(),
        leftovers.len(),
        current_rss_mb()
    );

    println!("================ FULL-TAB SWEEP PASSED ================\n");
}
