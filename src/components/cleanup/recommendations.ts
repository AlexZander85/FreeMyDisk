import { auditStatus, cacheKinds, delta, inactive, names, recommendation, signs, statusNames, type ProfileAudit } from "./profileAudit";
import { reviewLabel, type Review } from "./SpaceReviewView";

type Location = {
  path: string; kind: string; files: number; bytes: number; older21: number;
  inactive_days: number | null; errors: number; skipped: number;
};
export type WindowsAudit = {
  elevated: boolean;
  locations: Location[];
  estimates: { kind: string; handler_name: string; status: string; bytes: number; needs_admin: boolean }[];
  recovery: { points: number | null; shadows: number | null; used: number | null; allocated: number | null } | null;
  component_store: { actual: string; packages: number; recommended: boolean } | null;
  drivers: { supported: boolean; groups: { original: string; provider: string;
    versions: { published: string; version: string; keep: boolean; in_use: boolean; size_bytes: number }[] }[] };
  leftovers: { path_or_key: string; size_bytes: number; kind: string }[] | null;
};

type Pair = [string,string];
export const risks = {
  hold: ["Сохранить", "Keep"],
  unknown: ["Мало данных", "Unverified"],
  recent: ["Наблюдать", "Monitor"],
  review: ["Проверить вручную", "Manual review"],
  managed: ["Штатное обслуживание", "Managed cleanup"],
} satisfies Record<string,Pair>;
export const sources = {
  windows: ["Windows", "Windows"], drivers: ["Драйверы", "Drivers"], apps: ["Программы", "Applications"],
  profiles: ["Профили", "Profiles"], drives: ["Диски", "Drives"],
} satisfies Record<string,Pair>;
export type Risk = keyof typeof risks;
export type Source = keyof typeof sources;
export type Advice = {
  title: string; path?: string; bytes: number | null; risk: Risk; source: Source;
  reason: string; next: string; estimate?: boolean;
  handler?: string;
  driver?: { original: string; published: string; version: string };
  cache?: boolean;
  references?: string[];
};

const extra: Record<string,Pair> = {
  recovery: ["Восстановление ОС","System recovery"], delivery: ["Оптимизация доставки","Delivery Optimization"],
  drivers: ["Хранилище драйверов","Driver store"], servicing_logs: ["Журналы обслуживания","Servicing logs"],
  setup_logs: ["Журналы установки","Setup logs"], update_cleanup: ["Очистка обновлений","Update cleanup"],
  previous_installations: ["Предыдущая Windows","Previous Windows"], temporary_setup_files: ["Файлы установки","Setup files"],
  internet_cache: ["Интернет-кэш","Internet cache"], delivery_optimization: ["Оптимизация доставки","Delivery Optimization"],
  defender_cache: ["Кэш Защитника","Defender cache"], error_reports: ["Отчёты об ошибках","Error reports"],
};
export function amount(n: number) {
  const index = n > 0 ? Math.min(4, Math.floor(Math.log(n) / Math.log(1024))) : 0;
  return (n / 1024 ** index).toFixed(index ? 2 : 0) + " " + ["B","KiB","MiB","GiB","TiB"][index];
}

