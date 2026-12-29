//! Cross-drive & cross-profile package and cache duplicate detector (`C:` <-> `D:` <-> `G:`).
//!
//! Two complementary levels:
//! - Level 1 (Global Cache Duplicates): Detects the same toolchain cache duplicated across
//!   `C:\Users\<User>\*`, `C:\Users\<User>\AntigravityProfiles\acc*`, and secondary drives
//!   (`D:\`, `G:\`), ignoring folders already consolidated via NTFS Junction.
//! - Level 2 (Project / Worktree Package Duplicates): Scans `node_modules` (`name@version`),
//!   Rust `target/`, and Python `.venv`/`venv` across user-selected drives/roots with honest
//!   NTFS hardlink deduplication via `(device_id, file_index)` so `pnpm`/`uv` hardlinks never
//!   inflate reclaimable byte counts.

use crate::shared::progress::CancellationToken;
use crate::storage::discovery::run_with_ticks;
use freemydisk_platform::{get_platform, is_link_or_reparse_point, PlatformFilesystem};
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct PackageDuplicateProgress {
    pub stage: String,
    pub percent: u8,
    pub items_scanned: u64,
    pub bytes_found: u64,
    pub current_path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalCacheInstance {
    pub path: String,
    pub scope: String,
    pub size_bytes: u64,
    pub is_junction: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalCacheDuplicateGroup {
    pub tool_id: String,
    pub tool_name: String,
    pub instances: Vec<GlobalCacheInstance>,
    pub wasted_bytes: u64,
    pub recommendation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageCopy {
    pub path: String,
    pub project_root: String,
    pub drive: String,
    pub logical_bytes: u64,
    pub unique_physical_bytes: u64,
    pub hardlink_shared: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicatePackageGroup {
    pub key: String,
    pub ecosystem: String,
    pub display_name: String,
    pub copies: Vec<PackageCopy>,
    pub reclaimable_bytes: u64,
    pub all_hardlinked: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PackageDuplicateReport {
    pub global_cache_groups: Vec<GlobalCacheDuplicateGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub single_cache_groups: Vec<GlobalCacheDuplicateGroup>,
    pub project_package_groups: Vec<DuplicatePackageGroup>,
    pub total_global_wasted_bytes: u64,
    pub total_project_reclaimable_bytes: u64,
    pub scanned_roots: Vec<String>,
    #[serde(default)]
    pub eligible_paths: HashSet<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PackageCleanResult {
    pub cleaned_count: usize,
    pub skipped_count: usize,
    pub freed_bytes: u64,
    pub errors: Vec<String>,
}

struct GlobalCacheSpec {
    id: &'static str,
    name: &'static str,
    profile_rels: &'static [&'static str],
    drive_rels: &'static [&'static str],
    recommendation: &'static str,
}

const GLOBAL_CACHE_SPECS: &[GlobalCacheSpec] = &[
    GlobalCacheSpec {
        id: "cargo",
        name: "Rust Cargo (.cargo)",
        profile_rels: &[".cargo"],
        drive_rels: &[".cargo", r"DiskSpace-Caches\.cargo"],
        recommendation: "Задайте переменную среды CARGO_HOME или объедините через NTFS Junction на один диск.",
    },
    GlobalCacheSpec {
        id: "rustup",
        name: "Rustup Toolchains (.rustup)",
        profile_rels: &[".rustup"],
        drive_rels: &[".rustup", r"DiskSpace-Caches\.rustup"],
        recommendation: "Задайте переменную среды RUSTUP_HOME или объедините через NTFS Junction.",
    },
    GlobalCacheSpec {
        id: "pnpm",
        name: "pnpm Store",
        profile_rels: &[r"AppData\Local\pnpm\store"],
        drive_rels: &[".pnpm-store", "pnpm-store", r"DiskSpace-Caches\pnpm_store"],
        recommendation: "Настройте единый store-dir (`pnpm config set store-dir G:\\pnpm-store`) на каждом диске или объедините профили через Junction.",
    },
    GlobalCacheSpec {
        id: "npm",
        name: "npm Cache",
        profile_rels: &[r"AppData\Local\npm-cache", r"AppData\Roaming\npm-cache"],
        drive_rels: &["npm-cache", ".npm-cache", "cache/npm"],
        recommendation: "Задайте единый npm_config_cache (например, G:\\npm-cache) и очистите лишние копии.",
    },
    GlobalCacheSpec {
        id: "uv",
        name: "Python uv Cache",
        profile_rels: &[r"AppData\Local\uv\cache"],
        drive_rels: &["uv-cache", ".uv-cache", "uv_cache", "cache/uv"],
        recommendation: "Задайте единую переменную среды UV_CACHE_DIR на диске G: или D:.",
    },
    GlobalCacheSpec {
        id: "pip",
        name: "Python pip Cache",
        profile_rels: &[r"AppData\Local\pip\Cache"],
        drive_rels: &["pip-cache"],
        recommendation: "Задайте PIP_CACHE_DIR и удалите дубли в других профилях.",
    },
    GlobalCacheSpec {
        id: "playwright",
        name: "Playwright Browsers (ms-playwright)",
        profile_rels: &[r"AppData\Local\ms-playwright"],
        drive_rels: &["ms-playwright", r"DiskSpace-Caches\Local_ms-playwright"],
        recommendation: "Задайте глобальную переменную PLAYWRIGHT_BROWSERS_PATH, чтобы профили агентов не скачивали Chromium повторно.",
    },
    GlobalCacheSpec {
        id: "nuget",
        name: "NuGet Packages",
        profile_rels: &[r".nuget\packages"],
        drive_rels: &["nuget-packages"],
        recommendation: "Задайте NUGET_PACKAGES на общий диск.",
    },
    GlobalCacheSpec {
        id: "gradle",
        name: "Gradle Caches",
        profile_rels: &[r".gradle\caches"],
        drive_rels: &[r".gradle\caches"],
        recommendation: "Задайте GRADLE_USER_HOME на общий диск.",
    },
    GlobalCacheSpec {
        id: "huggingface",
        name: "Hugging Face Hub",
        profile_rels: &[r".cache\huggingface"],
        drive_rels: &["huggingface"],
        recommendation: "Задайте HF_HOME на один диск с большим запасом места.",
    },
    GlobalCacheSpec {
        id: "yarn",
        name: "Yarn Classic",
        profile_rels: &["AppData/Local/Yarn/Cache"],
        drive_rels: &["yarn-cache", "cache/yarn"],
        recommendation: "Архивы пакетов Yarn Classic.",
    },
    GlobalCacheSpec {
        id: "bun",
        name: "Bun",
        profile_rels: &[".bun/install/cache"],
        drive_rels: &["bun-cache", "cache/bun"],
        recommendation: "Кэш установки пакетов Bun.",
    },
    GlobalCacheSpec {
        id: "composer",
        name: "Composer",
        profile_rels: &["AppData/Local/Composer/files"],
        drive_rels: &["composer/files", "cache/composer"],
        recommendation: "Архивы пакетов Composer.",
    },
    GlobalCacheSpec {
        id: "go_build",
        name: "Go Build",
        profile_rels: &["AppData/Local/go-build"],
        drive_rels: &["go-build", "cache/go_build"],
        recommendation: "Результаты компиляции Go.",
    },
    GlobalCacheSpec {
        id: "go_modules",
        name: "Go Modules",
        profile_rels: &["go/pkg/mod/cache"],
        drive_rels: &["go/pkg/mod/cache", "cache/go_modules"],
        recommendation: "Кэш загрузки модулей Go.",
    },
    GlobalCacheSpec {
        id: "dart",
        name: "Dart Pub",
        profile_rels: &["AppData/Local/Pub/Cache"],
        drive_rels: &["pub-cache", "cache/dart"],
        recommendation: "Хранилище пакетов Dart и Flutter.",
    },
    GlobalCacheSpec {
        id: "maven",
        name: "Maven",
        profile_rels: &[".m2/repository"],
        drive_rels: &[".m2/repository", "cache/maven"],
        recommendation: "Может содержать локально опубликованные пакеты.",
    },
    GlobalCacheSpec {
        id: "gem",
        name: "RubyGems",
        profile_rels: &["AppData/Local/gem/cache"],
        drive_rels: &["gem/cache", "cache/gem"],
        recommendation: "Локальные архивы RubyGems.",
    },
    GlobalCacheSpec {
        id: "ccache",
        name: "ccache",
        profile_rels: &["AppData/Local/ccache"],
        drive_rels: &[".ccache", "cache/ccache"],
        recommendation: "Кэш компиляции C и C++.",
    },
    GlobalCacheSpec {
        id: "deno",
        name: "Deno",
        profile_rels: &["AppData/Local/deno"],
        drive_rels: &["deno-cache", "cache/deno"],
        recommendation: "Локальные зависимости и результаты сборки Deno.",
    },
    GlobalCacheSpec {
        id: "turbo",
        name: "Turborepo",
        profile_rels: &["AppData/Local/turborepo/cache"],
        drive_rels: &["turborepo/cache", "cache/turbo"],
        recommendation: "Кэш задач Turborepo.",
    },
    GlobalCacheSpec {
        id: "nx",
        name: "Nx",
        profile_rels: &[".nx/cache"],
        drive_rels: &[".nx/cache", "cache/nx"],
        recommendation: "Кэш задач Nx.",
    },
];

fn informational_cache(tool: &str, instances: &[GlobalCacheInstance]) -> bool {
    !matches!(
        tool,
        "npm" | "pnpm" | "pip" | "uv" | "nuget" | "playwright" | "gradle"
    ) || instances.iter().any(|i| {
        let path = Path::new(&i.path);
        path.ends_with("cache/npm") || path.ends_with("cache/uv")
    })
}

fn is_skipped_pkg_crawl_dir(lower: &str) -> bool {
    if lower.starts_with('$') {
        return true;
    }
    matches!(
        lower,
        "windows"
            | "program files"
            | "program files (x86)"
            | "programdata"
            | "system volume information"
            | "windowsapps"
            | ".git"
            | ".hg"
            | ".svn"
            | "appdata"
            | "recovery"
            | "perflogs"
            | "msocache"
            | "config.msi"
            | "research"
            | ".pnpm-store"
            | "pnpm-store"
            | ".npm-cache"
            | ".cargo"
            | ".rustup"
            | "uv_cache"
            | "pip-cache"
            | ".gradle"
            | ".next"
            | ".nuxt"
            | ".turbo"
            | ".svelte-kit"
            | ".parcel-cache"
            | ".vite"
            | ".pytest_cache"
            | ".mypy_cache"
            | ".ruff_cache"
            | ".tox"
            | ".nox"
            | ".terraform"
            | ".dart_tool"
            | ".angular"
            | ".nx"
            | "playwright-report"
            | ".playwright"
            | "pods"
            | "deriveddata"
            | "__pycache__"
            | "site-packages"
            | "dist-packages"
    )
}

/// Fast iterative directory size using `FindFirstFileExW` on Windows, skipping links/junctions
/// and cloud placeholders, respecting cancellation.
fn dir_size_no_links_cancel(
    root: &Path,
    cancel: &CancellationToken,
    items_counter: Option<&AtomicU64>,
) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    #[cfg(target_os = "windows")]
    let large_fetch = AtomicBool::new(true);

    while let Some(dir) = stack.pop() {
        if cancel.is_cancelled() {
            break;
        }
        let mut dir_files = 0u64;

        #[cfg(target_os = "windows")]
        {
            let listing = crate::shared::paths::to_extended_path(&dir);
            let _ = freemydisk_platform::windows::win32_fast_scan::win32_list_dir(
                &listing,
                &large_fetch,
                |entry| {
                    if entry.is_link()
                        || (entry.is_dir && entry.is_reparse)
                        || entry.is_cloud_placeholder()
                    {
                        return;
                    }
                    if entry.is_dir {
                        stack.push(dir.join(&entry.name));
                    } else {
                        total = total.saturating_add(entry.size_bytes);
                        dir_files += 1;
                    }
                },
            );
        }

        #[cfg(not(target_os = "windows"))]
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for entry in rd.flatten() {
                let Ok(ft) = entry.file_type() else { continue };
                if ft.is_symlink() {
                    continue;
                }
                if ft.is_dir() {
                    stack.push(entry.path());
                } else if ft.is_file() {
                    total = total.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
                    dir_files += 1;
                }
            }
        }

        if let Some(counter) = items_counter {
            if dir_files > 0 {
                counter.fetch_add(dir_files, Ordering::Relaxed);
            }
        }
    }
    total
}

type FileIdentitySize = ((u64, u64), u64);

fn directory_id(path: &Path, platform: &dyn PlatformFilesystem) -> Option<(u64, u64)> {
    if !path.is_dir() || is_link_or_reparse_point(path) {
        return None;
    }
    let id = platform.get_file_identity(path).ok()?;
    (!id.is_reparse_or_symlink && id.file_index != 0).then_some((id.device_id, id.file_index))
}

fn measure_dir_smart(
    root: &Path,
    platform: &dyn PlatformFilesystem,
    need_hardlink_check: bool,
    cancel: &CancellationToken,
    items_counter: Option<&AtomicU64>,
) -> (u64, Vec<FileIdentitySize>) {
    if !need_hardlink_check {
        let size = dir_size_no_links_cancel(root, cancel, items_counter);
        return (size, Vec::new());
    }

    let mut logical = 0u64;
    let mut all_files: Vec<(PathBuf, u64)> = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    #[cfg(target_os = "windows")]
    let large_fetch = AtomicBool::new(true);

    while let Some(dir) = stack.pop() {
        if cancel.is_cancelled() {
            break;
        }
        let mut dir_files = 0u64;

        #[cfg(target_os = "windows")]
        {
            let listing = crate::shared::paths::to_extended_path(&dir);
            let _ = freemydisk_platform::windows::win32_fast_scan::win32_list_dir(
                &listing,
                &large_fetch,
                |entry| {
                    if entry.is_link()
                        || (entry.is_dir && entry.is_reparse)
                        || entry.is_cloud_placeholder()
                    {
                        return;
                    }
                    if entry.is_dir {
                        stack.push(dir.join(&entry.name));
                    } else {
                        logical = logical.saturating_add(entry.size_bytes);
                        all_files.push((dir.join(&entry.name), entry.size_bytes));
                        dir_files += 1;
                    }
                },
            );
        }

        #[cfg(not(target_os = "windows"))]
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for entry in rd.flatten() {
                let Ok(ft) = entry.file_type() else { continue };
                if ft.is_symlink() {
                    continue;
                }
                if ft.is_dir() {
                    stack.push(entry.path());
                } else if ft.is_file() {
                    let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    logical = logical.saturating_add(len);
                    all_files.push((entry.path(), len));
                    dir_files += 1;
                }
            }
        }

        if let Some(counter) = items_counter {
            if dir_files > 0 {
                counter.fetch_add(dir_files, Ordering::Relaxed);
            }
        }
    }

    let mut identities = Vec::with_capacity(all_files.len());
    for (p, len) in all_files {
        if cancel.is_cancelled() {
            break;
        }
        let Ok(id) = platform.get_file_identity(&p) else {
            return (logical, Vec::new());
        };
        if id.file_index == 0 || id.is_reparse_or_symlink {
            return (logical, Vec::new());
        }
        identities.push(((id.device_id, id.file_index), len));
    }
    (logical, identities)
}

fn drive_label(path: &Path) -> String {
    let s = path.to_string_lossy();
    let trimmed = s.strip_prefix(r"\\?\").unwrap_or(&s);
    if trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
        if let Some(ch) = trimmed.chars().next() {
            return format!("{}:", ch.to_ascii_uppercase());
        }
    }
    "Local".to_string()
}

fn discover_user_profiles() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |label: String, p: PathBuf| {
        if !p.is_dir() {
            return;
        }
        let k = p.to_string_lossy().to_ascii_lowercase();
        if seen.insert(k) {
            out.push((label, p));
        }
    };

    if let Ok(up) = std::env::var("USERPROFILE") {
        let p = PathBuf::from(&up);
        if let Some(parent) = p.parent() {
            if parent.file_name().is_some_and(|n| {
                n.to_string_lossy()
                    .eq_ignore_ascii_case("AntigravityProfiles")
            }) {
                if let Some(real_home) = parent.parent() {
                    let uname = real_home
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "User".to_string());
                    add(uname, real_home.to_path_buf());
                    if let Ok(rd) = std::fs::read_dir(parent) {
                        for e in rd.flatten() {
                            if e.path().is_dir() {
                                let acc = e.file_name().to_string_lossy().to_string();
                                add(format!("Antigravity/{}", acc), e.path());
                            }
                        }
                    }
                }
            }
        }
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "User".to_string());
        let ag = p.join("AntigravityProfiles");
        add(name, p);
        if ag.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&ag) {
                for e in rd.flatten() {
                    if e.path().is_dir() {
                        let acc = e.file_name().to_string_lossy().to_string();
                        add(format!("Antigravity/{}", acc), e.path());
                    }
                }
            }
        }
    }
    out
}

