use super::ReviewEntry;
use freemydisk_platform::{get_platform, PlatformApplications};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(super) fn configured() -> Vec<(PathBuf, &'static str)> {
    [
        ("UV_CACHE_DIR", "python_cache"),
        ("PIP_CACHE_DIR", "python_cache"),
        ("CARGO_TARGET_DIR", "rust_target"),
        ("HF_HOME", "models"),
        ("OLLAMA_MODELS", "models"),
    ]
    .into_iter()
    .filter_map(|(name, tool)| {
        let path = PathBuf::from(std::env::var_os(name)?);
        path.is_absolute().then_some((path, tool))
    })
    .collect()
}

pub(super) fn configured_tool(
    path: &Path,
    settings: &[(PathBuf, &'static str)],
) -> Option<&'static str> {
    settings
        .iter()
        .find(|(dir, _)| {
            dir == path
                || (cfg!(windows)
                    && dir
                        .to_string_lossy()
                        .trim_end_matches(['/', '\\'])
                        .replace('/', "\\")
                        .eq_ignore_ascii_case(&path.to_string_lossy()))
        })
        .map(|(_, tool)| *tool)
}

pub(super) fn model(path: &Path, name: &str) -> bool {
    if [".gguf", ".safetensors", ".onnx", ".ggml"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
    {
        return true;
    }
    let digest = name.strip_prefix("sha256-").unwrap_or(name);
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let Some(dir) = path.parent().filter(|p| p.ends_with("blobs")) else {
        return false;
    };
    dir.ancestors()
        .any(|p| p.ends_with(".ollama") || p.ends_with("huggingface"))
}

pub(super) fn category(path: &Path, parent: &str, name: &str) -> Option<&'static str> {
    let grandparent = || {
        path.parent()?
            .parent()?
            .file_name()?
            .to_str()
            .map(str::to_ascii_lowercase)
    };
    Some(match (parent, name) {
        (_, "target") if path.parent()?.join("Cargo.toml").is_file() => "rust_target",
        ("debug" | "release", "incremental") if grandparent().as_deref() == Some("target") => {
            "rust_incremental"
        }
        (".cargo", "registry" | "git") => "cargo_cache",
        (_, "node_modules" | ".next" | ".turbo" | ".nuxt" | ".parcel-cache") => "node_build",
        ("pnpm", "store") | (".yarn" | "yarn", "cache") | ("install", "cache")
            if parent != "install" || grandparent().as_deref() == Some(".bun") =>
        {
            "node_cache"
        }
        (_, "npm-cache" | ".pnpm-store" | "pnpm-store" | "_cacache" | "_npx") => "node_cache",
        (_, ".venv" | ".nox" | ".tox") => "python_env",
        (_, "venv") if path.join("pyvenv.cfg").is_file() => "python_env",
        ("anaconda3" | "miniconda3" | ".conda" | "miniforge3", "envs" | "pkgs") => "conda",
        (".cache", "pip" | "uv" | "pypoetry")
        | ("pip" | "uv" | "pypoetry", "cache")
        | (_, "uv_cache" | "uv-cache") => "python_cache",
        ("ms-playwright", _)
            if ["chromium", "firefox", "webkit", "ffmpeg"]
                .iter()
                .any(|p| name.starts_with(p)) =>
        {
            "browser_build"
        }
        ("chrome" | "chrome-headless-shell" | "firefox", _)
            if grandparent().as_deref() == Some("puppeteer") =>
        {
            "browser_build"
        }
        (".gradle", "caches" | "wrapper") | (_, ".gradle") => "gradle",
        ("sdk", "ndk" | "system-images" | "emulator" | "build-tools")
            if grandparent().as_deref() == Some("android") =>
        {
            "android"
        }
        (".android", "avd") => "android",
        (".ollama" | ".lmstudio", "models") | ("huggingface", "hub" | "xet") => "models",
        ("hub", _)
            if name.starts_with("models--") && grandparent().as_deref() == Some("huggingface") =>
        {
            "model_repo"
        }
        (
            _,
            ".codex"
            | ".claude"
            | "codex-home"
            | ".gemini"
            | ".antigravity"
            | ".opencode"
            | ".zcode"
            | "codexprofiles"
            | "antigravityprofiles",
        ) => "ide_data",
        _ => return None,
    })
}

pub(super) fn tool(path: &Path) -> Option<&'static str> {
    let parent = path
        .parent()?
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    category(
        path,
        &parent.to_ascii_lowercase(),
        &path.file_name()?.to_str()?.to_ascii_lowercase(),
    )
}

pub(super) fn processes() -> Option<HashSet<String>> {
    let mut paths = HashSet::new();
    for exe in get_platform()
        .list_running_processes()
        .ok()?
        .into_iter()
        .filter_map(|p| p.exe_path)
    {
        for dir in PathBuf::from(exe).ancestors() {
            paths.insert(dir.to_string_lossy().to_lowercase());
        }
    }
    Some(paths)
}

pub(super) fn mark_activity(
    items: &mut [ReviewEntry],
    before: Option<HashSet<String>>,
    after: Option<HashSet<String>>,
) {
    for row in items {
        let key = row.path.to_string_lossy().to_lowercase();
        if [&before, &after]
            .into_iter()
            .flatten()
            .any(|set| set.contains(&key))
        {
            row.signals.push("running");
        } else if before.is_none() || after.is_none() {
            row.signals.push("process_unknown");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_categories() {
        let active = Path::new("caches").join("uv");
        let settings = [(active.clone(), "python_cache")];
        assert_eq!(configured_tool(&active, &settings), Some("python_cache"));
        assert_eq!(
            configured_tool(&active.with_file_name("uv-backup"), &settings),
            None
        );
        let digest = "a".repeat(64);
        assert!(model(
            Path::new(".ollama/models/blobs/file"),
            &format!("sha256-{digest}")
        ));
        assert!(!model(Path::new("repo/blobs/file"), &digest));
        for (path, kind) in [
            ("p/target/release/incremental", "rust_incremental"),
            ("p/.bun/install/cache", "node_cache"),
            ("p/.cache/uv", "python_cache"),
            ("p/miniconda3/envs", "conda"),
            ("p/ms-playwright/chromium-123", "browser_build"),
            ("p/puppeteer/chrome/win64-123", "browser_build"),
            ("p/Android/sdk/ndk", "android"),
            ("p/huggingface/hub/models--x", "model_repo"),
            ("p/.ollama/models", "models"),
            ("p/.codex", "ide_data"),
        ] {
            assert_eq!(tool(Path::new(path)), Some(kind), "{path}");
        }
        for path in [
            "p/models",
            "p/install/cache",
            "p/ms-playwright/.links",
            "p/hub/models--x",
            "p/chrome/mydata",
        ] {
            assert_eq!(tool(Path::new(path)), None, "{path}");
        }
    }
}