function nextStep(kind: string, ru: boolean) {
  const t = (r:string,e:string) => ru ? r : e;
  switch (kind) {
    case "previous": case "previous_installations": case "setup": case "temporary_setup_files": case "recovery":
      return t("Проверьте резервную копию и возможность отката. Удаление может лишить вас восстановления системы.","Check backups and rollback needs. Removal can prevent recovery.");
    case "installer": case "drivers": case "components":
      return t("Сохраните файлы для ремонта, обновлений и отката. Используйте только средства обслуживания Windows.","Keep repair, update and rollback files. Use Windows servicing tools only.");
    case "dumps": case "setup_logs": case "servicing_logs": case "error_reports":
      return t("Сохраните материалы незакрытых сбоев. Проверьте отчёты в разделе временных файлов Windows.","Preserve unresolved crash evidence. Review Windows temporary files.");
    case "paging": case "virtual_disk": case "agent_data": case "history": case "backup": case "model_file":
      return t("Сохраните данные. Проверьте владельца, резервную копию и настройки программы.","Preserve data. Check ownership, backups and application settings.");
    case "worktree": case "broken":
      return t("Сверьте индекс, ветку, локальные изменения и задачу агента в обзоре дисков.","Review index, branch, local edits and agent task in Space review.");
    case "build": case "cache": case "dev":
      return t("Проверьте зависимости, сборки и возможность повторной загрузки. Используйте менеджер пакетов.","Check dependencies, builds and download availability. Use the package manager.");
    case "old_download": case "download": case "downloads":
      return t("Проверьте, нет ли внутри единственных копий. Сравните содержимое через поиск дубликатов.","Check for unique copies and verify contents with duplicate detection.");
    case "updates": case "delivery": case "system_temp": case "update_cleanup": case "delivery_optimization": case "defender_cache": case "internet_cache":
      return t("Завершите обновления. Проверьте категорию в параметрах памяти Windows. Повторная загрузка может потребовать трафика.","Finish updates. Check Windows Storage settings. Files may need downloading again.");
    default: return t("Сверьте владельца и убедитесь, что нужные результаты сохранены.","Check ownership and ensure needed results are preserved.");
  }
}

const protectedKinds = new Set(["components","installer","drivers","paging","recovery","previous","setup","backup","history","virtual_disk","agent_data","model_file","worktree","broken"]);
const protectedSignals = new Set(["running","configured","locked","env","ide_data","model_repo","models","conda","python_env","android"]);
const incompleteSignals = new Set(["links","partial","process_unknown","unknown","nested","detached"]);
const toolFolders = new Set(["nvm","uchitopiadot","openai","codex","claude","claude-data","anthropic","opencode",
  "antigravity","zcode","qoder","cursor","windsurf","jetbrains","android","docker","pip","uv","pnpm","npm-cache"]);

