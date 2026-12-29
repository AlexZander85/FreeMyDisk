# DiskSpace (Windows Rust Disk Cleaner & Developer Storage Optimizer)

Нативная утилита для Windows 10/11 (Rust + Tauri 2 + React 19 + Tailwind 4) для безопасной очистки диска `C:`, рабочих дисков `D:`/`G:`, артефактов сборок AI-агентов, системных кэшей и междисковых дублей пакетов. Полная русская локализация (`ru` по умолчанию).

## Основные возможности

- **Безопасная очистка артефактов проектов и Git worktree:**
  - Встроенный бинарный парсер `.git/index` (v2/v3/v4) + `.gitignore` + поддержка linked worktree (`gitdir:` / `commondir`).
  - 7 тиров безопасности (`junk` → `cold` → `idle` → `warm` → `hot` → `review` → `protected`), проверка сигнатуры `CACHEDIR.TAG`, защита активных блокировок (`.git/index.lock`, `.cargo-lock`), резервное копирование `.env*` перед очисткой worktree.
- **Глубокая очистка диска `C:`:**
  - Очистка `WinSxS` и `Windows.old` через нативные Windows COM-обработчики (`IEmptyVolumeCache` / `IEmptyVolumeCache2`) с верификацией освобождённых байт и фоллбэком на `DISM /Online /Cleanup-Image /StartComponentCleanup`.
  - Создание штатной точки восстановления Windows через `SRSetRestorePointW`.
  - Сканер и безопасное удаление устаревших сторонних драйверов (`DriverStore` через `pnputil /delete-driver`, никогда не передаёт `/force`, всегда сохраняет новейшую и активную версию).
  - Детектор осиротевших и устаревших версий IDE (JetBrains, Cursor, Windsurf, VSCodium).
  - Динамический сканер старых версий Squirrel-приложений (`%LOCALAPPDATA%\<App>\app-*` рядом с `Update.exe`, всегда сохраняя последнюю) + правила `SquirrelTemp`, `Crashpad`, шейдеры GPU (`D3DSCache`, `NVIDIA\DXCache/GLCache/ComputeCache`, `AMD`, `Intel`), расширенные кэши Chromium/Electron (`GPUCache`, `DawnCache`, `DawnGraphiteCache`, `DawnWebGPUCache`, `Code Cache`, `Cache_Data`).
- **Перенос тяжёлых кэшей с `C:` на `D:`/`G:` через NTFS Junction + перенос WSL2:**
  - Атомарная проверка блокировки (переименование) → копирование без следования ссылкам → сверка файлов и байт → создание NTFS Junction (`mklink /J`) → удаление исходника (полный откат при любой ошибке). Поддерживаются `.cargo`, `.rustup`, `pnpm\store`, `npm-cache`, `uv`, `pip`, `ms-playwright`, `.nuget`, `.gradle`, `.ollama`, `.cache\huggingface`, `Android\Sdk`, а также `AntigravityProfiles\*`.
  - Штатный перенос дистрибутивов WSL2 (`wsl --manage <name> --move <dest>`) и сжатие `.vhdx`.
- **Междисковый поиск дублей пакетов и кэшей (`C:` ↔ `D:` ↔ `G:`):**
  - Уровень 1: дубли глобальных кэшей между основным профилем, `AntigravityProfiles\*` и дисками `D:`/`G:`.
  - Уровень 2: дубли пакетов `node_modules` (`name@version`), сборок Rust `target/` и Python `.venv` с честной дедупликацией NTFS hardlinks по `(device_id, file_index)`.
