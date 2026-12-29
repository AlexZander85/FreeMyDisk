# DiskSpace · проверка анализатора дисков и рабочих деревьев

Исторический отчёт от 27 декабря 2026 года. Актуальное поведение описано в [руководстве по дискам](drive-trends.md) и [центре рекомендаций](windows-recommendations.md).

## Реализация и проверка

Установщик Windows x64 версии 1.0.3 собран командой `pnpm build:bundle`. Размер 8 973 686 байт. SHA-256 `D4A977464655D8CA19E66AE348E1E844D9AF29E6C050D92A7405259508485A45`. Цифровой подписи нет. Установку на рабочей машине не выполняли. Проверены ресурсы помощников, рабочий идентификатор и наличие обеих новых команд в release-приложении. В изолированном окне Tauri на синтетическом репозитории проверены выбор папки, ветка, сверка индекса и состояния обработчиков Windows.

Проверки запускаются из корня проекта с настроенными RUSTUP_HOME и CARGO_HOME.

```powershell
cargo build --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast
pnpm test --no-file-parallelism
$om='D:/ohmyrust/skills/ohmyrust/scripts/ohmyrust.mjs'
node $om audit --strict --cwd D:/diskspace --exclude research --json
node $om gate --strict --cwd D:/diskspace/src-tauri --timeout 900 --json
```

Прошли 301 тест Rust и 47 тестов Vitest, 13 длительных тестов в стандартном наборе отключены. Вместо полного повторного прогона этих 13 сценариев выполнены отдельные живые проверки на каталогах рабочих деревьев, QA и кэшей.

| ID | Наблюдение и место | Изменение и проверка |
|---|---|---|
| R01 | `project_artifacts/git_safety.rs:109` считал любой файл .git признаком worktree | Проверка связи в обе стороны, блокировки и незавершённые операции. Тесты `resolves_linked_worktree_gitdir_and_commondir` и `separate_git_dir_is_not_a_linked_worktree`. |
| R02 | `project_artifacts/scanner.rs:189` проверял репозиторий только на верхнем уровне удаляемой папки | Повторный обход перед формированием плана и отказ при вложенном Git, .env или ошибке чтения. Тест `fresh_nested_checkout_and_env_block_old_scan_results`. |
| R03 | `cleanup/protected_paths.rs:303` и `freemydisk-elevated/src/main.rs:269` допускали очистку Installer без доказательства ненужности патчей | Старый обработчик отказывает, правило выключено, добавлена защита каталогов резервирования и отката. Тесты `installer_patch_cache_is_never_purged` и `protected_paths_test`. |
| R04 | `storage/review.rs` и `SpaceReviewView.tsx` | Новый обзор с фильтрами и сверкой Git. Тесты `storage::review` и `SpaceReviewView.test.tsx`. Сводка папок ограничена 12 позициями, список находок — 2048 на сканирование. Счётчики показывают пропуски. |
| R05 | `windows/system/nvidia_locallow.toml` | Кэш LocalLow вынесен в отдельное правило без автовыбора. Выполнено реальное сканирование без очистки. |

Из локальных материалов изучены `research/poo/src/providers/git.rs` (активность и неотслеживаемые файлы), `research/poo/src/scan.rs` (риски вложенных деревьев), `research/devCleanup/crates/core/src/git.rs` (границы репозитория), `research/Windows-Disk-Sweep/src/Finders2.cs` (следы установки и отката) и `SystemTools.cs` (теневые копии). Использованы идеи классификации. Автоматическое снятие блокировок, удаление деревьев и теневых копий не переносились.