/// Level 1 scanner (testable with explicit profiles and extra drive roots).
pub fn scan_global_cache_duplicates_in(
    profiles: &[(String, PathBuf)],
    drive_roots: &[PathBuf],
    min_bytes: u64,
) -> Vec<GlobalCacheDuplicateGroup> {
    scan_global_cache_duplicates_cancel(
        profiles,
        drive_roots,
        min_bytes,
        &CancellationToken::new(),
        None,
    )
    .0
}

fn scan_global_cache_duplicates_cancel(
    profiles: &[(String, PathBuf)],
    drive_roots: &[PathBuf],
    min_bytes: u64,
    cancel: &CancellationToken,
    tracker: Option<&PkgScanState>,
) -> (
    Vec<GlobalCacheDuplicateGroup>,
    Vec<GlobalCacheDuplicateGroup>,
) {
    let total_specs = GLOBAL_CACHE_SPECS.len().max(1);
    let done_specs = AtomicUsize::new(0);
    let groups_out: Mutex<Vec<GlobalCacheDuplicateGroup>> = Mutex::new(Vec::new());

    if let Some(t) = tracker {
        t.set_stage(
            "Проверка глобальных кэшей профилей и дисков...".to_string(),
            3,
        );
    }

    let next_spec = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let workers = total_specs.min(4);
        for _ in 0..workers {
            let next_spec = &next_spec;
            let done_specs = &done_specs;
            let groups_out = &groups_out;
            scope.spawn(move || loop {
                if cancel.is_cancelled() {
                    return;
                }
                let idx = next_spec.fetch_add(1, Ordering::Relaxed);
                if idx >= GLOBAL_CACHE_SPECS.len() {
                    return;
                }
                let spec = &GLOBAL_CACHE_SPECS[idx];
                let mut instances: Vec<GlobalCacheInstance> = Vec::new();
                let mut seen_paths: HashSet<String> = HashSet::new();

                for (label, home) in profiles {
                    for rel in spec.profile_rels {
                        if cancel.is_cancelled() {
                            return;
                        }
                        let p = home.join(rel);
                        if !p.is_dir() || p.ancestors().skip(1).any(is_link_or_reparse_point) {
                            continue;
                        }
                        let key = p.to_string_lossy().to_ascii_lowercase();
                        if !seen_paths.insert(key) {
                            continue;
                        }
                        if let Some(t) = tracker {
                            t.record_path(&p);
                        }
                        let is_junction = is_link_or_reparse_point(&p);
                        let size_bytes = if is_junction {
                            0
                        } else {
                            dir_size_no_links_cancel(&p, cancel, tracker.map(|t| &t.items_scanned))
                        };
                        if is_junction || size_bytes >= min_bytes {
                            instances.push(GlobalCacheInstance {
                                path: p.to_string_lossy().to_string(),
                                scope: label.clone(),
                                size_bytes,
                                is_junction,
                            });
                        }
                    }
                }

                for root in drive_roots {
                    for rel in spec.drive_rels {
                        if cancel.is_cancelled() {
                            return;
                        }
                        let p = root.join(rel);
                        if !p.is_dir() || p.ancestors().skip(1).any(is_link_or_reparse_point) {
                            continue;
                        }
                        let key = p.to_string_lossy().to_ascii_lowercase();
                        if !seen_paths.insert(key) {
                            continue;
                        }
                        if let Some(t) = tracker {
                            t.record_path(&p);
                        }
                        let is_junction = is_link_or_reparse_point(&p);
                        let size_bytes = if is_junction {
                            0
                        } else {
                            dir_size_no_links_cancel(&p, cancel, tracker.map(|t| &t.items_scanned))
                        };
                        if is_junction || size_bytes >= min_bytes {
                            instances.push(GlobalCacheInstance {
                                path: p.to_string_lossy().to_string(),
                                scope: format!("Drive {}", drive_label(root)),
                                size_bytes,
                                is_junction,
                            });
                        }
                    }
                }

                // Only report duplicates when there are >= 2 real (non-junction) physical copies.
                let real_copies: Vec<u64> = instances
                    .iter()
                    .filter(|i| !i.is_junction && i.size_bytes > 0)
                    .map(|i| i.size_bytes)
                    .collect();
                if !real_copies.is_empty() {
                    instances.sort_by_key(|i| std::cmp::Reverse(i.size_bytes));
                    let total: u64 = real_copies.iter().sum();
                    let max_one: u64 = real_copies.iter().copied().max().unwrap_or(0);
                    let wasted_bytes = if informational_cache(spec.id, &instances) {
                        0
                    } else {
                        total.saturating_sub(max_one)
                    };
                    if let Some(t) = tracker {
                        t.bytes_found.fetch_add(wasted_bytes, Ordering::Relaxed);
                    }
                    groups_out.lock().push(GlobalCacheDuplicateGroup {
                        tool_id: spec.id.to_string(),
                        tool_name: spec.name.to_string(),
                        instances,
                        wasted_bytes,
                        recommendation: spec.recommendation.to_string(),
                    });
                }

                let done = done_specs.fetch_add(1, Ordering::Relaxed) + 1;
                if let Some(t) = tracker {
                    t.set_stage(
                        format!("Проверка глобальных кэшей ({}/{})...", done, total_specs),
                        (3 + (done * 15) / total_specs) as u8,
                    );
                }
            });
        }
    });

    let mut groups = groups_out.into_inner();
    groups.sort_by_key(|g| std::cmp::Reverse(g.wasted_bytes));
    let (duplicates, mut singles): (Vec<_>, Vec<_>) = groups.into_iter().partition(|g| {
        g.instances
            .iter()
            .filter(|i| !i.is_junction && i.size_bytes > 0)
            .count()
            >= 2
    });
    singles.sort_by_key(|g| std::cmp::Reverse(g.instances[0].size_bytes));
    (duplicates, singles)
}

