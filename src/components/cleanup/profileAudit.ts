type Text = [string, string];
export const names = {
  web_cache: ["Кэш приложения", "Application cache"],
  shaders: ["Кэш графики", "Shader cache"], npm: ["npm · загрузки", "npm downloads"],
  pnpm: ["pnpm · метаданные", "pnpm metadata"], pip: ["pip", "pip"], uv: ["uv", "uv"],
  cargo_archives: ["Cargo · архивы", "Cargo archives"], cargo_sources: ["Cargo · исходники", "Cargo sources"],
  logs: ["Журналы", "Logs"], history: ["История работы", "Work history"], database: ["База данных", "Database"],
  tools: ["Рабочие инструменты", "Installed tools"], installer: ["Установщик обновления", "Update installer"],
  qoder_temp: ["Qoder · временные файлы", "Qoder temporary files"], android_image: ["Android · системный образ", "Android system image"],
  android_tool: ["Android SDK", "Android SDK"], rust: ["Rust", "Rust"], node: ["Node.js", "Node.js"],
  docker: ["Docker · виртуальный диск", "Docker virtual disk"],
} satisfies Record<string, Text>;
export type Kind = keyof typeof names;
export const signs = {
  running: ["Запущено из этой папки", "Running from this path"],
  related_process: ["Работает связанный инструмент", "Related tool running"],
  process_unknown: ["Не все процессы проверены", "Process check incomplete"],
  linked: ["Есть ссылки или облачные файлы", "Links or cloud entries"],
  incomplete: ["Неполный обход", "Incomplete scan"], lock: ["Есть файл блокировки", "Lock marker present"],
  update_state: ["Следы обновления", "Update state present"], future_time: ["Проверить часы", "Check system clock"],
  default_tool: ["Версия по умолчанию", "Default version"], environment: ["Задана в окружении", "Environment override"],
  project_pin: ["Закреплена в настройках или проекте", "Referenced by project or override"],
  has_packages: ["Есть глобальные пакеты", "Global packages installed"],
  avd_reference: ["Уровень API указан в AVD", "API referenced by an AVD"],
  no_avd_path: ["Путь AVD не подтверждён", "AVD path unverified"],
  settings_unknown: ["Настройки не подтверждены", "Settings unverified"],
  changed: ["Изменения с замера", "Changed since scan"], local_data: ["Локальные данные", "Local data"],
} satisfies Record<string, Text>;
export interface Finding {
  references?: string[];
  path: string; profile: string; kind: Kind; bytes: number; files: number;
  modified: number; created: number; older14: number; older21: number;
  previous_bytes: number | null; previous_at: number | null; stable_since: number;
  signals: (keyof typeof signs)[];
}
export interface ProfileAudit {
  docker_wsl?: { base: string; nearby_disk: string | null; bytes: number | null }[];
  captured_at: number;
  profiles: Record<string, { files: number; bytes: number; areas: Record<string, number> }>;
  items: Finding[];
  matches: {first: string; second: string; files: number; bytes: number}[];
  errors: number; skipped: number; comparison_limited: boolean; history_saved: boolean;
  manifests: number; pin_errors: number;
}

export const statusNames = {
  protected: ["Сохранить", "Keep"],
  active: ["Признаки активности", "Activity signals"],
  incomplete: ["Нужна проверка", "Unverified"],
  recent: ["Недавние файлы", "Recent files"],
  observe: ["Давно без записи", "Old timestamps"],
  stable: ["Без изменений по замерам", "Unchanged in scans"],
} satisfies Record<string, Text>;

export const daysSince = (now: number, stamp: number) => Math.max(0, Math.floor((now - stamp) / 86400));
export const inactive = (row: Finding, now: number) => daysSince(now, Math.max(row.created, row.modified));
export const delta = (row: Finding) => row.previous_bytes == null ? 0 : row.bytes - row.previous_bytes;
export const cacheKinds: Kind[] = ["web_cache","shaders","npm","pnpm","pip","uv","cargo_archives"];
export const tools: Kind[] = ["rust","node","android_image","android_tool","docker","tools","cargo_sources"];

