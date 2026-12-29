use super::{excluded, Kind, Report, Signal};
use crate::shared::{errors::CoreError, progress::CancellationToken};
use freemydisk_platform::is_link_or_reparse_point;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

fn marker(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file()
        || excluded(&meta)
        || meta.len() > 128 * 1024
        || path.ancestors().skip(1).any(is_link_or_reparse_point)
    {
        return None;
    }
    let mut value = String::new();
    fs::File::open(path)
        .ok()?
        .take(128 * 1024 + 1)
        .read_to_string(&mut value)
        .ok()?;
    (value.len() <= 128 * 1024).then_some(value)
}

fn rust_matches(name: &str, pin: &str) -> bool {
    !pin.is_empty()
        && (name == pin
            || name
                .strip_prefix(pin)
                .is_some_and(|rest| rest.starts_with('-') || rest.starts_with('.')))
}

pub(crate) fn configured_rust(home: &Path, name: &str) -> Option<Signal> {
    let raw = marker(&home.join("settings.toml"))?;
    let settings = raw.parse::<toml::Value>().ok()?;
    let default = settings
        .get("default_toolchain")
        .and_then(toml::Value::as_str);
    if default.is_some_and(|d| rust_matches(name, d)) {
        return Some(Signal::DefaultTool);
    }
    if settings
        .get("overrides")
        .and_then(toml::Value::as_table)
        .is_some_and(|map| {
            map.values()
                .any(|v| v.as_str().is_some_and(|p| rust_matches(name, p)))
        })
    {
        return Some(Signal::ProjectPin);
    }
    None
}

fn node_matches(name: &str, pin: &str) -> bool {
    let name = name.trim_start_matches('v');
    let pin = pin.trim().trim_start_matches('v');
    !pin.is_empty() && (name == pin || name.strip_prefix(pin).is_some_and(|s| s.starts_with('.')))
}

pub(super) fn validate_root(root: &Path) -> Result<(), CoreError> {
    if !root.is_absolute()
        || (cfg!(windows) && root.to_string_lossy().starts_with(['\\', '/']))
        || root.components().any(|c| {
            c == std::path::Component::ParentDir
                || c.as_os_str().eq_ignore_ascii_case("AntigravityProxyBridge")
        })
        || root.ancestors().any(is_link_or_reparse_point)
        || !root.is_dir()
    {
        return Err(CoreError::Validation(
            "Choose an accessible local project directory without links".into(),
        ));
    }
    Ok(())
}

fn check_pins(
    root: &Path,
    report: &mut Report,
    cancel: &CancellationToken,
    progress: &mut impl FnMut(&Path, usize),
) -> Result<(), CoreError> {
    validate_root(root)?;
    let mut walk = walkdir::WalkDir::new(root)
        .max_depth(10)
        .follow_root_links(false)
        .follow_links(false)
        .into_iter();
    while let Some(result) = walk.next() {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let Ok(entry) = result else {
            report.pin_errors += 1;
            continue;
        };
        progress(entry.path(), entry.depth());
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if entry.file_type().is_dir() {
            if matches!(
                name.as_str(),
                ".git"
                    | "target"
                    | "node_modules"
                    | ".venv"
                    | "vendor"
                    | ".cache"
                    | "antigravityproxybridge"
            ) || entry.metadata().as_ref().map_or(true, excluded)
            {
                walk.skip_current_dir();
            }
            continue;
        }
        let kind = match name.as_str() {
            "rust-toolchain" | "rust-toolchain.toml" => Kind::Rust,
            ".nvmrc" | ".node-version" => Kind::Node,
            _ => continue,
        };
        let Some(data) = marker(entry.path()) else {
            report.pin_errors += 1;
            continue;
        };
        let value =
            if kind == Kind::Rust && (name.ends_with(".toml") || data.contains("[toolchain]")) {
                data.parse::<toml::Value>().ok().and_then(|v| {
                    v.get("toolchain")?
                        .get("channel")?
                        .as_str()
                        .map(str::to_owned)
                })
            } else {
                data.lines()
                    .map(str::trim)
                    .find(|l| !l.starts_with('#') && !l.is_empty())
                    .map(str::to_owned)
            };
        let Some(pin) = value else {
            report.pin_errors += 1;
            continue;
        };
        if kind == Kind::Node
            && !pin
                .trim_start_matches('v')
                .split('.')
                .all(|s| s.parse::<u32>().is_ok())
        {
            report.pin_errors += 1;
            continue;
        }
        report.manifests += 1;
        for row in report.items.iter_mut().filter(|r| r.kind == kind) {
            let version = row.path.file_name().unwrap_or_default().to_string_lossy();
            if (kind == Kind::Node && node_matches(&version, &pin))
                || (kind == Kind::Rust && rust_matches(&version, &pin))
            {
                row.signal(Signal::ProjectPin);
                if row.references.len() < 5 && !row.references.iter().any(|p| p == entry.path()) {
                    row.references.push(entry.path().to_owned());
                }
            }
        }
    }
    Ok(())
}