fn read_package_name_version(pkg_dir: &Path) -> Option<(String, String)> {
    let pj = pkg_dir.join("package.json");
    let text = std::fs::read_to_string(&pj).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let name = v.get("name")?.as_str()?.trim();
    let version = v.get("version")?.as_str()?.trim();
    if name.is_empty() || version.is_empty() {
        return None;
    }
    Some((name.to_string(), version.to_string()))
}

fn read_cargo_crate_name(project_dir: &Path) -> String {
    let toml_path = project_dir.join("Cargo.toml");
    if let Ok(text) = std::fs::read_to_string(&toml_path) {
        let mut in_pkg = false;
        for line in text.lines() {
            let t = line.trim();
            if t.starts_with('[') {
                in_pkg = t == "[package]";
                continue;
            }
            if in_pkg {
                if let Some((k, v)) = t.split_once('=') {
                    if k.trim() == "name" {
                        let clean = v.trim().trim_matches('"').trim_matches('\'');
                        if !clean.is_empty() {
                            return clean.to_string();
                        }
                    }
                }
            }
        }
    }
    project_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "rust-workspace".to_string())
}

struct PkgScanState {
    stage: Mutex<String>,
    percent: AtomicU64,
    items_scanned: AtomicU64,
    bytes_found: AtomicU64,
    current_path: Mutex<PathBuf>,
    #[cfg(target_os = "windows")]
    large_fetch: AtomicBool,
}

