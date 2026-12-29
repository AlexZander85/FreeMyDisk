import { invoke } from "@tauri-apps/api/core";
import { amount, type Advice, type WindowsAudit } from "./recommendations";

export type Evidence = {
  bytes: number; files: number; newest: number; recent_files: number; recent_bytes: number;
  errors: number; skipped: number; sampled: number; owners: string[]; signals: string[];
  examples?: Record<string,string>;
  checked_at: number;
  git: { changed: number; unlisted: number; absent: number; skipped: number; locked: boolean;
    branch_facts: { staged: boolean | null; merged: boolean | null; local_only: number | null; base: string | null } | null;
  } | null;
};
export type Decision = {
  verdict: "keep" | "wait" | "unknown" | "manual" | "managed";
  evidence: string[];
  checked: number;
};
const flags: Record<string, [string,string]> = {
  protected:["Защищённая область","Protected location"],
  running:["Из этой папки запущена программа","Executable running from this location"],
  related:["Работает связанный инструмент. Прямое использование не доказано","Related tool running. Direct use unconfirmed"],
  local:["Найдены признаки локальных настроек или ключей","Local configuration or key markers found"],
  metadata:["Даты файлов недоступны или некорректны","File dates unavailable or invalid"],
  updating:["Есть признаки обновления","Update markers present"],
  lock_marker:["Найден файл блокировки. Он мог остаться после завершения задачи","Lock marker found. It could be stale"],
  repo:["Обнаружено рабочее дерево или репозиторий","Checkout or repository detected"],
  manifest:["Есть файлы описания проекта","Project manifest found"],
  state:["Есть признаки пользовательских данных, базы или истории","User data, database or history markers found"],
  limit:["Достигнут лимит обхода. Часть данных не проверена","Scan limit reached. Coverage is partial"],
  git_unknown:["Не удалось подтвердить состояние Git","Git state unverified"],
  git_lock:["Обнаружена блокировка или операция Git","Git lock or operation detected"],
  tracked:["Индекс Git содержит эти данные или не читается","Git tracks these data or the index is unreadable"],
  not_ignored:["Git не игнорирует этот путь","Path is not ignored by Git"],
  ignored:["Git игнорирует путь. Это не гарантирует восстановление","Ignored by Git. Recovery is not guaranteed"],
  identity_unknown:["Не удалось подтвердить идентичность файла или папки","File or directory identity unavailable"],
  shared:["Обнаружены жёсткие ссылки. Часть места может остаться занятой","Hard links found. Some space may stay allocated"],
  busy:["Windows обнаружила использование файлов","Windows detected file use"],
  lock_unknown:["Открытые файлы не удалось проверить","Unable to check file usage"],
  cache_tag:["Подтверждена сигнатура CACHEDIR.TAG","CACHEDIR.TAG signature verified"],
  process_unknown:["Сведения о процессах недоступны","Process details unavailable"],
  replaced:["Объект сменился во время проверки","Object replaced during inspection"],
  changing:["Состав, размер или даты файлов изменились за время проверки","File paths, sizes or dates changed during inspection"],
  different:["Состав или размер расходится с исходным отчётом","Contents or size differ from source report"],
};
const retain = ["protected","running","busy","local","repo","state","manifest","tracked","git_lock","updating"];
const uncertain = ["metadata","limit","identity_unknown","shared","lock_unknown","git_unknown","not_ignored","process_unknown","replaced","different","lock_marker"];
export function decide(row:Advice, data:Evidence, days:number, ru:boolean): Decision {
  const t=(a:string,b:string)=>ru?a:b;
  const has=(set:string[])=>data.signals.some(s=>set.includes(s));
  const at = data.newest ? new Date(data.newest*1000).toLocaleString(ru?"ru-RU":"en-US") : t("неизвестно","unknown");
  const items = [
    t("Второй проход","Second pass")+" · "+data.files+t(" файлов · "," files · ")+amount(data.bytes),
    t("Последнее создание или изменение","Latest creation or modification")+" · "+at,
    t("За последние ","Within ")+days+t(" дн. · "," days · ")+data.recent_files+t(" файлов · "," files · ")+amount(data.recent_bytes),
    t("Проверено на открытые файлы выборочно","Sampled for open handles")+" · "+data.sampled,
  ];
  if (data.errors || data.skipped) items.push(t("Ошибки / пропуски за два прохода","Errors / skips in both passes")+" · "+data.errors+" / "+data.skipped);
  if (data.owners.length) items.push(t("Процессы","Processes")+" · "+data.owners.join(", "));
  if (data.examples?.newest) items.push(t("Последний изменённый файл","Latest file")+" · "+data.examples.newest);
  for (const s of data.signals) {
    const example=data.examples?.[s];
    items.push((flags[s]?.[ru?0:1] ?? s)+(example ? " · "+example : ""));
  }
  if (!data.signals.includes("changing") && !data.errors && !data.skipped && !data.signals.includes("limit")) {
    items.push(t("Метаданные совпали в обоих проходах","File metadata matched across both passes"));
  }
  const git=data.git;
  if (git) {
    const facts=git.branch_facts;
    const yes=(v?:boolean|null)=>v==null?"?":v?t("да","yes"):t("нет","no");
    items.push(t("Git · отличаются / вне индекса / отсутствуют / пропущены","Git · differing / unlisted / missing / skipped")+" · "+
      [git.changed,git.unlisted,git.absent,git.skipped].join(" / "));
    if (git.locked) items.push(flags.git_lock[ru?0:1]);
    items.push(t("Подготовленные изменения","Staged changes")+" · "+yes(facts?.staged),
      t("Коммиты вне известных удалённых веток","Commits outside known remote refs")+" · "+(facts?.local_only ?? "?"),
      t("HEAD входит в историю ","HEAD contained in ")+(facts?.base ?? "?")+" · "+yes(facts?.merged),
      t("Проверены локальные ссылки. Содержимое рабочих файлов не сравнивалось.","Local refs only. Working file contents were not compared."));
  }
  let verdict:Decision["verdict"]="manual";
  if (row.risk==="hold" || git || has(retain)) verdict="keep";
  else if (data.signals.includes("changing") || data.signals.includes("related")) verdict="wait";
  else if (row.risk==="unknown" || has(uncertain) || data.signals.some(s=>!Object.hasOwn(flags,s)) ||
    data.bytes!==row.bytes || !data.files || !data.newest || !data.sampled || data.skipped || data.errors) verdict="unknown";
  else if (row.risk==="recent" || data.recent_files || data.checked_at-data.newest<days*86400) verdict="wait";
  else if (row.cache && (row.risk==="managed" || data.signals.includes("cache_tag"))) verdict="managed";
  if (row.risk==="hold") items.push(t("Сохраняется ограничение исходного отчёта","Original protection still applies"));
  return {verdict,evidence:items,checked:data.checked_at};
}

