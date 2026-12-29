import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { Badge, Card, FilterTabs, SectionTitle } from "@/components/ui";
import { WinUIButton } from "@/components/winui/WinUIButton";
import { LiveScanProgressWidget } from "@/components/shared/LiveScanProgressWidget";
import { useI18nStore } from "@/i18n";
import { useScanOperation } from "@/hooks/useScanOperation";
import { latestProfiles } from "./ProfileAuditView";
import { latestReviews } from "./SpaceReviewView";
import { amount, recommendations, risks, sources, type WindowsAudit, type Risk, type Source, type Advice } from "./recommendations";
import { DecisionPanel } from "./DecisionPanel";

let lastAudit: { report: WindowsAudit; time: string } | null = null;
const control = "h-9 rounded-md px-2 text-sm bg-[var(--bg-input)] border border-[var(--border-card)]";
const tone = { hold: "danger", unknown: "warning", recent: "neutral", review: "warning", managed: "accent" } as const;
const riskText: Record<Risk, [string,string]> = {
  hold: ["Высокий риск потери данных или сбоя", "High risk of data loss or failure"],
  unknown: ["Риск не установлен", "Risk undetermined"],
  recent: ["Рано решать об очистке", "Too early to decide"],
  review: ["Возможна потеря нужных файлов", "Needed files may be lost"],
  managed: ["Только через штатные средства", "Use supported controls only"],
};