impl PkgScanState {
    fn new() -> Self {
        Self {
            stage: Mutex::new("Подготовка сканирования...".to_string()),
            percent: AtomicU64::new(2),
            items_scanned: AtomicU64::new(0),
            bytes_found: AtomicU64::new(0),
            current_path: Mutex::new(PathBuf::new()),
            #[cfg(target_os = "windows")]
            large_fetch: AtomicBool::new(true),
        }
    }

    fn set_stage(&self, stage: String, pct: u8) {
        *self.stage.lock() = stage;
        let prev = self.percent.load(Ordering::Relaxed);
        if u64::from(pct) > prev {
            self.percent.store(u64::from(pct), Ordering::Relaxed);
        }
    }

    fn record_path(&self, path: &Path) {
        if let Some(mut cur) = self.current_path.try_lock() {
            cur.clone_from(&path.to_path_buf());
        }
    }

    fn snapshot(&self) -> PackageDuplicateProgress {
        PackageDuplicateProgress {
            stage: self.stage.lock().clone(),
            percent: self.percent.load(Ordering::Relaxed).clamp(2, 98) as u8,
            items_scanned: self.items_scanned.load(Ordering::Relaxed),
            bytes_found: self.bytes_found.load(Ordering::Relaxed),
            current_path: self.current_path.lock().clone(),
        }
    }
}

struct RawHit {
    ecosystem: &'static str,
    display_name: String,
    path: PathBuf,
    project_root: Arc<Path>,
}

struct PkgCrawlTask {
    dir: PathBuf,
    depth: usize,
}

struct PkgCrawlQueue {
    stack: Vec<PkgCrawlTask>,
    active_workers: usize,
    done: bool,
}

/// Level 2 scanner: finds duplicate `node_modules` packages (`name@version`), Rust `target/`
/// build trees, and Python `.venv` folders across roots with NTFS hardlink deduplication.
pub fn scan_project_package_duplicates_in(
    roots: &[PathBuf],
    platform: &dyn PlatformFilesystem,
    min_pkg_bytes: u64,
    max_depth: usize,
) -> Vec<DuplicatePackageGroup> {
    scan_project_package_duplicates_parallel(
        roots,
        platform,
        min_pkg_bytes,
        max_depth,
        &CancellationToken::new(),
        None,
    )
}

fn collect_node_modules_hits(nm_path: &Path, project_root: &Path, out: &mut Vec<(String, RawHit)>) {
    let project_root: Arc<Path> = Arc::from(project_root);
    let Ok(entries) = std::fs::read_dir(nm_path) else {
        return;
    };
    for pkg_entry in entries.flatten() {
        let p = pkg_entry.path();
        if !pkg_entry.file_type().is_ok_and(|ft| ft.is_dir()) || is_link_or_reparse_point(&p) {
            continue;
        }
        let pname = pkg_entry.file_name().to_string_lossy().to_string();
        if pname.starts_with('.') {
            continue;
        }
        if pname.starts_with('@') {
            if let Ok(scoped) = std::fs::read_dir(&p) {
                for sub in scoped.flatten() {
                    let sp = sub.path();
                    if sub.file_type().is_ok_and(|ft| ft.is_dir()) && !is_link_or_reparse_point(&sp)
                    {
                        if let Some((n, v)) = read_package_name_version(&sp) {
                            let key = format!("npm:{}@{}", n, v);
                            out.push((
                                key,
                                RawHit {
                                    ecosystem: "Node.js",
                                    display_name: format!("{}@{}", n, v),
                                    path: sp,
                                    project_root: Arc::clone(&project_root),
                                },
                            ));
                        }
                    }
                }
            }
        } else if let Some((n, v)) = read_package_name_version(&p) {
            let key = format!("npm:{}@{}", n, v);
            out.push((
                key,
                RawHit {
                    ecosystem: "Node.js",
                    display_name: format!("{}@{}", n, v),
                    path: p,
                    project_root: Arc::clone(&project_root),
                },
            ));
        }
    }
}