- **Оптимизация Windows и отзывчивость разработчика (с Undo):**
  - **«Отзывчивость и RAM»:** живой индикатор Memory Pressure (`K32GetPerformanceInfo` + PDH `Pages Input/sec`), безопасный сброс рабочих наборов RAM (`K32EmptyWorkingSet` только для процессов текущего пользователя/сеанса с исключением активного окна), сброс страничного кэша WSL2 и обратимые твики с журналом отката Undo (`.wslconfig` `autoMemoryReclaim=dropCache` + `sparseVhd=true`, `files.watcherExclude`/`search.exclude`/`maxTsServerMemory: 4096` для VS Code/Cursor/Windsurf/VSCodium, схема питания, анимации окон, прозрачность).
  - **«Службы, сироты и порты»:** охотник за «сиротами» AI-агентов/MCP/LSP/dev (умерший или переиспользованный родительский PID), менеджер TCP-портов разработки (`GetExtendedTcpTable` IPv4+IPv6) и управление фоновыми службами Windows с жёсткой защитой критических служб на бэкенде.
  - **«Ускорение загрузки Windows»:** диагностика замедлителей старта из журнала `Diagnostics-Performance` (Event ID 100–109), детектор битых записей автозагрузки, управление задачами Microsoft Store (MSIX), отложенный запуск через Планировщик `\DiskSpace\` (без фоновых демонов), сторонние задачи планировщика и перевод сторонних служб в `Delayed Start` с журналом Undo.
  - **«Реестр, безопасность и здоровье дисков»:** консервативная чистка реестра (только осиротевшие не-MSI `Uninstall`, `App Paths` и `SharedDLLs` вне `C:\Windows` с обязательным `reg.exe export`), 31 проверка безопасности Windows с журналом Undo (`current == applied`) и диагностика здоровья SSD/HDD (SMART/NVMe Wear, температура, ошибки, `FSCTL_IS_VOLUME_DIRTY`).

## Центр рекомендаций

Откройте «Глубокая очистка → Рекомендации → Проверить Windows». [Центр рекомендаций](docs/windows-recommendations.md) показывает причины риска, системные оценки Windows и данные последних проверок дисков и профилей. Проверка работает в режиме чтения. Если права ограничены, недоступные показатели отмечены отдельно.

## Профили и агенты

Откройте **Глубокая очистка → Профили и агенты → Проверить профили**. При необходимости укажите папки проектов через точку с запятой, например `D:\Projects; G:\work`. Раздел работает в режиме просмотра. В нём нет команды удаления или завершения процессов.

- Выберите период 14, 21, 30, 60 или 90 дней. Аудит учитывает самую позднюю дату создания или изменения файлов. Старый архив мог появиться на диске сегодня. Дата записи не показывает последнее чтение.
- Вкладка «На проверку» отличает старые даты от периода без изменений между замерами. Чтобы увидеть рост журналов, повторите аудит после рабочей смены. Для наблюдения за две недели нужен исходный замер и повторный через две недели. Между запусками программа не отслеживает события.
- Вкладка «Среды» показывает версии Node.js и Rust, образы Android SDK, Docker и инструменты. Подробности о проверках и ограничениях приведены в [описании аудита](docs/profile-audit.md).

## Куда уходит место

Для [сравнения по дням](docs/drive-trends.md) нажмите «Все несъёмные диски». Повторите проверку после рабочей смены. Фильтр «Разработка» позволяет искать инструмент по названию, например Rust, Python или Android. Динамика занятого места берётся из показаний ОС. Размеры отдельных папок могут пересекаться.

В «Глубокой очистке» откройте «Куда уходит место». Для быстрой проверки укажите папку, например `G:\uch-wt`, или выберите диск. Полный проход всех несъёмных томов идёт последовательно. Откройте фильтр Git worktree, выберите период без изменений и нажмите «Сверить с индексом Git». Сверка по именам, времени и размеру показывает возможные расхождения. Отдельная проверка Git показывает подготовленные изменения, наличие коммитов вне известных удалённых веток и вхождение HEAD в историю основной ветки. Доступность этих сведений зависит от локальных ссылок и версии Git. Содержимое рабочих файлов может отличаться даже при совпадении размера и времени.

«Проверить артефакты» запускает отдельный поиск внутри проекта. Деревья Git целиком из обзора не удаляются. «Оценка очистки Windows» запрашивает объёмы у системных обработчиков. Если прав недостаточно, интерфейс показывает это отдельно. Общая занятость берётся у Windows, суммы файлов и папок могут пересекаться.

## Поиск временных файлов разработки

В «Глубокой очистке» откройте «Артефакты проектов и Git Worktree». Выберите диск или введите путь к папке. Для мелких кэшей установите порог 1 КБ. По умолчанию он составляет 5 МБ на один артефакт. Один проект может попасть сразу в несколько фильтров. Папка зависимостей и кэш внутри неё учитываются один раз.

Сканер загружает 45 правил проектов. Дополнительные маркеры и каталоги перечислены в таблице. Учитываются существующие каталоги по указанным путям, пользовательские пути из конфигурационных файлов не вычисляются.

| Инструмент | Маркер проекта | Что ищет DiskSpace |
|---|---|---|
| [Deno](https://docs.deno.com/runtime/reference/deno_json/) | `deno.json`, `deno.jsonc`, `deno.lock` | `node_modules` |
| [Yarn](https://yarnpkg.com/configuration/yarnrc) | `yarn.lock`, `.yarnrc.yml` | `.yarn/cache` с ручной проверкой |
| [Nx](https://nx.dev/docs/reference/nx/migrations) | `nx.json` | `.nx/cache` |
| [Nox](https://nox.thea.codes/en/stable/usage.html) | `noxfile.py` | `.nox` |
| [pytest](https://docs.pytest.org/en/stable/reference/customize.html) | `pytest.ini`, `.pytest.ini`, `pytest.toml`, `.pytest.toml` | `.pytest_cache` |
| [Ruff](https://docs.astral.sh/ruff/settings/) | `ruff.toml`, `.ruff.toml` | `.ruff_cache` |
| [Elm](https://github.com/elm/compiler/blob/main/installers/mac/README.md) | `elm.json` | `elm-stuff` |
| [Gleam](https://gleamdoc.hexdocs.pm/) | `gleam.toml` | `build/packages` |
| [Zig](https://ziglang.org/intro/build-system/) | `build.zig` | `.zig-cache`, `zig-cache`, `zig-out` |
| [.NET](https://learn.microsoft.com/en-us/dotnet/articles/core/project-sdk/overview) | в том числе `.fsproj` и `.vbproj` | `bin`, `obj`, `packages`, `.vs` |

В разделе дублей пакетов проверяются 22 типа глобальных кэшей и хранилищ. Порог составляет 5 МБ на каталог. В «Кэши в одном месте» видны пути и размеры одиночных экземпляров. Они исключены из очистки дублей. Совпадение типа кэша в двух профилях не гарантирует одинаковый состав. Новые типы глобальных кэшей доступны только для просмотра.

Команда `target\release\freemydisk-cli.exe artifacts --roots D:\Projects --min-size 1 --format json` возвращает отчёт. Параметр `--clean` ограничен автоматически выбранными объектами уровней `junk` и `cold`. Объекты, требующие проверки, можно выбрать вручную в приложении.

## Сборка и тесты

```powershell
# Frontend (Vitest + TypeScript + Vite)
pnpm install --frozen-lockfile
pnpm test
pnpm build

