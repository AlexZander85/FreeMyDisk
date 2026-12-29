import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { useScanOperation } from "@/hooks/useScanOperation";
import { useI18nStore } from "@/i18n";
import { Badge, Card, FilterTabs, ProgressBar, SectionTitle, StatCard } from "@/components/ui";
import { WinUIButton } from "@/components/winui/WinUIButton";
import { LiveScanProgressWidget } from "@/components/shared/LiveScanProgressWidget";
import { auditStatus, cacheKinds, daysSince, delta, inactive, names, recommendation, signs, statusNames, tools, type Finding, type ProfileAudit } from "./profileAudit";

let latest: ProfileAudit | null = null;
export const latestProfiles = () => latest;
const field = "h-9 rounded-md border border-[var(--border-card)] bg-[var(--bg-input)] text-[var(--text-primary)] px-2.5 text-sm min-w-0 max-w-full";
const pageSize = 32;
function size(bytes: number) {
  const unit = bytes > 0 ? Math.min(4,Math.floor(Math.log(bytes)/Math.log(1024))) : 0;
  return (bytes/1024 ** unit).toFixed(unit === 0 ? 0 : 2) + " " + ["B", "KiB", "MiB", "GiB", "TiB"][unit];
}
const signed = (bytes: number) => (bytes > 0 ? "+" : bytes < 0 ? "−" : "") + size(Math.abs(bytes));
const stamp = (s: number) => new Date(s * 1000).toLocaleString();