fn scan_project_package_duplicates_parallel(
    roots: &[PathBuf],
    platform: &dyn PlatformFilesystem,
    min_pkg_bytes: u64,
    max_depth: usize,
    cancel: &CancellationToken,
    tracker: Option<&PkgScanState>,
) -> Vec<DuplicatePackageGroup> {
    if let Some(t) = tracker {
        t.set_stage(
            "Поиск node_modules, target и .venv по дискам...".to_string(),
            20,
        );
    }

    let initial_tasks: Vec<PkgCrawlTask> = roots
        .iter()
        .filter(|r| r.is_dir())
        .rev()
        .map(|r| PkgCrawlTask {
            dir: r.clone(),
            depth: 0,
        })
        .collect();

    if initial_tasks.is_empty() {
        return Vec::new();
    }

    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 6);

    let queue = Mutex::new(PkgCrawlQueue {
        stack: initial_tasks,
        active_workers: 0,
        done: false,
    });
    let wake = Condvar::new();
    let idle_workers = AtomicUsize::new(0);
    let dirs_crawled = AtomicU64::new(0);
    let hits_by_key: Mutex<HashMap<String, Vec<RawHit>>> = Mutex::new(HashMap::new());
    #[cfg(target_os = "windows")]
    let local_large_fetch = AtomicBool::new(true);

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let queue = &queue;
            let wake = &wake;
            let idle_workers = &idle_workers;
            let dirs_crawled = &dirs_crawled;
            let hits_by_key = &hits_by_key;
            #[cfg(target_os = "windows")]
            let lf_ref = tracker
                .map(|t| &t.large_fetch)
                .unwrap_or(&local_large_fetch);

            scope.spawn(move || {
                let mut local_stack: Vec<PkgCrawlTask> = Vec::with_capacity(64);
                let mut children: Vec<PkgCrawlTask> = Vec::with_capacity(64);
                let mut local_hits: Vec<(String, RawHit)> = Vec::new();

                loop {
                    if cancel.is_cancelled() {
                        let mut q = queue.lock();
                        q.done = true;
                        q.stack.clear();
                        wake.notify_all();
                        return;
                    }

                    let task = if let Some(t) = local_stack.pop() {
                        t
                    } else {
                        let mut q = queue.lock();
                        idle_workers.fetch_add(1, Ordering::Relaxed);
                        loop {
                            if cancel.is_cancelled() || q.done {
                                idle_workers.fetch_sub(1, Ordering::Relaxed);
                                q.done = true;
                                wake.notify_all();
                                return;
                            }
                            if let Some(t) = q.stack.pop() {
                                idle_workers.fetch_sub(1, Ordering::Relaxed);
                                q.active_workers += 1;
                                break t;
                            }
                            if q.active_workers == 0 {
                                idle_workers.fetch_sub(1, Ordering::Relaxed);
                                q.done = true;
                                wake.notify_all();
                                return;
                            }
                            wake.wait(&mut q);
                        }
                    };

                    let n_dirs = dirs_crawled.fetch_add(1, Ordering::Relaxed) + 1;
                    if let Some(t) = tracker {
                        t.items_scanned.fetch_add(1, Ordering::Relaxed);
                        t.record_path(&task.dir);
                        if n_dirs % 64 == 0 {
                            let pct = (20
                                + ((n_dirs.saturating_mul(38)) / n_dirs.saturating_add(40_000)))
                            .clamp(20, 58) as u8;
                            t.set_stage(
                                format!("Поиск пакетов по дискам ({} папок)...", n_dirs),
                                pct,
                            );
                        }
                    }

                    children.clear();
                    let mut has_package_json = false;
                    let mut has_cargo_toml = false;
                    let mut dir_entries: Vec<(String, PathBuf)> = Vec::new();

                    #[cfg(target_os = "windows")]
                    {
                        let listing = crate::shared::paths::to_extended_path(&task.dir);
                        let _ = freemydisk_platform::windows::win32_fast_scan::win32_list_dir(
                            &listing,
                            lf_ref,
                            |entry| {
                                let Some(name) = entry.name.to_str() else {
                                    return;
                                };
                                if entry.is_dir {
                                    if !entry.is_link() && !entry.is_reparse {
                                        dir_entries.push((name.to_string(), task.dir.join(name)));
                                    }
                                } else if name.eq_ignore_ascii_case("package.json") {
                                    has_package_json = true;
                                } else if name.eq_ignore_ascii_case("Cargo.toml") {
                                    has_cargo_toml = true;
                                }
                            },
                        );
                    }

                    #[cfg(not(target_os = "windows"))]
                    if let Ok(rd) = std::fs::read_dir(&task.dir) {
                        for entry in rd.flatten() {
                            let Ok(ft) = entry.file_type() else { continue };
                            if ft.is_symlink() {
                                continue;
                            }
                            let Ok(name) = entry.file_name().into_string() else {
                                continue;
                            };
                            if ft.is_dir() {
                                dir_entries.push((name, entry.path()));
                            } else if name.eq_ignore_ascii_case("package.json") {
                                has_package_json = true;
                            } else if name.eq_ignore_ascii_case("Cargo.toml") {
                                has_cargo_toml = true;
                            }
                        }
                    }

                    for (name, sub_path) in dir_entries {
                        let lower = name.to_ascii_lowercase();
                        if lower == "node_modules" {
                            if has_package_json {
                                collect_node_modules_hits(&sub_path, &task.dir, &mut local_hits);
                            }
                            continue;
                        }
                        if lower == "target" && has_cargo_toml {
                            let crate_name = read_cargo_crate_name(&task.dir);
                            let key = format!("rust-target:{}", crate_name.to_ascii_lowercase());
                            local_hits.push((
                                key,
                                RawHit {
                                    ecosystem: "Rust target/",
                                    display_name: format!("{} (target/)", crate_name),
                                    path: sub_path,
                                    project_root: Arc::from(task.dir.as_path()),
                                },
                            ));
                            continue;
                        }
                        if matches!(lower.as_str(), ".venv" | "venv")
                            && sub_path.join("pyvenv.cfg").is_file()
                        {
                            let proj = task
                                .dir
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| "python".to_string());
                            let key = format!("py-venv:{}", proj.to_ascii_lowercase());
                            local_hits.push((
                                key,
                                RawHit {
                                    ecosystem: "Python .venv",
                                    display_name: format!("{} ({})", proj, name),
                                    path: sub_path,
                                    project_root: Arc::from(task.dir.as_path()),
                                },
                            ));
                            continue;
                        }
                        if task.depth + 1 < max_depth && !is_skipped_pkg_crawl_dir(&lower) {
                            children.push(PkgCrawlTask {
                                dir: sub_path,
                                depth: task.depth + 1,
                            });
                        }
                    }

                    if !local_hits.is_empty() {
                        let mut map = hits_by_key.lock();
                        for (k, h) in local_hits.drain(..) {
                            map.entry(k).or_default().push(h);
                        }
                    }

                    if !children.is_empty() && idle_workers.load(Ordering::Relaxed) > 0 {
                        let mut q = queue.lock();
                        if q.stack.len() < 48 {
                            let share_n = (children.len() / 2).clamp(1, 16);
                            let split_at = children.len().saturating_sub(share_n);
                            q.stack.extend(children.drain(split_at..));
                            wake.notify_all();
                        }
                    }
                    local_stack.append(&mut children);

                    if local_stack.is_empty() {
                        let mut q = queue.lock();
                        q.active_workers = q.active_workers.saturating_sub(1);
                        if q.active_workers == 0 && q.stack.is_empty() {
                            q.done = true;
                            wake.notify_all();
                        }
                    }
                }
            });
        }
    });

    if cancel.is_cancelled() {
        return Vec::new();
    }

    let dup_candidates: Vec<(String, Vec<RawHit>)> = hits_by_key
        .into_inner()
        .into_iter()
        .filter(|(_, hits)| hits.len() >= 2)
        .filter_map(|(key, mut hits)| {
            let mut dirs = HashSet::new();
            let mut paths = HashSet::new();
            hits.retain(|hit| {
                let Ok(path) = dunce::canonicalize(&hit.path) else {
                    return false;
                };
                paths.insert(path)
                    && directory_id(&hit.path, platform).is_some_and(|id| dirs.insert(id))
            });
            hits.sort_by(|a, b| a.path.cmp(&b.path));
            (hits.len() >= 2).then_some((key, hits))
        })
        .collect();

    let total_groups = dup_candidates.len();
    if total_groups == 0 {
        return Vec::new();
    }

    if let Some(t) = tracker {
        t.set_stage(
            format!(
                "Оценка {} групп дублей и жёстких ссылок NTFS...",
                total_groups
            ),
            60,
        );
    }

    let pending = Mutex::new(dup_candidates.into_iter());
    let done_groups = AtomicUsize::new(0);
    let out_groups: Mutex<Vec<DuplicatePackageGroup>> = Mutex::new(Vec::new());

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let pending = &pending;
            let done_groups = &done_groups;
            let out_groups = &out_groups;

            scope.spawn(move || loop {
                if cancel.is_cancelled() {
                    return;
                }
                let Some((key, mut raw_hits)) = pending.lock().next() else {
                    return;
                };
                let ecosystem = raw_hits[0].ecosystem;
                let display_name = std::mem::take(&mut raw_hits[0].display_name);

                let mut drives = HashSet::new();
                let need_hardlink_check = raw_hits
                    .iter()
                    .any(|h| !drives.insert(drive_label(&h.path)));

                let mut seen_physical: HashSet<(u64, u64)> = HashSet::new();
                let mut copies: Vec<PackageCopy> = Vec::with_capacity(raw_hits.len());

                for hit in raw_hits {
                    if cancel.is_cancelled() {
                        return;
                    }
                    if let Some(t) = tracker {
                        t.record_path(&hit.path);
                    }
                    let (logical_bytes, identities) = measure_dir_smart(
                        &hit.path,
                        platform,
                        need_hardlink_check,
                        cancel,
                        tracker.map(|t| &t.items_scanned),
                    );

                    let (unique_physical, hardlink_shared) =
                        if !need_hardlink_check || identities.is_empty() {
                            (logical_bytes, false)
                        } else {
                            let mut unique_physical = 0u64;
                            let mut shared_count = 0usize;
                            for (id, len) in &identities {
                                if seen_physical.insert(*id) {
                                    unique_physical = unique_physical.saturating_add(*len);
                                } else {
                                    shared_count += 1;
                                }
                            }
                            let shared = shared_count == identities.len();
                            (unique_physical, shared)
                        };

                    copies.push(PackageCopy {
                        path: hit.path.to_string_lossy().to_string(),
                        project_root: hit.project_root.to_string_lossy().to_string(),
                        drive: drive_label(&hit.path),
                        logical_bytes,
                        unique_physical_bytes: unique_physical,
                        hardlink_shared,
                    });
                }

                let total_physical: u64 = copies.iter().map(|c| c.unique_physical_bytes).sum();
                let kept_physical = copies.first().map(|c| c.unique_physical_bytes).unwrap_or(0);
                let reclaimable_bytes = total_physical.saturating_sub(kept_physical);
                let max_logical = copies.iter().map(|c| c.logical_bytes).max().unwrap_or(0);
                if max_logical >= min_pkg_bytes || reclaimable_bytes >= min_pkg_bytes {
                    let all_hardlinked =
                        reclaimable_bytes == 0 && copies.iter().skip(1).all(|c| c.hardlink_shared);
                    if let Some(t) = tracker {
                        t.bytes_found
                            .fetch_add(reclaimable_bytes, Ordering::Relaxed);
                    }
                    out_groups.lock().push(DuplicatePackageGroup {
                        key,
                        ecosystem: ecosystem.to_string(),
                        display_name,
                        copies,
                        reclaimable_bytes,
                        all_hardlinked,
                    });
                }

                let done = done_groups.fetch_add(1, Ordering::Relaxed) + 1;
                if let Some(t) = tracker {
                    let pct = (60 + ((done * 37) / total_groups)).clamp(60, 97) as u8;
                    t.set_stage(
                        format!("Оценка дублей пакетов ({}/{})...", done, total_groups),
                        pct,
                    );
                }
            });
        }
    });

    let mut groups = out_groups.into_inner();
    groups.sort_by(|a, b| {
        b.reclaimable_bytes
            .cmp(&a.reclaimable_bytes)
            .then_with(|| a.display_name.cmp(&b.display_name))
    });
    // Cap returned groups to top 150 heaviest so UI stays snappy.
    groups.truncate(150);
    groups
}

