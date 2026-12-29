import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { useI18nStore } from "@/i18n";
import { useScanOperation } from "@/hooks/useScanOperation";
import { Badge, Card, FilterTabs, ProgressBar, SectionTitle } from "@/components/ui";
import { LiveScanProgressWidget } from "@/components/shared/LiveScanProgressWidget";
import { WinUIButton } from "@/components/winui/WinUIButton";
import { ProjectArtifactsView } from "./ProjectArtifactsView";
import { DriveTrends, type Trends } from "./DriveTrends";

type Drive = { mount_point: string; total_bytes: number; available_bytes: number; is_removable: boolean };
type Item = {
  path: string; kind: string; bytes: number; inactive_days: number;
  build_bytes: number; branch: string | null; signals: string[];
};
export type Review = {
  trends?: Trends | null;
  root: string; logical_bytes: number; files: number; unreadable: number; skipped_links: number;
  largest: Item[]; items: Item[]; omitted: number;
};
type Facts = { staged: boolean | null; merged: boolean | null; local_only: number | null; base: string | null };
type Check = { changed: number; unlisted: number; absent: number; skipped: number; locked: boolean; branch_facts?: Facts | null };
type Estimate = { handler_name: string; status: string; bytes: number; needs_admin: boolean };

const windows = ["components", "installer", "updates", "system_temp", "dumps", "bin", "previous", "setup", "shaders", "paging"];
const labels: Record<string, [string, string]> = {
  configured: ["Путь задан в окружении", "Configured in environment"],
  dev: ["Среда разработки", "Development tools"], running: ["Запущен процесс из папки", "Running executable in folder"],
  compressed: ["Есть сжатые файлы NTFS", "Includes NTFS compressed files"], model_file: ["Веса модели", "Model weights"],
  process_unknown: ["Процессы проверены не полностью", "Incomplete process check"],
  rust_target: ["Сборка Rust", "Rust build"], rust_incremental: ["Rust · промежуточные файлы", "Rust incremental"],
  cargo_cache: ["Кэш Cargo", "Cargo cache"], node_build: ["Node.js · зависимости и сборки", "Node.js dependencies and builds"],
  node_cache: ["Кэш npm / pnpm / Yarn / Bun", "npm / pnpm / Yarn / Bun cache"],
  python_env: ["Окружение Python", "Python environment"], python_cache: ["Кэш Python", "Python cache"],
  conda: ["Среды и пакеты Conda", "Conda environments and packages"], browser_build: ["Браузер Playwright / Puppeteer", "Playwright / Puppeteer browser"],
  gradle: ["Данные Gradle", "Gradle data"], android: ["Android SDK / AVD", "Android SDK / AVD"],
  models: ["Хранилище моделей", "Model storage"], model_repo: ["Модель Hugging Face", "Hugging Face model"],
  ide_data: ["Профиль агента", "Agent profile"],
  worktree: ["Git worktree", "Git worktree"], broken: ["Связь Git нарушена", "Invalid Git link"],
  env: ["Есть .env", ".env present"], nested: ["Внутри есть репозиторий", "Contains a repository"],
  env_template: ["Шаблон .env", ".env template"], old_download: ["Установщик или архив старше 30 дней", "Installer or archive aged 30+ days"],
  partial: ["Данные неполные", "Partial scan"], links: ["Пропущены ссылки или облачные файлы", "Links or cloud entries skipped"],
  locked: ["Блокировка или операция Git", "Git lock or operation"], unknown: ["Проверить HEAD и индекс", "Check HEAD and index"],
  detached: ["Нет активной ветки", "Detached HEAD"], agents: ["Работа агентов", "Agent workspace"],
  build: ["Сборка или зависимости", "Build or dependencies"], qa: ["Ночной прогон", "Nightly run"],
  scratch: ["Временная рабочая папка", "Temporary workspace"], temp: ["Временная папка", "Temporary directory"],
  backup: ["Резервная копия", "Backup"], previous: ["Предыдущая Windows", "Previous Windows installation"],
  setup: ["Обновление и откат Windows", "Windows setup or rollback"], components: ["Компоненты Windows", "Component store"],
  installer: ["Системные пакеты и драйверы", "System packages and drivers"], updates: ["Загрузки Windows Update", "Update downloads"],
  system_temp: ["Временные файлы Windows", "Windows temporary files"], bin: ["Корзина", "Recycle Bin"],
  dumps: ["Диагностика сбоев", "Crash diagnostics"], shaders: ["Кэш шейдеров", "Shader cache"],
  cache: ["Кэш", "Cache"], history: ["История Git", "Git history"], virtual_disk: ["Виртуальный диск", "Virtual disk"],
  paging: ["Системная память", "System memory"], agent_data: ["Данные и история агентов", "Agent data and history"],
  large_file: ["Крупный файл", "Large file"], downloads: ["Загрузки", "Downloads"], download: ["Загрузка", "Download"],
};
const size = (n: number) => {
  const power = n > 0 ? Math.min(4, Math.floor(Math.log(n) / Math.log(1024))) : 0;
  return (n / 1024 ** power).toFixed(power === 0 ? 0 : 1) + " " + ["B", "KiB", "MiB", "GiB", "TiB"][power];
};
const isTree = (r: Item) => r.kind === "worktree" || r.kind === "broken";
const groups = ["all", "git", "agents", "windows", "manual"] as const;
function group(row: Item) {
  if (isTree(row)) return "git";
  if (windows.includes(row.kind)) return "windows";
  return ["agents", "qa", "build", "scratch", "temp", "cache", "dev", "agent_data", "model_file"].includes(row.kind) ? "agents" : "manual";
}