fn android_signals(profile: &Path, image: &Path) -> Vec<Signal> {
    let mut signals = Vec::new();
    let Some(api) = image
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
    else {
        return vec![Signal::SettingsUnknown];
    };
    let avd = profile.join(".android/avd");
    if avd.ancestors().any(is_link_or_reparse_point) {
        return vec![Signal::SettingsUnknown];
    }
    let Ok(list) = fs::read_dir(avd) else {
        return vec![Signal::SettingsUnknown];
    };
    for result in list {
        let Ok(entry) = result else {
            signals.push(Signal::SettingsUnknown);
            continue;
        };
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("ini"))
        {
            continue;
        }
        let Some(raw) = marker(&path) else {
            signals.push(Signal::SettingsUnknown);
            continue;
        };
        if !raw
            .lines()
            .any(|s| s.trim().strip_prefix("target=") == Some(api))
        {
            continue;
        }
        signals.push(Signal::AvdReference);
        let configured = raw
            .lines()
            .find_map(|line| line.trim().strip_prefix("path="));
        if !configured.is_some_and(|value| {
            let path = Path::new(value);
            path.is_absolute()
                && !value.starts_with("\\\\")
                && !path.ancestors().any(is_link_or_reparse_point)
                && path.is_dir()
        }) {
            signals.push(Signal::NoAvdPath);
        }
    }
    signals
}

#[derive(Debug, serde::Serialize)]
pub struct DockerBase {
    base: PathBuf,
    nearby_disk: Option<PathBuf>,
    bytes: Option<u64>,
}

#[cfg(windows)]
fn docker_bases() -> std::io::Result<Vec<DockerBase>> {
    use winreg::{
        enums::{HKEY_CURRENT_USER, KEY_READ},
        RegKey,
    };
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(r"Software\Microsoft\Windows\CurrentVersion\Lxss", KEY_READ)?;
    let mut out = Vec::new();
    for entry in key.enum_keys() {
        let sub = key.open_subkey_with_flags(entry?, KEY_READ)?;
        let name: String = sub.get_value("DistributionName")?;
        if !matches!(
            name.to_ascii_lowercase().as_str(),
            "docker-desktop" | "docker-desktop-data"
        ) {
            continue;
        }
        let raw: String = sub.get_value("BasePath")?;
        let base = dunce::simplified(Path::new(&raw)).to_owned();
        if validate_root(&base).is_ok() {
            out.push(docker_base(base));
        }
    }
    Ok(out)
}