/// Full cross-drive scan combining Level 1 (Global Caches across profiles/drives)
/// and Level 2 (Project/Worktree duplicate packages with NTFS hardlink deduplication).
pub fn scan_package_duplicates(roots: &[PathBuf]) -> PackageDuplicateReport {
    scan_package_duplicates_with_progress(roots, &CancellationToken::new(), |_| {})
}

/// Streaming, cancellable version of [`scan_package_duplicates`] with 150 ms live progress ticks.
pub fn scan_package_duplicates_with_progress<F>(
    roots: &[PathBuf],
    cancel: &CancellationToken,
    mut on_progress: F,
) -> PackageDuplicateReport
where
    F: FnMut(PackageDuplicateProgress),
{
    let tracker = Arc::new(PkgScanState::new());
    let tracker_work = Arc::clone(&tracker);
    let tracker_tick = Arc::clone(&tracker);

    let report = run_with_ticks(
        move || {
            let platform = get_platform();
            let profiles = discover_user_profiles();
            let drive_roots: Vec<PathBuf> = platform
                .list_volumes()
                .unwrap_or_default()
                .into_iter()
                .filter(|v| !v.is_removable)
                .map(|v| PathBuf::from(v.mount_point))
                .collect();

            let scan_roots = if roots.is_empty() {
                drive_roots.as_slice()
            } else {
                roots
            };
            let (global_cache_groups, single_cache_groups) = scan_global_cache_duplicates_cancel(
                &profiles,
                &drive_roots,
                5 * 1024 * 1024,
                cancel,
                Some(&tracker_work),
            );
            let project_package_groups = if cancel.is_cancelled() {
                Vec::new()
            } else {
                scan_project_package_duplicates_parallel(
                    scan_roots,
                    &platform,
                    1024 * 1024,
                    5,
                    cancel,
                    Some(&tracker_work),
                )
            };

            let total_global_wasted_bytes =
                global_cache_groups.iter().map(|g| g.wasted_bytes).sum();
            let total_project_reclaimable_bytes = project_package_groups
                .iter()
                .map(|g| g.reclaimable_bytes)
                .sum();

            PackageDuplicateReport {
                eligible_paths: HashSet::new(),
                global_cache_groups,
                single_cache_groups,
                project_package_groups,
                total_global_wasted_bytes,
                total_project_reclaimable_bytes,
                scanned_roots: scan_roots
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect(),
            }
        },
        || {
            on_progress(tracker_tick.snapshot());
        },
    );

    on_progress(tracker.snapshot());
    report
}

#[derive(Clone)]
struct ScannedDirectory {
    path: PathBuf,
    canonical: PathBuf,
    id: (u64, u64),
}