const reports = new Map<string, Review & { captured: string }>();
export const latestReviews = () => Array.from(reports.values());
export const reviewLabel = (key: string, ru: boolean) => labels[key]?.[ru ? 0 : 1] ?? key;
const volumesHistory = new Map<string, Trends>();
const limit = 40;

function modelPeers(item: Item) {
  const key = (r: Item) => r.path.split(/[\\/]/).pop()?.toLowerCase().replace(/^sha256-([a-f0-9]{64})$/, "$1");
  const name = key(item);
  return Array.from(reports.values()).flatMap((r) => r.items).filter((r) =>
    r.kind === "model_file" && r.bytes === item.bytes && r.path !== item.path && key(r) === name);
}

export function SpaceReviewView({ onRules, onMaintenance }: { onRules: () => void; onMaintenance?: () => void }) {
  const ru = useI18nStore((s) => s.locale === "ru");
  const t = (r: string, e: string) => ru ? r : e;
  const label = (k: string) => labels[k]?.[ru ? 0 : 1] ?? k;
  const answer = (v: boolean | null) => v == null ? t("неизвестно", "unknown") : v ? t("да", "yes") : t("нет", "no");
  const [drives, setDrives] = useState<Drive[]>([]);
  const [root, setRoot] = useState("");
  const [folder, setFolder] = useState("");
  const [tab, setTab] = useState<string>("all");
  const [age, setAge] = useState(0);
  const [query, setQuery] = useState("");
  const [shown, setShown] = useState(limit);
  const [error, setError] = useState("");
  const [stage, setStage] = useState("");
  const [project, setProject] = useState("");
  const [estimates, setEstimates] = useState<Estimate[]>([]);
  const [estimating, setEstimating] = useState(false);
  const [checks, setChecks] = useState<Record<string, Check>>({});
  const { scanning, begin, cancel } = useScanOperation("space_review");
  const running = useRef(false);
  const stop = useRef(false);
  const report = reports.get(root);
  const busy = scanning || estimating;

  const refresh = async () => {
    const volumes = await invoke<Drive[]>("get_storage_volumes");
    setDrives(volumes);
    setRoot((v) => v || volumes[0]?.mount_point || "");
  };

  useEffect(() => {
    refresh().catch((e) => setError(String(e)));
    return () => {
      stop.current = true;
      if (running.current) invoke("cancel_active_scan", { kind: "space_review" }).catch(console.error);
    };
  }, []);

  async function run(targets: Drive[], tree?: string, custom?: string) {
    if (busy || running.current) return;
    stop.current = false;
    running.current = true;
    const job = begin();
    setError("");
    try {
      if (tree) {
        setStage(t("Сверка с индексом Git", "Checking Git index"));
        const check = await invoke<Check>("check_reviewed_worktree", { path: tree });
        setChecks((prev) => ({ ...prev, [tree]: check }));
        return;
      }
      setChecks({});
      setTab("all");
      setQuery("");
      setAge(0);
      setShown(limit);
      for (const [index, drive] of targets.entries()) {
        if (stop.current) break;
        const path = custom || drive.mount_point;
        setStage(path + " · " + (index + 1) + " / " + targets.length);
        try {
          const data = await invoke<Review>("scan_space_review", { root: path });
          if (stop.current) break;
          if (data.trends) volumesHistory.set(drive.mount_point, data.trends);
          reports.set(drive.mount_point, { ...data, captured: new Date().toLocaleTimeString() });
          setRoot(drive.mount_point);
        } catch (e) {
          if (String(e).toLowerCase().includes("cancel")) break;
          setError((prev) => prev + " " + path + " " + String(e));
        }
      }
      await refresh();
    } catch (e) {
      if (!String(e).toLowerCase().includes("cancel")) setError(String(e));
    } finally {
      running.current = false;
      job.finish();
    }
  }

  async function checkWindows() {
    setEstimating(true);
    setError("");
    try {
      const data = await invoke<Estimate[]>("scan_volume_caches");
      if (!data.length) throw new Error(t("Оценка Windows недоступна", "Windows estimates unavailable"));
      setEstimates(data);
    } catch (e) {
      setError(String(e));
    } finally {
      setEstimating(false);
    }
  }

  if (project) return (
    <div className="space-y-3">
      <WinUIButton onClick={() => setProject("")}>{t("Вернуться к анализу", "Back to review")}</WinUIButton>
      <ProjectArtifactsView initialDrive={project} autoScan />
    </div>
  );

  const current = drives.find((d) => d.mount_point === root);
  const rows = report?.items ?? [];
  const matching = rows.filter((r) => (tab === "all" || group(r) === tab) && r.inactive_days >= age
    && [r.path, r.branch, label(r.kind), ...r.signals.map(label)].join(" ").toLowerCase().includes(query.trim().toLowerCase()))
    .sort((a, b) => b.bytes - a.bytes);
  const tabs = [t("Все", "All"), "Git worktree", t("Разработка", "Development"), "Windows", t("Вручную", "Manual")];
  const reveal = (path: string) => revealItemInDir(path).catch((e) => setError(String(e)));
  const advice = (r: Item) => {
    if (r.signals.includes("configured")) return t("Этот путь указан в окружении DiskSpace. Перед изменениями проверьте настройки проектов и агентов.", "This location is configured in the DiskSpace environment. Check project and agent settings before changing it.");
    if (r.signals.includes("running") || r.signals.includes("locked")) return t("Оставить до завершения работы и повторить проверку.", "Keep until the job finishes, then review again.");
    if (r.signals.includes("partial")) return t("Не удалось прочитать всё содержимое. Возраст и размер неполны.", "Some entries were unreadable. Size and age are incomplete.");
    if (r.signals.includes("ide_data")) return t("Сохранить профиль. Проверьте журналы и кэши в разделе «Профили и агенты».", "Keep the profile. Inspect logs and caches in Profiles and agents.");
    if (r.signals.includes("android")) return t("Сверьте используемые образы и версии в Device Manager и SDK Manager.", "Check images and versions in Device Manager and SDK Manager.");
    if (r.kind === "model_file" || r.signals.some((s) => ["models", "model_repo"].includes(s))) return t("Проверьте зависимости проектов и доступность весов. Здесь может быть единственная копия.", "Check project requirements and model availability. This may be the only copy.");
    if (r.signals.includes("rust_target") || r.signals.includes("rust_incremental")) return t("Проверьте CARGO_TARGET_DIR и текущие сборки. Сохраните программы, данные и результаты тестов.", "Check CARGO_TARGET_DIR and running builds. Preserve binaries, data and test results.");
    if (r.signals.includes("browser_build")) return t("Сверьте версии браузеров с проектами и текущими тестами.", "Check browser versions against projects and active tests.");
    if (r.signals.some((s) => ["python_env", "conda"].includes(s))) return t("Сверьте интерпретаторы IDE и возможность воссоздать окружение.", "Check IDE interpreters and environment reproducibility.");
    if (r.kind === "broken") return t("Проверьте регистрацию в Git. Не удаляйте папку вручную.", "Check Git registration before changing anything.");
    if (isTree(r)) return t("Проверьте изменения, слияние ветки и задачу агента. Дерево целиком не удаляется.", "Check changes, branch merge and agent task. The checkout is never removed here.");
    if (r.kind === "previous" || r.kind === "setup") return t("Удаление может лишить возможности отката. Используйте средства Windows после проверки.", "Removal may prevent rollback. Review in Windows settings.");
    if (r.kind === "components" || r.kind === "updates") return t("Оцените очистку в Windows. Не удаляйте системные файлы вручную.", "Use Windows servicing to assess cleanup.");
    if (["history","agent_data","installer","paging","backup"].includes(r.kind)) return t("Сохранить. Здесь могут быть единственные копии данных или служебные файлы.", "Keep. May contain unique data or required system files.");
    if (r.kind === "virtual_disk") return t("Проверить из Docker, WSL или виртуальной машины. Не удаляйте образ.", "Inspect in Docker, WSL or the VM. Keep the image.");
    if (r.kind === "old_download") return t("Проверьте, установлен ли софт и есть ли другая копия архива. Удаление вручную.", "Check installation status and whether an archive copy exists. Manual review only.");
    if (r.kind === "qa" || r.kind === "scratch") return t("Сверьте с завершёнными задачами и убедитесь, что результаты сохранены.", "Verify job completion and saved outputs.");
    if (r.kind === "build") return t("Проверьте правила проекта и блокировки перед очисткой.", "Check project rules and active locks before cleanup.");
    return t("Проверить содержимое и дату использования. Возраст не подтверждает ненужность.", "Review contents and usage. Age alone does not imply safe removal.");
  };

  return (
    <div className="space-y-4">
      <Card className="space-y-3">
        <SectionTitle>{t("Занятое место по дискам", "Space by drive")}</SectionTitle>
        <div className="grid grid-cols-2 xl:grid-cols-4 gap-2">
          {drives.map((d) => {
            const delta = volumesHistory.get(d.mount_point)?.windows[0]?.used_delta;
            const pct = Math.round(100 * (1 - d.available_bytes / Math.max(1, d.total_bytes)));
            return <button key={d.mount_point} disabled={busy} aria-pressed={root === d.mount_point}
              onClick={() => { setRoot(d.mount_point); setFolder(""); setShown(limit); setTab("all"); setAge(0); setQuery(""); }}
              className="text-left rounded-lg p-3 border border-[var(--border-card)] aria-pressed:border-[var(--accent)] bg-[var(--fill-subtle)] space-y-2">
              <div className="flex justify-between font-semibold text-sm"><span>{d.mount_point} {reports.has(d.mount_point) && "✓"}</span><span>{pct}%</span></div>
              <ProgressBar value={pct} />
              <p className="text-xs text-[var(--text-secondary)]">{t("Свободно ", "Free ")}{size(d.available_bytes)} / {size(d.total_bytes)}</p>
              {delta != null && <p className="text-xs">{t("Занято за период ", "Used change ")}{delta > 0 ? "+" : delta < 0 ? "−" : ""}{size(Math.abs(delta))}</p>}
            </button>;
          })}
        </div>
        <input className="w-full px-3 h-9 rounded-md bg-[var(--bg-input)] border border-[var(--border-card)] text-sm"
          placeholder={t("Папка вместо всего диска, например G:\\uch-wt", "Folder instead of drive, e.g. G:\\uch-wt")}
          disabled={busy} value={folder} onChange={(event) => setFolder(event.target.value)} />
        <div className="flex gap-2 flex-wrap">
          <WinUIButton variant="primary" disabled={!current || busy} onClick={() => {
            const requested = folder.trim().replace(/\//g, "\\");
            const selected = requested ? drives.find((d) => requested.toLowerCase().startsWith(d.mount_point.toLowerCase())) : current;
            if (selected) void run([selected], undefined, requested);
            else setError(t("Проверьте полный путь к папке", "Check the full folder path"));
          }}>{folder.trim() ? t("Анализировать папку", "Review folder") : t("Анализировать ", "Review ") + root}</WinUIButton>
          <WinUIButton disabled={busy || !drives.some((d) => !d.is_removable)} onClick={() => run(drives.filter((d) => !d.is_removable))}>{t("Все несъёмные диски", "All fixed drives")}</WinUIButton>
          <WinUIButton disabled={busy} onClick={checkWindows}>{t("Оценка очистки Windows", "Windows cleanup estimates")}</WinUIButton>
        </div>
        <p className="text-xs text-[var(--text-secondary)]">{t("Только чтение. Папки могут пересекаться, а жёсткие ссылки учитываются по каждому имени. Размеры нельзя складывать или считать гарантией освобождения места.", "Read only. Folders may overlap and hard links count by name. Sizes cannot be added or treated as guaranteed savings.")}</p>
        {error && <p role="alert" className="text-xs text-[var(--danger-fill)] break-all">{error}</p>}
      </Card>
      {scanning && <LiveScanProgressWidget scanType="space_review" title={stage}
        subtitle={t("Примерный прогресс по объёму файлов", "Approximate progress by logical size")}
        showCancel={!!cancel} onCancel={() => { stop.current = true; void cancel?.(); }} />}
      {(estimating || estimates.length > 0) && <Card className="space-y-2">
        <SectionTitle>{t("Системный диск · оценка Windows", "System drive · Windows estimates")}</SectionTitle>
        <p className="text-xs text-[var(--text-secondary)]">{t("Точки восстановления и теневые копии проверяйте в «Защите системы». Они не входят в расчёт.", "Review restore points and shadow copies in System Protection. They are excluded here.")}</p>
        {estimating ? t("Выполняется оценка…", "Estimating…") : estimates.map((e) =>
          <div className="flex justify-between gap-2 text-xs" key={e.handler_name}><span>{e.handler_name}</span>
            <span>{e.needs_admin ? t("Нужны права администратора", "Administrator required") : e.status === "ready" || e.status === "empty" ? size(e.bytes) : t("Не удалось оценить", "Unavailable")}</span></div>)}
        {onMaintenance && <WinUIButton disabled={busy} onClick={onMaintenance}>{t("Обслуживание ОС", "System maintenance")}</WinUIButton>}
      </Card>}
      {report && !scanning && <>
        {report.trends && <DriveTrends key={report.root + report.trends.captured} data={report.trends} size={size} reveal={reveal} />}
        {report.trends === null && !current?.is_removable && report.root.toLowerCase() === root.toLowerCase() &&
          <p className="text-xs">{t("История этого замера недоступна.", "History unavailable for this scan.")}</p>}
        <Card className="space-y-2">
          <SectionTitle>{t("Крупнейшие папки", "Largest folders")} · {report.captured}</SectionTitle>
          <div className="text-xs font-code break-all">{report.root}</div>
          <div className="grid grid-cols-1 lg:grid-cols-2 gap-x-6 gap-y-1">
            {report.largest.map((r) => <button key={r.path} onClick={() => { setQuery(r.path); setTab("all"); setAge(0); }}
              className="flex justify-between gap-2 text-xs text-left hover:text-[var(--accent-text)]">
              <span className="truncate" title={r.path}>{r.path}</span><span className="shrink-0 tabular-nums">{size(r.bytes)}</span>
            </button>)}
          </div>
          <p className="text-xs text-[var(--text-secondary)]">{report.files.toLocaleString()} {t("файлов", "files")} · {t("Ошибок чтения", "Read errors")} {report.unreadable} · {t("Ссылки и облако пропущены", "Skipped links and cloud items")} {report.skipped_links} · {t("За пределами списка", "Omitted")} {report.omitted}</p>
        </Card>
        <FilterTabs items={groups.map((id, i) => ({ id, label: tabs[i], count: id === "all" ? rows.length : rows.filter((r) => group(r) === id).length }))}
          value={tab} onChange={(v) => { setTab(v); setShown(limit); }} />
        <div className="flex gap-2 items-center">
          <input className="flex-1 min-w-0 px-3 h-9 rounded-md bg-[var(--bg-input)] border border-[var(--border-card)] text-sm"
            placeholder={t("Путь, ветка или тип", "Path, branch or type")} value={query} onChange={(e) => { setQuery(e.target.value); setShown(limit); }} />
          <select className="text-xs h-9 px-2 rounded-md bg-[var(--bg-card)]" value={age} onChange={(e) => { setAge(Number(e.target.value)); setShown(limit); }}>
            {[0, 1, 7, 14, 21, 30, 60, 90].map((n) => <option key={n} value={n}>{n ? t("Без изменений ≥ ", "Unchanged ≥ ") + n + t(" дн.", " days") : t("Любой возраст", "Any age")}</option>)}
          </select>
          <Badge>{matching.length}</Badge>
        </div>
        {matching.slice(0, shown).map((r) => {
          const result = checks[r.path];
          const facts = result?.branch_facts;
          const peers = r.kind === "model_file" ? modelPeers(r) : [];
          return <Card key={r.kind + r.path} className="space-y-2">
            <div className="flex justify-between gap-2 items-center">
              <div className="flex flex-wrap gap-2 items-center text-sm font-semibold">{label(r.kind)}
                {r.branch && <Badge>{r.branch}</Badge>}
                <Badge tone={r.inactive_days >= 30 ? "warning" : "neutral"}>{r.inactive_days} {t("дн. без изменений", "days unchanged")}</Badge>
                {r.signals.map((s) => <Badge key={s} tone="warning">{label(s)}</Badge>)}
              </div>
              <span className="font-semibold shrink-0 text-sm">{size(r.bytes)}</span>
            </div>
            <p className="select-text font-code text-xs break-all">{r.path}</p>
            <p className="text-xs text-[var(--text-secondary)]">{advice(r)}</p>
            {peers.length > 0 && <details className="text-xs">
              <summary className="cursor-pointer">{t("Совпадения имени и размера в отчётах", "Name and size matches in reports")} · {peers.length}</summary>
              <p>{t("Содержимое и жёсткие ссылки не проверены. Перед решением запустите поиск дубликатов.", "Content and hard links are unverified. Run duplicate detection before deciding.")}</p>
              {peers.map((peer) => <p key={peer.path} className="font-code break-all select-text">{peer.path}</p>)}
            </details>}
            {isTree(r) && r.build_bytes > 0 && <p className="text-xs">{t("В том числе папки сборки и зависимостей", "Includes build and dependency folders")} · {size(r.build_bytes)}</p>}
            {result && <p className="text-xs text-[var(--text-secondary)]">
              {t("Размер или время изменились", "Size or timestamp changed")} {result.changed} · {t("Вне индекса, включая игнорируемые", "Outside index, including ignored")} {result.unlisted} · {t("Не найдены", "Not seen")} {result.absent} · {t("Пропущены", "Skipped")} {result.skipped}
              {result.locked && " · " + label("locked")}. {t("Содержимое рабочих файлов не сравнивалось.", "Working file contents were not compared.")}
              {!facts && t(" Состояние ветки и индекса относительно HEAD неизвестно.", " Branch status and staged changes are unknown.")}
            </p>}
            {facts && <div className="space-y-1 text-xs">
              <p>{t("Есть подготовленные изменения", "Staged changes")} · {answer(facts.staged)}</p>
              <p>{t("Коммитов HEAD вне известных удалённых веток", "HEAD commits outside known remote branches")} · {facts.local_only ?? t("неизвестно", "unknown")}</p>
              <p>{t("HEAD входит в историю", "HEAD included in")} {facts.base ?? t("основной ветки", "base branch")} · {answer(facts.merged)}</p>
              <p className="text-[var(--text-secondary)]">{t("Только местные ссылки Git. На сервере могут быть изменения. Squash и rebase могут изменить историю.", "Local refs only. Remote data may be stale. Squash and rebase may change history.")}</p>
            </div>}
            <div className="flex flex-wrap gap-2">
              <WinUIButton size="sm" onClick={() => reveal(r.path)}>{t("В проводнике", "Reveal")}</WinUIButton>
              {r.kind === "worktree" && <WinUIButton size="sm" disabled={busy} onClick={() => run([],r.path)}>{t("Сверить с индексом Git", "Compare Git index")}</WinUIButton>}
              {(r.kind === "worktree" || (r.kind === "build" && r.path.lastIndexOf("\\") > 2)) && !r.signals.some((s) => ["locked", "running", "partial", "configured"].includes(s)) &&
                <WinUIButton size="sm" disabled={busy} onClick={() => setProject(isTree(r) ? r.path : r.path.replace(/[\\/][^\\/]+$/, ""))}>{t("Проверить артефакты", "Review artifacts")}</WinUIButton>}
              {["shaders", "bin", "dumps"].includes(r.kind) && <WinUIButton size="sm" onClick={onRules}>{t("Правила очистки", "Cleanup rules")}</WinUIButton>}
              {["previous", "components", "updates"].includes(r.kind) && onMaintenance && <WinUIButton size="sm" onClick={onMaintenance}>{t("Обслуживание ОС", "System maintenance")}</WinUIButton>}
            </div>
          </Card>;
        })}
        {matching.length > shown && <WinUIButton onClick={() => setShown(shown + limit)}>{t("Показать ещё", "Show more")}</WinUIButton>}
        {!matching.length && <p className="text-sm">{t("Нет совпадений. Проверьте фильтры и ошибки чтения.", "No matches. Check filters and read errors.")}</p>}
      </>}
    </div>
  );
}