#[cfg(any(test, windows))]
fn docker_base(base: PathBuf) -> DockerBase {
    // A sibling disk is a clue for manual verification, not proof of which image is mounted.
    let disk = base.parent().map(|p| p.join("disk/docker_data.vhdx"));
    let nearby_disk = disk.filter(|p| {
        base.ends_with("main")
            && !p.ancestors().any(is_link_or_reparse_point)
            && fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && !excluded(&m))
    });
    let bytes = nearby_disk
        .as_ref()
        .and_then(|p| fs::symlink_metadata(p).ok())
        .map(|m| m.len());
    DockerBase {
        base,
        nearby_disk,
        bytes,
    }
}

pub(super) fn annotate(
    report: &mut Report,
    home: &Path,
    projects: &[PathBuf],
    cancel: &CancellationToken,
    mut progress: impl FnMut(&Path, usize),
) -> Result<(), CoreError> {
    let node = std::env::var_os("NVM_SYMLINK").and_then(|dir| dunce::canonicalize(dir).ok());
    let rust = std::env::var("RUSTUP_TOOLCHAIN").ok();
    #[cfg(windows)]
    if report.items.iter().any(|r| r.kind == Kind::Docker) {
        match docker_bases() {
            Ok(bases) => report.docker_wsl = bases,
            Err(e) => log::debug!("Cannot inspect Docker WSL registration: {e}"),
        }
    }
    for row in &mut report.items {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let name = row
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        match row.kind {
            Kind::Rust => {
                if let Some(parent) = row.path.parent().and_then(Path::parent) {
                    if let Some(signal) = configured_rust(parent, &name) {
                        row.signal(signal);
                    } else if marker(&parent.join("settings.toml")).is_none() {
                        row.signal(Signal::SettingsUnknown);
                    }
                }
                if rust.as_ref().is_some_and(|p| rust_matches(&name, p)) {
                    row.signal(Signal::Environment);
                }
            }
            Kind::Node => {
                if node
                    .as_ref()
                    .is_some_and(|n| dunce::canonicalize(&row.path).is_ok_and(|p| p == *n))
                {
                    row.signal(Signal::DefaultTool);
                } else if node.is_none() {
                    row.signal(Signal::SettingsUnknown);
                }
                let modules = row.path.join("node_modules");
                if !is_link_or_reparse_point(&modules)
                    && fs::read_dir(modules).is_ok_and(|mut list| list.next().is_some())
                {
                    row.signal(Signal::HasPackages);
                }
            }
            Kind::AndroidImage => {
                let profile = if row.profile == "main" {
                    home.to_owned()
                } else {
                    home.join(&row.profile)
                };
                for signal in android_signals(&profile, &row.path) {
                    row.signal(signal);
                }
            }
            _ => {}
        }
    }
    let roots: Vec<PathBuf> = if !projects.is_empty() {
        projects.to_vec()
    } else {
        [
            "Projects",
            "source/repos",
            "dev",
            "code",
            "workspace",
            "git",
        ]
        .iter()
        .map(|s| home.join(s))
        .filter(|p| p.is_dir() && !is_link_or_reparse_point(p))
        .collect()
    };
    for root in roots {
        check_pins(&root, report, cancel, &mut progress)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn docker_disk_is_only_reported_next_to_registered_main() -> std::io::Result<()> {
        let d = tempfile::tempdir()?;
        fs::create_dir(d.path().join("disk"))?;
        fs::write(d.path().join("disk/docker_data.vhdx"), [1, 2])?;
        assert_eq!(docker_base(d.path().join("main")).bytes, Some(2));
        assert!(docker_base(d.path().join("unrelated"))
            .nearby_disk
            .is_none());
        Ok(())
    }
    #[test]
    fn version_matching_uses_boundaries() {
        assert!(node_matches("v22.11.0", "22"));
        assert!(!node_matches("v22.11.0", "2"));
        assert!(rust_matches("1.96.1-x86_64-pc-windows-msvc", "1.96.1"));
        assert!(!rust_matches("1.96.10-x86_64-pc-windows-msvc", "1.96.1"));
    }
}