impl ScannedDirectory {
    fn capture(path: &str, platform: &dyn PlatformFilesystem) -> Option<Self> {
        let path = PathBuf::from(path);
        let canonical = dunce::canonicalize(&path).ok()?;
        let id = directory_id(&path, platform)?;
        Some(Self {
            path,
            canonical,
            id,
        })
    }

    fn unchanged(&self, platform: &dyn PlatformFilesystem) -> bool {
        directory_id(&self.path, platform) == Some(self.id)
            && dunce::canonicalize(&self.path).is_ok_and(|p| p == self.canonical)
    }
}

#[derive(Default)]
pub struct PackageSelection(HashMap<PathBuf, (ScannedDirectory, ScannedDirectory)>);

impl PackageSelection {
    pub fn from_report(
        report: &mut PackageDuplicateReport,
        platform: &dyn PlatformFilesystem,
    ) -> Self {
        let mut selection = Self::default();
        for group in &report.global_cache_groups {
            if informational_cache(&group.tool_id, &group.instances) {
                continue;
            }
            selection.record(
                group
                    .instances
                    .iter()
                    .filter(|i| !i.is_junction)
                    .map(|i| i.path.as_str()),
                platform,
            );
        }
        for group in &report.project_package_groups {
            selection.record(
                group
                    .copies
                    .iter()
                    .filter(|i| !i.hardlink_shared)
                    .map(|i| i.path.as_str()),
                platform,
            );
        }
        report.eligible_paths = selection
            .0
            .keys()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        selection
    }

