use super::{Finding, Kind, Signal};
use freemydisk_platform::RawRunningProcess;
use std::path::Path;

pub(super) fn directory(rel: &str) -> Option<Kind> {
    use Kind::*;
    let leaf = rel.rsplit('/').next()?;
    let (parent, _) = rel.rsplit_once('/').unwrap_or(("", rel));
    match rel {
        ".cargo/registry/cache" => return Some(CargoArchives),
        ".cargo/registry/src" => return Some(CargoSources),
        ".qoder/logs" | ".deepai-code/userdata/logs" | ".token-optimizer/logs" | ".claude/logs" => {
            return Some(Logs)
        }
        ".qoder/tmp" => return Some(QoderTemp),
        ".claude/projects"
        | ".claude/file-history"
        | ".codex/sessions"
        | "codex-home/sessions"
        | ".codex/archived_sessions"
        | "codex-home/archived_sessions"
        | ".local/share/opencode/snapshot"
        | ".qoder/projects"
        | ".qoder/file-history"
        | ".token-optimizer/projects"
        | ".zcode/cli/rollout"
        | ".zcode/cli/db" => return Some(History),
        "appdata/local/npm-cache/_cacache" | "appdata/roaming/npm-cache/_cacache" => {
            return Some(Npm)
        }
        "appdata/local/npm-cache/_npx"
        | "appdata/roaming/npm/node_modules"
        | ".cache/codex-runtimes"
        | ".cache/opencode/npm"
        | ".zcode/preinstalled-tools"
        | ".codex/packages"
        | "codex-home/packages" => return Some(Tools),
        "appdata/local/pnpm-cache" => return Some(Pnpm),
        "appdata/local/uv/cache" => return Some(Uv),
        "appdata/local/pip/cache" => return Some(Pip),
        "appdata/local/nvidia/dxcache"
        | "appdata/locallow/nvidia/dxcache"
        | "appdata/local/nvidia/glcache"
        | "appdata/roaming/nvidia/computecache"
        | "appdata/local/nvidia/computecache"
        | "appdata/local/d3dscache" => return Some(Shaders),
        "appdata/local/android/sdk/emulator" | "appdata/local/android/sdk/sources" => {
            return Some(AndroidTool)
        }
        _ => {}
    }
    if parent == ".rustup/toolchains" {
        return Some(Rust);
    }
    if parent == "appdata/local/nvm"
        && leaf.starts_with('v')
        && leaf[1..].split('.').all(|v| v.parse::<u32>().is_ok())
    {
        return Some(Node);
    }
    if parent == "appdata/local/uchitopiadot" && leaf.starts_with("shift-") {
        return Some(Logs);
    }
    if rel.starts_with("appdata/local/android/sdk/system-images/") && rel.split('/').count() == 8 {
        return Some(AndroidImage);
    }
    let app = [
        "appdata/local/",
        "appdata/roaming/",
        ".claude-accounts/",
        ".deepai-code/userdata/server-browser/",
    ]
    .iter()
    .any(|prefix| rel.starts_with(prefix));
    if !app
        || [
            "/extensions/",
            "/node_modules/",
            "/plugins/",
            "/storage/ext/",
            "/microsoft/",
            "/programs/",
            "/resources/",
            "/packages/",
        ]
        .iter()
        .any(|s| rel.contains(s))
    {
        return None;
    }
    if rel.ends_with("/cache/cache_data")
        || matches!(
            leaf,
            "code cache"
                | "gpucache"
                | "dawngraphitecache"
                | "dawnwebgpucache"
                | "shadercache"
                | "grshadercache"
                | "graphitedawncache"
                | "dawncache"
        )
    {
        return Some(WebCache);
    }
    None
}

pub(super) fn file(parent: &str, name: &str) -> Option<Kind> {
    if name.eq_ignore_ascii_case("installer.exe")
        && parent.starts_with("appdata/local/")
        && parent.ends_with("-updater")
        && parent.split('/').count() == 3
    {
        return Some(Kind::Installer);
    }
    let extension = name.rsplit_once('.')?.1.to_ascii_lowercase();
    if matches!(extension.as_str(), "vhdx" | "vhd") && parent.starts_with("appdata/local/docker/") {
        return Some(Kind::Docker);
    }
    if matches!(extension.as_str(), "db" | "sqlite" | "sqlite3")
        && matches!(
            parent,
            ".deepai-code/userdata" | ".local/share/opencode" | "codex-home" | ".codex"
        )
    {
        return Some(Kind::Database);
    }
    None
}

