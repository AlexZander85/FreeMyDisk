# DiskSpace — Project Directives

- **Repo:** `D:\diskspace` (independent GPL-3.0 fork of `fzihak/FreeMyDisk`, clean DiskSpace branding). Never touch `D:\uchitopia`. Reference clones stay read-only in `D:\diskspace\research\` (gitignored).
- **Build / Test Commands:**
  - Rust (ALWAYS set env because Antigravity profile overrides `USERPROFILE`):
    `$env:RUSTUP_HOME="$HOME\.rustup"; $env:CARGO_HOME="$HOME\.cargo"; cargo test --workspace`
  - Frontend: `pnpm test && pnpm build`
  - Helpers: `pnpm build:helpers`
  - Git network ops: `& "C:\Program Files\Git\cmd\git.exe"` with `$env:HTTPS_PROXY=''; $env:HTTP_PROXY=''`.
- **Confirmed Donor Licenses:** `FreeMyDisk` (GPL-3.0), `MangoDisk` (GPL-3.0), `pc-toolkit-pro` (MIT), `dev-cleaner` (MIT), `poo` (MIT), `Windows-Disk-Sweep` (MIT), `ailazytech/disk-cleaner` (MIT), `Deox` (MIT), `m-de-graaff/pc-cleaner` (MIT — author confirmed), `nickshui/Win-Top` (MIT — author confirmed), `Zyro-Optimizer` (Apache-2.0 — avoid Defender/unsafe tweaks).
- **Milestones Completed:** M1–M4 (base + 100% RU localization), M5 (Git worktree safety + 7 tiers + CACHEDIR.TAG + `.env` backup), M6 (COM WinSxS/Windows.old + `SRSetRestorePointW` + `pnputil` drivers + IDE orphans + Squirrel + C: rules), M7 (NTFS Junction cache relocation + WSL2 `--move`), M8 (Cross-drive package & cache duplicates + hardlink dedup + fork polish), M9 (Windows Optimizer & Care: services + AI/MCP/LSP orphans + TCP ports, Memory Pressure + safe `EmptyWorkingSet` + `.wslconfig`/IDE/power/animations/transparency w/ Undo, Boot Speed-Up + Delayed Startup + Store/sched tasks/Delayed services, conservative Registry Cleaner w/ `reg export` + 31 Security Hardening checks w/ Undo + SMART/NVMe Drive Health).
- **Next Planned:** Live app launch (`pnpm tauri dev`) or production Windows installer build (`pnpm tauri build`).

## KNOWN PITFALLS
1. **`rustup could not choose a version of rustc`**: isolated `AntigravityProfiles\acc1` hides `.rustup`/`.cargo` → always set `$env:RUSTUP_HOME="$HOME\.rustup"; $env:CARGO_HOME="$HOME\.cargo"`.
2. **`cmd.exe /c mklink /J` quoting in Rust**: passing `"mklink /J \"a\" \"b\""` as one arg causes Win32 CRT `\"` escaping → pass separate args `.args(["/d", "/c", "mklink", "/J"]).arg(link).arg(target)`.
3. **`windows = "0.61"` `#[implement]` macro**: requires explicit `windows-core = "0.61"` in `Cargo.toml` (not `implement` feature on `windows`).
4. **Upstream Vitest English assertions**: `getDefaultLocale()` in `src/i18n/index.ts` returns `"en"` under `MODE === "test"` and `"ru"` in app runtime; `src/test/i18n-ru.test.ts` guards 100% EN/RU key & placeholder parity.
5. **`BUILTIN_TOMLS` sync test**: every `.toml` under `rules/filesystem/` MUST be listed in `BUILTIN_TOMLS` in `rule_engine.rs` or `every_rule_file_is_shipped` fails.