export function auditStatus(row: Finding, now: number, days: number): keyof typeof statusNames {
  const has = (...flags: Finding["signals"]) => flags.some((flag) => row.signals.includes(flag));
  if (["history","database","docker","tools","cargo_sources"].includes(row.kind)
    || has("local_data","default_tool","project_pin","environment","avd_reference")) return "protected";
  if (has("running","related_process","lock","update_state","changed")) return "active";
  if (has("linked","incomplete","settings_unknown","process_unknown","future_time","no_avd_path")
    || !row.modified || !row.files) return "incomplete";
  if (inactive(row, now) < days) return "recent";
  return row.previous_at != null && daysSince(now,row.stable_since) >= days ? "stable" : "observe";
}

export function recommendation(row: Finding, ru: boolean) {
  const t = (r: string,e: string) => ru ? r : e;
  switch (row.kind) {
    case "rust": return t("Сверьте rustup show, rust-toolchain.toml и сборки других агентов. Даже одинаковые версии stable и 1.x могут иметь разные цели сборки. Управление через rustup.", "Check rustup show, project pins and other agents. Matching versions may have different targets. Manage through rustup.");
    case "node": return t("Проверьте nvm list, .nvmrc и глобальные CLI этой версии. Перенесите нужные инструменты до изменения состава версий через NVM.", "Check nvm list, .nvmrc and version-specific global CLIs before changing versions via NVM.");
    case "android_image": return t("Сверьте API и архитектуру с Device Manager. Отсутствующий путь AVD не доказывает ненужность образа. Управляйте пакетами через SDK Manager.", "Check API and architecture in Device Manager. A missing AVD path is inconclusive. Use SDK Manager.");
    case "android_tool": return t("Проверьте зависимые проекты и эмуляторы в Android Studio → SDK Manager.", "Review dependent projects and emulators in Android Studio → SDK Manager.");
    case "docker": return t("Образ может содержать уникальные тома. Проверьте путь в Docker Desktop и резервные копии. Не удаляйте VHDX вручную.", "Volumes may be unique. Check the disk location and backups in Docker Desktop. Keep the VHDX.");
    case "qoder_temp": return t("Проверьте скриншоты и результаты задач Qoder. Сначала сохраните нужные материалы в проекте.", "Check Qoder screenshots and task outputs. Save required files in the project first.");
    case "installer": return t("Проверьте завершение обновления и возможность отката. Не трогайте pending и current.blockmap.", "Verify completion and rollback options. Keep pending and current.blockmap.");
    case "logs": return t("Сопоставьте журналы с закрытыми задачами. Архивируйте завершённые смены, настройте ротацию у источника. Не трогайте открытые журналы.", "Check completed jobs, archive closed logs and configure rotation. Keep open logs.");
    case "shaders": return t("Закройте игры и вычислительные задачи. После очистки драйверу может потребоваться пересборка шейдеров.", "Close graphics and compute jobs first. Shaders may need rebuilding.");
    case "web_cache": return t("Используйте очистку кэша самого приложения после закрытия задач. Оставьте cookies, профили и IndexedDB.", "Use the app’s cache controls after jobs finish. Keep cookies, profiles and IndexedDB.");
    case "npm": return t("Сверьте npm config get cache в этом профиле. Учитывайте доступ к приватным пакетам и автономные сборки.", "Check npm config get cache for this profile, private packages and offline builds.");
    case "pnpm": case "uv": case "pip": case "cargo_archives":
      return t("Дождитесь завершения установок и проверьте повторную загрузку. Для обслуживания используйте менеджер пакетов.", "Wait for installations and verify downloads are available. Use the package manager.");
    case "tools": case "cargo_sources":
      return t("Среда исполнения или исходники сборок. Не очищайте каталог как обычный кэш.", "Runtime or build sources. Preserve this directory.");
    default: return t("Здесь может храниться история, состояние задач или база приложения. Для переноса нужен штатный экспорт.", "Work history, task state or application database. Use supported export tools.");
  }
}