export function recommendations(win: WindowsAudit | null, drives: Review[], profiles: ProfileAudit | null, days: number, ru: boolean): Advice[] {
  const lang = ru ? 0 : 1;
  const t = (r:string,e:string) => ru ? r : e;
  const title = (key:string) => extra[key]?.[lang] ?? reviewLabel(key,ru);
  const age = (n:number) => n + t(" дн. с последней записи"," days since last write");
  const rows = new Map<string, Advice>();
  const order: Risk[] = ["hold","unknown","recent","review","managed"];
  const add = (row:Advice) => {
    const key = row.path?.replaceAll("/", "\\").toLowerCase() ?? row.source + ":" + row.title;
    const old = rows.get(key);
    if (!old || order.indexOf(row.risk) < order.indexOf(old.risk)) rows.set(key,row);
  };

  for (const r of win?.locations ?? []) {
    const partial = r.errors + r.skipped;
    if (!r.bytes && !partial) continue;
    const risk = protectedKinds.has(r.kind) ? "hold" : partial || r.inactive_days == null ? "unknown"
      : r.inactive_days < days ? "recent" : "review";
    const reason = [r.inactive_days == null ? "" : age(r.inactive_days),
      r.older21 ? t("Файлы от 21 дня · ","Files aged 21+ days · ") + amount(r.older21) : "",
      partial ? t("Ошибки и пропуски · ","Errors and skips · ") + partial : "",
      risk === "hold" ? t("Системные данные","System data") : ""].filter(Boolean).join(" · ");
    add({title:title(r.kind),path:r.path,bytes:partial && !r.bytes ? null : r.bytes,source:"windows",risk,reason,next:nextStep(r.kind,ru)});
  }
  for (const e of win?.estimates ?? []) {
    const ready = e.status === "ready" && !e.needs_admin;
    const empty = e.status === "empty" || (ready && !e.bytes);
    const rollback = ["previous_installations","temporary_setup_files"].includes(e.kind);
    const risk:Risk = !ready && !empty ? "unknown" : rollback ? "hold" : empty ? "recent" : "managed";
    const reason = e.needs_admin || e.status === "needs_admin" ? t("Нужны права администратора","Administrator required")
      : empty ? t("Пока нет кандидатов","No candidates reported")
      : ready ? t("Оценка обработчика Windows","Windows handler estimate")
      : t("Оценка недоступна","Estimate unavailable") + " · " + e.status;
    add({title:extra[e.kind]?.[lang] ?? e.handler_name,bytes:ready ? e.bytes : empty ? 0 : null,estimate:true,handler:e.kind,source:"windows",risk,reason,next:nextStep(e.kind,ru)});
  }
  for (const group of win?.drivers.groups ?? []) {
    for (const version of group.versions.filter((v) => !v.keep)) {
      add({title:group.original+" · "+version.published,bytes:version.size_bytes || null,source:"drivers",risk:"hold",
        driver:{original:group.original,published:version.published,version:version.version},
        reason:[group.provider, version.version, version.in_use ? t("Используется","In use") : t("Старая версия","Older version")].join(" · "),
        next:t("Проверьте отключённые устройства и возможность отката в диспетчере устройств. Старая версия может понадобиться.","Check disconnected devices and rollback in Device Manager. Older versions may be required.")});
    }
  }
  for (const l of win?.leftovers ?? []) {
    if (l.kind !== "filesystem") continue;
    const leaf = l.path_or_key.split(/[\\/]/).filter(Boolean).at(-1)?.toLowerCase();
    if (leaf && toolFolders.has(leaf)) {
      add({title:t("Данные инструмента","Tool data"),path:l.path_or_key,bytes:l.size_bytes,source:"apps",risk:"hold",
        reason:t("Известный каталог среды разработки или агента","Known developer tool or agent directory"),
        next:t("Сохраните папку целиком. Проверьте отдельные кэши и привязки версий в разделе профилей.","Keep this directory. Check individual caches and version pins in Profiles.")});
      continue;
    }
    add({title:t("Проверить владельца","Verify owner"),path:l.path_or_key,bytes:l.size_bytes,source:"apps",risk:"unknown",
      reason:t("Возможные остатки приложения или старой версии IDE","Possible application or old IDE data"),
      next:t("Сверьте переносные программы, профили и незавершённые задачи. Отсутствие записи об установке не доказывает ненужность папки.","Check portable apps, profiles and ongoing jobs. Missing registration is inconclusive.")});
  }
  for (const p of profiles?.items ?? []) {
    if (!p.bytes || !profiles) continue;
    const status = auditStatus(p,profiles.captured_at,days);
    const risk:Risk = status === "protected" || status === "active" ? "hold" : status === "incomplete" ? "unknown"
      : status === "recent" ? "recent" : status === "stable" && cacheKinds.includes(p.kind) ? "managed" : "review";
    const reason = [p.profile,statusNames[status][lang],p.modified ? age(inactive(p,profiles.captured_at)) : "",
      ...p.signals.map(s=>signs[s]?.[lang]),delta(p)>0 ? "+"+amount(delta(p)) : ""].filter(Boolean).join(" · ");
    add({title:names[p.kind][lang],path:p.path,bytes:p.bytes,source:"profiles",risk,reason,next:recommendation(p,ru),
      cache:cacheKinds.includes(p.kind),references:p.references});
  }
  for (const report of drives) {
    const changes = new Map(report.trends?.windows[0]?.changes.map((item) => [item.path,item]));
    for (const r of report.items) {
      const growth = changes.get(r.path);
      const blocked = protectedKinds.has(r.kind) || r.signals.some(s=>protectedSignals.has(s));
      const risk:Risk = blocked ? "hold" : r.signals.some(s=>incompleteSignals.has(s)) ? "unknown"
        : r.inactive_days < days || (growth?.delta ?? 0)>0 ? "recent" : "review";
      const reason = [age(r.inactive_days),r.branch,...r.signals.map(title),
        growth?.delta && growth.delta>0 ? "+"+amount(growth.delta) : ""].filter(Boolean).join(" · ");
      add({title:title(r.kind),path:r.path,bytes:r.bytes,source:"drives",risk,reason,next:nextStep(r.kind,ru),
        cache:r.kind==="cache" || r.signals.some(s=>["node_cache","python_cache","cargo_cache"].includes(s))});
    }
  }
  return Array.from(rows.values()).sort((a,b)=>(b.bytes ?? -1)-(a.bytes ?? -1));
}