export function ProfileAuditView() {
  const ru = useI18nStore((s) => s.locale === "ru");
  const t = (r: string, e: string) => ru ? r : e;
  const lang = ru ? 0 : 1;
  const { scanning, begin, cancel } = useScanOperation("profile_audit");
  const [report,setReport] = useState(latest);
  const [days,setDays] = useState(14);
  const [group,setGroup] = useState("all");
  const [user,setUser] = useState("");
  const [search,setSearch] = useState("");
  const [folder,setFolder] = useState("");
  const [oldOnly,setOldOnly] = useState(false);
  const [limit,setLimit] = useState(pageSize);
  const [error,setError] = useState("");
  const running = useRef(false);
  useEffect(() => () => {
    if (running.current) {
      running.current = false;
      void invoke("cancel_active_scan", { kind: "profile_audit" }).catch(console.error);
    }
  }, []);

  async function scan() {
    if (running.current) return;
    running.current = true;
    const job = begin();
    setError("");
    try {
      const projects = Array.from(new Set(folder.split(";").map(p => p.trim()).filter(Boolean)));
      const data = await invoke<ProfileAudit>("scan_profile_audit", { projects });
      if (!running.current || !job.isCurrent()) return;
      latest = data;
      setReport(data);
      setLimit(pageSize);
      setUser("");
      setSearch("");
    } catch (e) {
      setError(String(e).toLowerCase().includes("cancel")
        ? t("Аудит остановлен. Предыдущий замер сохранён.", "Audit cancelled. Previous results retained.") : String(e));
    } finally {
      running.current = false;
      job.finish();
    }
  }

  const friendly = (name: string) => name === "main" ? t("Основной профиль","Main profile") : name;
  const now = report?.captured_at ?? 0;
  const items = report?.items ?? [];
  const profiles = Object.entries(report?.profiles ?? {}).sort((a,b) => b[1].bytes - a[1].bytes);
  const profileNames = Array.from(new Set([...profiles.map(([k])=> k),...items.map(i=>i.profile)]));
  const inScope = items.filter((r) => r.bytes > 0 && (!user || user === r.profile));
  const stale = (r: Finding) => !!r.modified && inactive(r,now) >= days;
  const needsReview = (r: Finding) => ["stable","observe"].includes(auditStatus(r, now, days));
  const filters: [string, string, (r: Finding) => boolean][] = [
    ["all", t("Все","All"), () => true],
    ["review",t("На проверку","For review"),needsReview],
    ["growth",t("Рост","Growth"),r => delta(r) > 0],
    ["logs",t("Журналы","Logs"),r => r.kind==="logs" || r.kind==="qoder_temp"],
    ["cache",t("Кэши","Caches"),r => cacheKinds.includes(r.kind)],
    ["installer",t("Установщики","Installers"),r => r.kind==="installer"],
    ["dev",t("Среды","Toolchains"),r => tools.includes(r.kind)],
    ["keep",t("Сохранить","Keep"),r => auditStatus(r,now,days)==="protected"],
  ];
  const test = filters.find(([id])=>id===group)?.[2] ?? (()=>true);
  const rows = inScope.filter(r=>test(r) && (!oldOnly || stale(r)) &&
    [r.path,names[r.kind][lang],r.profile].join(" ").toLowerCase().includes(search.trim().toLowerCase()));
  if(group==="growth" || group==="logs") rows.sort((a,b)=>delta(b)-delta(a) || b.bytes-a.bytes);
  const bytes = profiles.reduce((n,[,p])=>n+p.bytes,0);
  const growth = items.filter(r=>r.kind==="logs" && delta(r)>0).reduce((n,r)=>n+delta(r),0);
  const show = (path:string) => revealItemInDir(path).catch((e)=>setError(String(e)));
  const compared = items.some(r=>r.previous_at!=null);
  return <div className="space-y-4">
    <Card className="space-y-3">
      <div className="flex flex-wrap justify-between gap-3">
        <div className="min-w-0 flex-1">
          <h3 className="font-semibold">{t("Аудит профилей и инструментов","Profile and toolchain audit")}</h3>
          <p className="text-xs text-[var(--text-secondary)] mt-1">{t("Текущий пользователь, вложенные профили агентов и кэши пакетов. Без удаления и остановки процессов.", "Current user, nested agent profiles and package caches. No deletion or process termination.")}</p>
        </div>
        <WinUIButton disabled={scanning} variant="primary" onClick={scan}>{report?t("Повторить аудит","Repeat audit"):t("Проверить профили","Audit profiles")}</WinUIButton>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <input className={field+" flex-1 min-w-52"} disabled={scanning} value={folder} onChange={e=>setFolder(e.target.value)}
          placeholder={t("Папки проектов через точку с запятой, например D:\\Projects; G:\\work","Optional project directories, e.g. D:\\Projects; G:\\work")} />
        <label className="text-xs flex items-center gap-2">{t("Без изменений","Inactive")}
          <select className={field} value={days} onChange={e=>{setDays(Number(e.target.value));setLimit(pageSize);}}>
            {[14,21,30,60,90].map(n=><option key={n} value={n}>{n} {t("дн.","days")}</option>)}
          </select>
        </label>
      </div>
      <p className="text-xs text-[var(--text-secondary)]">{t("Проверяем .nvmrc, .node-version и rust-toolchain(.toml) до 10 уровней. Если поле пустое, проверяем стандартные папки проектов в домашнем каталоге.", "Checks .nvmrc, .node-version and rust-toolchain(.toml) up to 10 levels deep. Defaults to common project folders in your home.")}</p>
      {error && <p role="alert" className="text-xs text-[var(--danger-fill)] break-all">{error}</p>}
    </Card>
    {scanning && <LiveScanProgressWidget scanType="profile_audit" title={t("Проверка профилей и активности","Checking profiles and activity")}
      subtitle={t("Прогресс приблизительный. Сравнение может занять несколько минут.", "Approximate progress. Comparison may take several minutes.")}
      showCancel={!!cancel} onCancel={cancel} />}
    {!scanning && !report && <Card className="space-y-2 text-sm">
      <SectionTitle>{t("Первый замер","First scan")}</SectionTitle>
      <p>{t("Сначала вы увидите размеры и признаки активности. При повторе появятся изменения с прошлого замера, в том числе рост журналов.", "See sizes and current activity first. Repeat the scan to track changes and log growth.")}</p>
      <p className="text-[var(--text-secondary)]">{t("На диске остаются только размеры, отметки времени и отпечатки метаданных. Историю чатов и содержимое журналов аудит не читает.", "Only sizes, timestamps and metadata fingerprints are stored. The audit does not read chat or log contents.")}</p>
    </Card>}
    {report && !scanning && <>
      <div className="grid gap-3 sm:grid-cols-3">
        <StatCard label={t("В профилях","Profile files")} value={size(bytes)} hint={stamp(now)} />
        <StatCard label={t("На проверку","For review")} value={items.filter(needsReview).length} hint={t("Возраст от ","Age ≥ ")+days+t(" дн. · без автоочистки"," days · manual review")} />
        <StatCard label={t("Прирост журналов","Log growth")} value={items.some(r=>r.kind==="logs" && r.previous_at!=null) ? signed(growth) : "—"}
          hint={t("Только выросшие группы", "Positive changes only")} tone={growth>0?"warning":"neutral"}/>
      </div>
      {!report.history_saved && <p role="alert">{t("Историю сохранить не удалось. Проверьте доступ к каталогу приложения.", "Could not save history. Check the app data directory.")}</p>}
      <Card className="space-y-2">
        <SectionTitle>{t("Где занято место","Storage by profile")}</SectionTitle>
        {profiles.map(([key,p])=><details key={key} className="border-t border-[var(--border-divider)] py-1.5 text-sm">
          <summary className="cursor-pointer break-all"><strong>{friendly(key)}</strong> · {size(p.bytes)} · {p.files.toLocaleString()} {t("файлов","files")}</summary>
          <div className="mt-2 space-y-1 max-h-56 overflow-auto">
            {Object.entries(p.areas).sort((a,b)=>b[1]-a[1]).slice(0,30).map(([area,n])=>
              <div key={area} className="grid grid-cols-[1fr_20%_100px] items-center gap-3 text-xs">
                <span className="truncate" title={area}>{area || t("Файлы в корне","Root files")}</span>
                <ProgressBar value={n*100/Math.max(1,p.bytes)} /><span className="text-right tabular-nums">{size(n)}</span>
              </div>)}
          </div>
        </details>)}
        <p className="text-xs text-[var(--text-secondary)]">{t("До 30 крупнейших разделов в каждом профиле. Размеры логические. Пропущены ссылки и облачные объекты","Up to 30 sections per profile. Logical sizes. Links or cloud entries skipped")} {report.skipped} · {t("Ошибки доступа","Read errors")} {report.errors} · {t("Файлы версий","Version files")} {report.manifests} · {t("Не проверены","Unchecked")} {report.pin_errors}</p>
      </Card>
      <Card>
        <details>
          <summary className="cursor-pointer font-semibold text-sm">{t("Сравнение кэшей npm и Cargo","Compare npm and Cargo caches")} ({report.matches.length})</summary>
          <p className="text-xs text-[var(--text-secondary)] my-2">{t("Совпали относительный путь и размер. Содержимое не сравнивалось. Общие жёсткие ссылки исключены. Это не оценка освобождения места.", "Matches by relative path and size only. Contents unverified. Hard links excluded. Not an estimate of savings.")}</p>
          {report.matches.map(m=><div className="text-xs py-2 border-t border-[var(--border-divider)]" key={m.first+"|"+m.second}>
            <b>{size(m.bytes)} · {m.files.toLocaleString()} {t("файлов","files")}</b>
            <div className="font-code break-all select-text">{m.first}<br/>{m.second}</div>
          </div>)}
          {report.comparison_limited && <p>{t("Сравнение частичное","Partial comparison")}</p>}
        </details>
      </Card>
      <p className="text-xs text-[var(--text-secondary)]">{t("Возраст считается по самому свежему созданию или изменению файла. Даты не показывают чтение или использование. Связанный процесс — повод отложить действие, а не подтверждение блокировки.", "Age uses the newest creation or modification. Access may not change timestamps. A related process is a caution, not proof of a lock.")} {!compared && t("Это первый замер.", "First observation.")}</p>
      <FilterTabs items={filters.map(([id,label,fn])=>({id,label,count:inScope.filter(fn).length}))} value={group} onChange={v=>{setGroup(v);setLimit(pageSize);}} />
      <div className="flex gap-2 flex-wrap items-center">
        <select className={field} value={user} onChange={e=>{setUser(e.target.value);setLimit(pageSize);}}>
          <option value="">{t("Все профили","All profiles")}</option>
          {profileNames.map(p=><option value={p} key={p}>{friendly(p)}</option>)}
        </select>
        <input className={field+" flex-1"} value={search} onChange={e=>{setSearch(e.target.value);setLimit(pageSize);}} placeholder={t("Приложение или путь","App or path")} />
        <label className="text-xs flex gap-1 items-center"><input type="checkbox" checked={oldOnly} onChange={e=>setOldOnly(e.target.checked)}/>{t("Только от ","Only ≥ ")}{days} {t("дн.","days")}</label>
        <Badge>{rows.length}</Badge>
      </div>
      {!rows.length && <p className="text-sm">{t("Нет совпадений. Для сравнения нужны два замера.", "No matches. Comparison requires two scans.")}</p>}
      {rows.slice(0,limit).map(r=>{
        const status=auditStatus(r,now,days);
        const portion=days===14?r.older14:days===21?r.older21:null;
        return <Card key={r.path} className="space-y-2">
          <div className="flex flex-wrap justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <b className="text-sm">{names[r.kind][lang]}</b>
              <Badge tone={status==="protected"?"accent":status==="active"||status==="incomplete"?"warning":"neutral"}>{statusNames[status][lang]}</Badge>
              <span className="text-xs text-[var(--text-secondary)]">{friendly(r.profile)}</span>
            </div>
            <strong className="text-sm tabular-nums">{size(r.bytes)} {r.previous_bytes!=null && <Badge tone={delta(r)>0?"warning":"neutral"}>{signed(delta(r))}</Badge>}</strong>
          </div>
          <div className="break-all text-xs font-code select-text">{r.path}</div>
          {r.kind === "docker" && <div className="text-xs text-[var(--text-secondary)] break-all">
            {report.docker_wsl?.length ? report.docker_wsl.map(d=><div key={d.base}>
              <div>{t("Регистрация Docker в WSL", "Docker registration in WSL")} · {d.base}</div>
              {d.nearby_disk && <div>{t("Рядом с регистрацией", "Near registration")} · {d.nearby_disk} {d.bytes!=null && size(d.bytes)}</div>}
            </div>) : t("Регистрация WSL не подтверждена.", "WSL registration not verified.")}
            {t(" Фактическое подключение образа не проверено.", " The mounted disk was not verified.")}
          </div>}
          <div className="flex gap-1 flex-wrap">{r.signals.map(s=><Badge key={s} tone="warning">{signs[s][lang]}</Badge>)}</div>
          {r.references?.length ? <details className="text-xs">
            <summary className="cursor-pointer">{t("Файлы привязки версии (до 5)", "Version pins (up to 5)")}</summary>
            {r.references.map(p=><div className="font-code break-all select-text" key={p}>{p}</div>)}
          </details> : null}
          <p className="text-xs text-[var(--text-secondary)]">
            {r.modified ? t("Последняя запись ", "Last write ") + stamp(r.modified) : t("Дата неизвестна","Unknown date")}
            {r.modified>0 && " · "+inactive(r,now)+t(" дн. без новых файлов и записей", " days since creation or write")}
            {portion!=null && " · "+t("От ","At least ")+days+t(" дн. "," days ")+size(portion)}
          </p>
          {r.previous_at!=null && <p className="text-xs">{t("Сравнение с ","Compared with ")}{stamp(r.previous_at)} · {t("Без изменений по замерам ","Unchanged across scans for ")}{daysSince(now,r.stable_since)} {t("дн.","days")}</p>}
          <div className="flex items-center gap-3 justify-between">
            <p className="text-xs">{recommendation(r,ru)}</p>
            <WinUIButton className="shrink-0" size="sm" onClick={()=>show(r.path)}>{t("В проводнике","Reveal")}</WinUIButton>
          </div>
        </Card>;
      })}
      {rows.length>limit && <WinUIButton onClick={()=>setLimit(limit+pageSize)}>{t("Показать ещё","Show more")}</WinUIButton>}
    </>}
  </div>;
}