pub(super) fn process_names(procs: &[RawRunningProcess]) -> Vec<String> {
    let mut names: Vec<_> = procs
        .iter()
        .map(|p| {
            p.name
                .to_ascii_lowercase()
                .trim_end_matches(".exe")
                .to_owned()
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

fn owners(kind: Kind, path: &str) -> &'static [&'static str] {
    match kind {
        Kind::Rust | Kind::CargoArchives | Kind::CargoSources => &[
            "rustup",
            "cargo",
            "rustc",
            "rust-analyzer",
            "rustdoc",
            "clippy-driver",
        ],
        Kind::Node | Kind::Npm | Kind::Pnpm => &["node", "pnpm", "npm", "bun"],
        Kind::Pip | Kind::Uv => &["python", "pythonw", "pip", "uv"],
        Kind::Docker => &["docker", "docker desktop", "com.docker.backend", "vmmemwsl"],
        Kind::AndroidImage | Kind::AndroidTool => &[
            "studio64",
            "emulator",
            "adb",
            "qemu-system-x86_64",
            "qemu-system-aarch64",
        ],
        Kind::Shaders => &["blender", "unity", "unrealeditor", "comfyui", "python"],
        _ if path.contains("uchitopiadot") => &["dot", "node"],
        _ if path.contains("codex") => &["codex", "codex-cli"],
        _ if path.contains("opencode") => &["opencode", "opencode-cli"],
        _ if path.contains("claude") => &["claude", "claude-code"],
        _ if path.contains("zcode") => &["zcode", "zcode-app"],
        _ if path.contains("qoder") => &["qoder", "qodercli"],
        _ if path.contains("antigravity") => &["antigravity"],
        _ if path.contains("chrome") => &["chrome"],
        _ if path.contains("yandex") => &["browser", "yandex"],
        _ if path.contains("deepai") => &["deepai-code-desktop", "deepai-code"],
        _ => &[],
    }
}

pub(super) fn activity(row: &mut Finding, procs: &[RawRunningProcess], names: &[String]) {
    let path = row
        .path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let root = path.clone() + "/";
    let executable = procs.iter().any(|p| {
        p.exe_path.as_ref().is_some_and(|exe| {
            let s = exe.replace('\\', "/").to_ascii_lowercase();
            s == path || s.starts_with(&root)
        })
    });
    if executable {
        row.signal(Signal::Running);
    }
    let update_app = row
        .path
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let app = update_app.trim_end_matches("-updater");
    let related = owners(row.kind, &path);
    if names.iter().any(|name| {
        related.contains(&name.as_str()) || (row.kind == Kind::Installer && name == app)
    }) {
        row.signal(Signal::RelatedProcess);
    }
    if row.kind == Kind::Installer
        && row.path.parent().is_some_and(|p| {
            ["pending", "attempts"]
                .iter()
                .any(|s| p.join(s).try_exists().unwrap_or(true))
        })
    {
        row.signal(Signal::UpdateState);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn avoids_broad_matches_and_pending_updates() {
        assert_eq!(
            directory("appdata/roaming/codex/web/cache/cache_data"),
            Some(Kind::WebCache)
        );
        assert_eq!(directory("appdata/local/nvm/v22.11.0"), Some(Kind::Node));
        assert_eq!(
            directory("appdata/local/android/sdk/system-images/android-36.1/google_apis/x86_64"),
            Some(Kind::AndroidImage)
        );
        assert_eq!(directory("documents/repo/code cache"), None);
        assert_eq!(directory("appdata/local/programs/client/code cache"), None);
        assert_eq!(directory("appdata/roaming/claude/indexeddb"), None);
        assert_eq!(
            file("appdata/local/x-updater", "installer.exe"),
            Some(Kind::Installer)
        );
        assert_eq!(
            file("appdata/local/x-updater/pending", "installer.exe"),
            None
        );
        assert_eq!(file("appdata/local/x-updater", "current.blockmap"), None);
        assert_eq!(file("downloads", "installer.exe"), None);
    }
}