export async function inspect(row:Advice,days:number,ru:boolean): Promise<Decision> {
  const t=(a:string,b:string)=>ru?a:b;
  const result=(verdict:Decision["verdict"],...evidence:string[]):Decision=>({verdict,evidence,checked:Date.now()/1000});
  const refresh=t("Нет подтверждения в новой проверке. Обновите отчёт Windows.","Not confirmed by the new check. Refresh the Windows report.");
  if (row.handler) {
    const estimates=await invoke<WindowsAudit["estimates"]>("scan_volume_caches");
    const e=estimates.find(item=>item.kind===row.handler);
    if (!e) return result("unknown",refresh);
    if (e.needs_admin || e.status==="needs_admin") return result("unknown",t("Требуются права администратора.","Administrator rights required."));
    if (e.status==="empty" || (e.status==="ready" && !e.bytes)) return result("wait",t("Windows не обнаружила кандидатов.","Windows found no candidates."));
    if (e.status!=="ready") return result("unknown",refresh);
    const rollback=["previous_installations","temporary_setup_files"].includes(e.kind);
    return result(rollback || row.risk==="hold"?"keep":"managed", t("Повторная оценка Windows","Updated Windows estimate")+" · "+amount(e.bytes));
  }
  if (row.driver) {
    const driver=row.driver;
    const report=await invoke<WindowsAudit["drivers"]>("scan_superseded_drivers");
    const v=report.groups.filter(g=>g.original===driver.original).flatMap(g=>g.versions)
      .find(v=>v.published===driver.published && v.version===driver.version);
    if (!report.supported || !v) return result("unknown",refresh);
    return result("keep",driver.published+" · "+v.version,v.in_use?t("Назначен подключённому устройству.","Assigned to a connected device."):
      t("Отсутствие использования отключёнными устройствами не подтверждено.","Use by disconnected devices cannot be ruled out."));
  }
  if (!row.path) return result("unknown",refresh);
  const data=await invoke<Evidence>("inspect_recommendation",{source:row.source,path:row.path,days});
  return decide(row,data,days,ru);
}