    fn record<'a>(
        &mut self,
        mut paths: impl Iterator<Item = &'a str>,
        platform: &dyn PlatformFilesystem,
    ) {
        let Some(keep) = paths
            .next()
            .and_then(|p| ScannedDirectory::capture(p, platform))
        else {
            return;
        };
        for path in paths {
            let Some(remove) = ScannedDirectory::capture(path, platform) else {
                continue;
            };
            if keep.id != remove.id
                && !keep.canonical.starts_with(&remove.canonical)
                && !remove.canonical.starts_with(&keep.canonical)
            {
                self.0.insert(path.into(), (keep.clone(), remove));
            }
        }
    }

    /// Moves validated duplicate package/cache folders safely to the OS Recycle Bin.
    pub fn clean_duplicate_package_paths(
        &mut self,
        paths: &[String],
        platform: &dyn PlatformFilesystem,
        journal: &crate::filesystem::journal::CrashRecoveryJournal,
        lock_dir: &Path,
        cancel: &CancellationToken,
    ) -> Result<PackageCleanResult, crate::shared::errors::CoreError> {
        use super::duplicates::{DuplicateDetector, DuplicateFolderEntry, DuplicateFolderGroup};
        use crate::cleanup::project_artifacts::git_safety;
        let mut groups = Vec::new();
        let mut result = PackageCleanResult::default();
        let keepers: Vec<_> = self.0.values().map(|(k, _)| k.canonical.clone()).collect();
        for raw in paths {
            let Some((keep, remove)) = self.0.remove(Path::new(raw)) else {
                result.errors.push(format!("Not in current scan: {raw}"));
                continue;
            };
            let repo = git_safety::inspect_repository(&remove.path);
            if !keep.unchanged(platform)
                || !remove.unchanged(platform)
                || keepers.iter().any(|k| k.starts_with(&remove.canonical))
                || remove.path.join(".git").exists()
                || repo.artifact_status(&remove.path) == git_safety::GitArtifactStatus::Tracked
                || git_safety::has_active_workspace_lock(&remove.path, &repo)
                || crate::cleanup::protected_paths::ProtectedPathRegistry::assert_safe_for_disposal(
                    &remove.path,
                )
                .is_err()
            {
                result
                    .errors
                    .push(format!("Changed, busy or protected: {raw}"));
                continue;
            }
            let directories = [keep.path, remove.path]
                .into_iter()
                .enumerate()
                .map(|(idx, path)| DuplicateFolderEntry {
                    path,
                    selected: idx == 1,
                    total_size_bytes: 0,
                    file_count: 0,
                })
                .collect();
            groups.push(DuplicateFolderGroup {
                group_id: raw.clone(),
                folder_hash: String::new(),
                directories,
                total_files: 0,
                folder_size_bytes: 0,
                potential_savings_bytes: 0,
            });
        }
        if !groups.is_empty() {
            let summary = DuplicateDetector::batch_trash_duplicate_folders(
                &groups, platform, journal, lock_dir, cancel,
            )?;
            result.cleaned_count = summary.successful_items;
            result.freed_bytes = summary.recycled_bytes;
            result.errors.extend(
                summary
                    .results
                    .into_iter()
                    .filter_map(|r| r.error.map(|e| format!("{}: {e}", r.path.display()))),
            );
        }
        result.skipped_count = paths.len().saturating_sub(result.cleaned_count);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_package_caches_are_visible_but_never_counted_as_reclaimable() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("profile");
        let drive = tmp.path().join("drive");
        let profiles = vec![("test".into(), home.to_owned())];
        for spec in GLOBAL_CACHE_SPECS.iter().filter(|s| {
            matches!(
                s.id,
                "yarn"
                    | "bun"
                    | "composer"
                    | "go_build"
                    | "go_modules"
                    | "dart"
                    | "maven"
                    | "gem"
                    | "ccache"
                    | "deno"
                    | "turbo"
                    | "nx"
            )
        }) {
            for dir in [
                home.join(spec.profile_rels[0]),
                drive.join(spec.drive_rels[0]),
            ] {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join("package.bin"), [1; 512]).unwrap();
            }
        }
        for dir in ["cache/npm", "cache/uv", "uv-cache"] {
            let path = drive.join(dir);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("example"), [2; 512]).unwrap();
        }
        let (groups, singles) = scan_global_cache_duplicates_cancel(
            &profiles,
            &[drive.to_owned(), drive],
            512,
            &CancellationToken::new(),
            None,
        );
        assert_eq!(groups.len(), 13);
        assert!(groups
            .iter()
            .all(|g| g.instances.len() == 2 && g.wasted_bytes == 0));
        assert_eq!(singles.len(), 1);
        assert_eq!(singles[0].tool_id, "npm");
        let mut report = PackageDuplicateReport {
            global_cache_groups: groups,
            single_cache_groups: singles,
            ..Default::default()
        };
        PackageSelection::from_report(&mut report, &get_platform());
        assert!(report.eligible_paths.is_empty());
    }

    #[test]
    fn detects_duplicated_global_caches_across_profiles_and_drives() {
        let tmp = tempfile::tempdir().unwrap();
        let p1 = tmp.path().join("UserMain");
        let p2 = tmp.path().join("Antigravity_acc1");
        let drive_g = tmp.path().join("DriveG");

        std::fs::create_dir_all(p1.join(".cargo")).unwrap();
        std::fs::create_dir_all(p2.join(".cargo")).unwrap();
        std::fs::create_dir_all(drive_g.join(".cargo")).unwrap();
        std::fs::write(p1.join(".cargo/a.crate"), vec![0u8; 4096]).unwrap();
        std::fs::write(p2.join(".cargo/b.crate"), vec![0u8; 2048]).unwrap();
        std::fs::write(drive_g.join(".cargo/c.crate"), vec![0u8; 1024]).unwrap();

        let profiles = vec![
            ("AlexZander".to_string(), p1),
            ("Antigravity/acc1".to_string(), p2),
        ];
        let groups = scan_global_cache_duplicates_in(&profiles, &[drive_g], 512);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].tool_id, "cargo");
        assert_eq!(groups[0].instances.len(), 3);
        // The profile contains user settings and tools as well as cache files.
        assert_eq!(groups[0].wasted_bytes, 0);
        let mut report = PackageDuplicateReport {
            global_cache_groups: groups,
            ..Default::default()
        };
        PackageSelection::from_report(&mut report, &get_platform());
        assert!(report.eligible_paths.is_empty());
    }

    #[test]
    fn detects_duplicate_node_modules_and_rust_targets_and_deduplicates_hardlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let proj_a = tmp.path().join("worktree-a");
        let proj_b = tmp.path().join("worktree-b");

        // 1. Real duplicated npm package (distinct physical files)
        let lodash_a = proj_a.join("node_modules/lodash");
        let lodash_b = proj_b.join("node_modules/lodash");
        std::fs::create_dir_all(&lodash_a).unwrap();
        std::fs::create_dir_all(&lodash_b).unwrap();
        std::fs::write(proj_a.join("package.json"), r#"{"name":"a"}"#).unwrap();
        std::fs::write(proj_b.join("package.json"), r#"{"name":"b"}"#).unwrap();
        std::fs::write(
            lodash_a.join("package.json"),
            r#"{"name":"lodash","version":"4.17.21"}"#,
        )
        .unwrap();
        std::fs::write(
            lodash_b.join("package.json"),
            r#"{"name":"lodash","version":"4.17.21"}"#,
        )
        .unwrap();
        std::fs::write(lodash_a.join("index.js"), vec![1u8; 8192]).unwrap();
        std::fs::write(lodash_b.join("index.js"), vec![1u8; 8192]).unwrap();

        // 2. Hardlinked npm package (like pnpm store hardlinks -> 0 reclaimable bytes!)
        let hl_a = proj_a.join("node_modules/zod");
        let hl_b = proj_b.join("node_modules/zod");
        std::fs::create_dir_all(&hl_a).unwrap();
        std::fs::create_dir_all(&hl_b).unwrap();
        std::fs::write(
            hl_a.join("package.json"),
            r#"{"name":"zod","version":"3.23.0"}"#,
        )
        .unwrap();
        std::fs::write(hl_a.join("lib.js"), vec![2u8; 8192]).unwrap();
        std::fs::hard_link(hl_a.join("package.json"), hl_b.join("package.json")).unwrap();
        std::fs::hard_link(hl_a.join("lib.js"), hl_b.join("lib.js")).unwrap();

        // 3. Duplicate Rust target/ across two worktrees of the same crate
        std::fs::write(
            proj_a.join("Cargo.toml"),
            "[package]\nname = \"demo-app\"\n",
        )
        .unwrap();
        std::fs::write(
            proj_b.join("Cargo.toml"),
            "[package]\nname = \"demo-app\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(proj_a.join("target/debug")).unwrap();
        std::fs::create_dir_all(proj_b.join("target/debug")).unwrap();
        std::fs::write(proj_a.join("target/debug/app.exe"), vec![3u8; 16384]).unwrap();
        std::fs::write(proj_b.join("target/debug/app.exe"), vec![3u8; 16384]).unwrap();

        let platform = get_platform();
        let groups =
            scan_project_package_duplicates_in(&[tmp.path().to_path_buf()], &platform, 1024, 5);

        let lodash = groups
            .iter()
            .find(|g| g.display_name == "lodash@4.17.21")
            .unwrap();
        assert!(lodash.reclaimable_bytes >= 8192);
        assert!(!lodash.all_hardlinked);

        let zod = groups
            .iter()
            .find(|g| g.display_name == "zod@3.23.0")
            .unwrap();
        assert_eq!(
            zod.reclaimable_bytes, 0,
            "hardlinked copies must report 0 reclaimable bytes"
        );
        assert!(zod.all_hardlinked);

        let rust_target = groups
            .iter()
            .find(|g| g.ecosystem == "Rust target/")
            .unwrap();
        assert_eq!(rust_target.reclaimable_bytes, 16384);
    }

    #[test]
    fn overlapping_roots_do_not_duplicate_a_single_target() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        std::fs::create_dir_all(project.join("target")).unwrap();
        std::fs::write(project.join("Cargo.toml"), "[package]\nname=\"only\"").unwrap();
        std::fs::write(project.join("target/only.bin"), "data").unwrap();
        let roots = [tmp.path().to_owned(), project.clone(), project];
        assert!(scan_project_package_duplicates_in(&roots, &get_platform(), 1, 5).is_empty());
    }

    #[test]
    fn thirteen_files_with_eight_shared_do_not_count_as_fully_linked() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        for path in [&a, &b] {
            std::fs::create_dir_all(path.join("node_modules/demo")).unwrap();
            std::fs::write(path.join("package.json"), "{}").unwrap();
            std::fs::write(
                path.join("node_modules/demo/package.json"),
                r#"{"name":"demo","version":"1.0.0"}"#,
            )
            .unwrap();
        }
        for i in 0..12 {
            let p = format!("node_modules/demo/{i}");
            std::fs::write(a.join(&p), vec![0; if i < 8 { 131072 } else { 65536 }]).unwrap();
            if i < 8 {
                std::fs::hard_link(a.join(&p), b.join(&p)).unwrap();
            } else {
                std::fs::write(b.join(&p), vec![0; 65536]).unwrap();
            }
        }
        let groups = scan_project_package_duplicates_in(&[a, b], &get_platform(), 1048576, 5);
        assert_eq!(groups[0].reclaimable_bytes, 262177);
        assert!(!groups[0].all_hardlinked);
    }

    #[test]
    fn rejects_unknown_replaced_and_last_package_copies() {
        let tmp = tempfile::tempdir().unwrap();
        let platform = get_platform();
        let journal =
            crate::filesystem::journal::CrashRecoveryJournal::open(&tmp.path().join("db")).unwrap();
        let keep = tmp.path().join("keep");
        let remove = tmp.path().join("remove");
        for p in [&keep, &remove] {
            std::fs::create_dir(p).unwrap();
        }
        let mut selection = PackageSelection::default();
        let paths = [keep.display().to_string(), remove.display().to_string()];
        selection.record(paths.iter().map(String::as_str), &platform);
        assert_eq!(selection.0.len(), 1);
        std::fs::rename(&remove, tmp.path().join("old")).unwrap();
        std::fs::create_dir(&remove).unwrap();
        let refused = selection
            .clean_duplicate_package_paths(
                &paths,
                &platform,
                &journal,
                tmp.path(),
                &CancellationToken::new(),
            )
            .unwrap();
        assert_eq!((refused.skipped_count, refused.cleaned_count), (2, 0));
        assert!(journal.list_recent_history(10).unwrap().is_empty());
        selection.record(paths.iter().map(String::as_str), &platform);
        std::fs::rename(&keep, tmp.path().join("gone")).unwrap();
        let refused = selection
            .clean_duplicate_package_paths(
                &paths[1..],
                &platform,
                &journal,
                tmp.path(),
                &CancellationToken::new(),
            )
            .unwrap();
        assert_eq!(refused.skipped_count, 1);
        assert!(remove.is_dir());
    }
}