# Rust workspace (все 5 крейтов)
cargo test --workspace

# Сборка релизных хелперов (freemydisk-elevated + freemydisk-cli)
pnpm build:helpers
```

## Лицензия и атрибуция

Распространяется под лицензией **GPL-3.0-only** ([`LICENSE`](LICENSE)).

DiskSpace является независимым форком с модификациями на базе:
- [`fzihak/FreeMyDisk`](https://github.com/fzihak/FreeMyDisk) (GPL-3.0) — базовое ядро, анализатор диска, виртуализация, UI-каркас (имя и логотип FreeMyDisk не используются в соответствии с `TRADEMARK.md`).
- Отдельные модули и алгоритмы адаптированы с сохранением уведомлений об авторских правах из проектов с открытой лицензией MIT / GPL-3.0:
  - [`SSujitX/pc-toolkit-pro`](https://github.com/SSujitX/pc-toolkit-pro) (MIT) — COM `IEmptyVolumeCache2`, `SRSetRestorePointW`, консервативная чистка реестра с `reg export`, 31 проверка безопасности Windows с журналом Undo.
  - [`TriptoAfsin/dev-cleaner`](https://github.com/TriptoAfsin/dev-cleaner) (MIT) — локаленезависимый парсер `pnputil`, службы с защитой критических, «сироты» AI/dev, TCP-порты, Memory Pressure и обратимые твики отзывчивости (`.wslconfig`, JSONC IDE, питание, анимации).
  - [`ailazytech/disk-cleaner`](https://github.com/ailazytech/disk-cleaner) (MIT) — диагностика загрузки из Event Log, отложенный запуск через Task Scheduler, Store-задачи, сторонние задачи и Delayed Start служб.
  - [`harry0703/MangoDisk`](https://github.com/harry0703/MangoDisk) (GPL-3.0) — безопасный `EmptyWorkingSet` с проверкой SID/сеанса и защитой активного окна.
  - [`nickshui/Win-Top`](https://github.com/nickshui/Win-Top) (MIT — подтверждено автором) — диагностика здоровья SSD/NVMe.
  - [`morajabi/poo`](https://github.com/morajabi/poo) (MIT) — концепция 7 тиров безопасности и бэкап worktree.
  - [`PooryaShadfar/Windows-Disk-Sweep`](https://github.com/PooryaShadfar/Windows-Disk-Sweep) (MIT) — паттерн безопасного переноса каталогов через NTFS Junction и SMART-диагностика.