export function RecommendationCenter({ open, maintenance }: {
  open: (where: "profiles" | "review") => void;
  maintenance?: () => void;
}) {
  const ru = useI18nStore((s) => s.locale === "ru");
  const lang = ru ? 0 : 1;
  const t = (r: string, e: string) => ru ? r : e;
  const [audit,setAudit] = useState(lastAudit);
  const [risk,setRisk] = useState<Risk | "all">("all");
  const [source,setSource] = useState<Source | "all">("all");
  const [days,setDays] = useState(21);
  const [search,setSearch] = useState("");
  const [limit,setLimit] = useState(30);
  const [inspecting,setInspecting] = useState<Advice|null>(null);
  const [error,setError] = useState("");
  const {scanning, begin, cancel} = useScanOperation("windows_audit");
  const running = useRef(false);
  const stopped = useRef(false);
  const drives = useMemo(latestReviews, []);
  const profiles = latestProfiles();
  const win = audit?.report ?? null;
  const rec = win?.recovery;
  const dism = win?.component_store;
  const rows = useMemo(() => recommendations(win,drives,profiles,days,ru), [win,drives,profiles,days,ru]);
  const filtered = rows.filter((r) => (source === "all" || source === r.source) &&
    [r.title,r.path,r.reason,r.next].join(" ").toLowerCase().includes(search.trim().toLowerCase()));
  const visible = filtered.filter((r) => risk === "all" || r.risk === risk);
  const unavailable = t("Недоступно","Unavailable");
  useEffect(() => () => {
    stopped.current = true;
    if (running.current) void invoke("cancel_active_scan",{kind:"windows_audit"}).catch(console.error);
  }, []);

  async function scan() {
    if (running.current) return;
    running.current = true;
    setInspecting(null);
    stopped.current = false;
    setError("");
    const job = begin();
    try {
      const report = await invoke<WindowsAudit>("scan_windows_audit");
      if (stopped.current || !job.isCurrent()) return;
      lastAudit = { report, time: new Date().toLocaleString() };
      setAudit(lastAudit);
      setLimit(30);
      setRisk("all");
      setSource("all");
      setSearch("");
    } catch (e) {
      if (!stopped.current) setError(t("Не удалось завершить проверку Windows. ","Windows review could not finish. ") + String(e));
    } finally {
      running.current = false;
      job.finish();
    }
  }

  return <div className="space-y-4">
    <Card className="space-y-3">
      <SectionTitle>{t("Центр рекомендаций", "Recommendation center")}</SectionTitle>
      <p className="text-sm">{t("Только чтение. Категории могут пересекаться. Объём файлов и оценка Windows показаны отдельно. Возраст сам по себе не означает, что данные можно удалить.",
        "Read only. Categories can overlap. File sizes and Windows estimates are separate. Age alone does not establish that removal is safe.")}</p>
      <div className="flex flex-wrap gap-2">
        <WinUIButton variant="primary" disabled={scanning} onClick={scan}>{t("Проверить Windows","Review Windows")}</WinUIButton>
        <WinUIButton disabled={scanning} onClick={() => open("review")}>{t("К обзору дисков", "Open Space review")}</WinUIButton>
        <WinUIButton disabled={scanning} onClick={() => open("profiles")}>{t("К профилям агентов","Open agent profiles")}</WinUIButton>
        {maintenance && <WinUIButton disabled={scanning} onClick={maintenance}>{t("Обслуживание ОС", "OS maintenance")}</WinUIButton>}
      </div>
      <div className="text-xs text-[var(--text-secondary)] space-y-1">
        <p>Windows · {scanning ? t("Идёт проверка","Scanning") : audit?.time ?? t("Проверка не запускалась","Not scanned")} · {t("Профили","Profiles")} · {profiles ? new Date(profiles.captured_at*1000).toLocaleString() : t("Нет отчёта","No report")}</p>
        <p className="break-all">{t("Обзор дисков и папок","Drive and folder reports")} · {drives.map(d => d.root + " (" + d.captured + ")").join(", ") || t("Нет отчётов","No reports")}</p>
        <p>{t("Здесь собраны последние результаты текущего сеанса. После работы агентов повторите проверку нужного источника.","Latest results from this session. Refresh each source after agent activity.")}</p>
      </div>
      {error && <p role="alert" className="text-sm break-words">{error}</p>}
    </Card>
    {scanning && <LiveScanProgressWidget scanType="windows_audit" title={t("Проверка Windows", "Reviewing Windows")}
      subtitle={cancel ? t("Примерный прогресс. Счётчик включает файлы и папки.","Estimated progress. The count includes files and folders.") : t("Остановка после текущего системного запроса…","Stopping after the current system query…")}
      showCancel={!!cancel} onCancel={() => {stopped.current=true;setError(t("Проверка остановлена. Сохранены предыдущие результаты.","Review stopped. Previous results retained."));void cancel?.();}} />}
    {win && <div className="grid gap-3 lg:grid-cols-2">
      <Card className="space-y-2">
        <SectionTitle>WinSxS · DISM</SectionTitle>
        {dism ? <div className="text-sm space-y-1">
          <p>{t("Фактический размер","Actual store size")} · {dism.actual}</p>
          <p>{t("Заменённых пакетов","Reclaimable packages")} · {dism.packages}</p>
          <p>{dism.recommended ? t("DISM рекомендует обслуживание","DISM recommends servicing") : t("DISM не рекомендует очистку","DISM does not recommend cleanup")}</p>
        </div> : <p className="text-sm">{win.elevated ? unavailable : t("Для анализа DISM нужны права администратора.","DISM analysis requires administrator rights.")}</p>}
        <p className="text-xs text-[var(--text-secondary)]">{t("Размер WinSxS в списке включает жёсткие ссылки. Не удаляйте файлы вручную.","The WinSxS listing includes hard links. Do not remove files manually.")}</p>
      </Card>
      <Card className="space-y-2">
        <SectionTitle>{t("Восстановление системы","System recovery")}</SectionTitle>
        <p className="text-sm">{t("Точки восстановления","Restore points")} · {rec?.points ?? unavailable}</p>
        <p className="text-sm">{t("Теневые копии","Shadow copies")} · {rec?.shadows ?? unavailable}</p>
        <p className="text-sm">{t("VSS по всем дискам, занято / выделено","VSS across drives, used / allocated")} · {rec?.used == null ? unavailable : amount(rec.used)} / {rec?.allocated == null ? unavailable : amount(rec.allocated)}</p>
        <p className="text-xs text-[var(--text-secondary)]">{t("Сохранить до проверки резервных копий. При нехватке прав проверьте «Защиту системы».","Retain until backups are verified. Check System Protection if access is limited.")}</p>
      </Card>
    </div>}
    {win && <p className="text-xs text-[var(--text-secondary)]">
      {t("Ответов Windows","Windows handlers")} · {win.estimates.length}/7 · {t("Группы драйверов","Driver groups")} · {win.drivers.supported ? win.drivers.groups.length : unavailable}
      {" · "}{t("Папки приложений для сверки","App folders for verification")} · {win.leftovers?.length ?? unavailable}
    </p>}
    {!!rows.length && <>
      <FilterTabs items={([ "all", ...Object.keys(risks)] as (Risk|"all")[]).map(id=>({
        id, label:id==="all"?t("Все","All"):risks[id][lang],
        count:id==="all"?filtered.length:filtered.filter(r=>r.risk===id).length
      }))} value={risk} onChange={v=>{setInspecting(null);setRisk(v);setLimit(30);}} />
      <div className="flex gap-2 flex-wrap">
        <input className={control+" flex-1 min-w-36"} placeholder={t("Путь, программа или причина","Path, app or reason")} value={search}
          onChange={e=>{setInspecting(null);setSearch(e.target.value);setLimit(30);}}/>
        <select className={control} aria-label={t("Источник","Source")} value={source} onChange={e=>{setInspecting(null);setSource(e.target.value as Source|"all");setLimit(30);}}>
          <option value="all">{t("Все источники","All sources")}</option>
          {Object.entries(sources).map(([k,v])=><option key={k} value={k}>{v[lang]}</option>)}
        </select>
        <select className={control} aria-label={t("Порог давности","Age threshold")} value={days} onChange={e=>{setInspecting(null);setDays(Number(e.target.value));setLimit(30);}}>
          {[14,21,30,60,90].map(n=><option key={n} value={n}>{t("Порог · ","Threshold · ")}{n}{t(" дн."," days")}</option>)}
        </select>
      </div>
      {visible.slice(0,limit).map(r=><Card key={r.path ?? r.source+r.title} className="space-y-2">
        <div className="flex gap-2 items-center flex-wrap text-sm">
          <Badge tone={tone[r.risk]}>{risks[r.risk][lang]}</Badge>
          <span className="font-semibold break-all">{r.title}</span>
          <span className="text-xs text-[var(--text-secondary)]">{sources[r.source][lang]}</span>
          <span className="ml-auto font-semibold tabular-nums">{r.estimate && t("Оценка · ","Estimate · ")}{r.bytes == null ? unavailable : amount(r.bytes)}</span>
        </div>
        {r.path && <button type="button" className="block text-xs text-left font-code break-all select-text hover:underline"
          title={t("Показать в проводнике","Reveal in Explorer")} onClick={()=>{if (r.path) void revealItemInDir(r.path).catch(e=>setError(String(e)));}}>{r.path}</button>}
        <p className="text-xs text-[var(--text-secondary)]">{riskText[r.risk][lang]} · {r.reason}</p>
        <p className="text-sm">{r.next}</p>
        {inspecting===r
          ? <DecisionPanel row={r} days={days} ru={ru} close={()=>setInspecting(null)} />
          : <WinUIButton size="sm" disabled={scanning} onClick={()=>setInspecting(r)}>{t("Проверить перед удалением","Check before removal")}</WinUIButton>}
      </Card>)}
      {!visible.length && <p className="text-sm">{t("Нет совпадений. Проверьте фильтры.","No matches. Check filters.")}</p>}
      {visible.length>limit && <WinUIButton onClick={()=>setLimit(limit+30)}>{t("Показать ещё","Show more")} · {visible.length-limit}</WinUIButton>}
    </>}
  </div>;
}
