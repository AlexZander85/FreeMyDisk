import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useScanProgressStore } from "@/stores/scan-progress-store";
import { LiveScanProgressWidget } from "@/components/shared/LiveScanProgressWidget";
import { WinUIButton } from "@/components/winui/WinUIButton";
import { inspect, type Decision } from "./decision";
import type { Advice } from "./recommendations";

const answers: Record<Decision["verdict"], [string,string]> = {
  keep: ["Нет. Сохраните объект", "No. Keep this item"],
  wait: ["Пока не удаляйте", "Do not remove yet"],
  unknown: ["Недостаточно данных для удаления", "Insufficient evidence for removal"],
  manual: ["Нужна ручная проверка", "Manual verification required"],
  managed: ["Можно рассмотреть штатную очистку", "Consider supported cleanup"],
};

export function DecisionPanel({ row, days, ru, close }: {
  row:Advice; days:number; ru:boolean; close:()=>void;
}) {
  const t = (r:string,e:string) => ru?r:e;
  const [result,setResult] = useState<Decision|null>(null);
  const [attempt,setAttempt] = useState(0);
  const [failed,setFailed] = useState(false);
  useEffect(()=>{
    let disposed=false;
    let pending=false;
    const run=async()=>{
      if (disposed) return;
      pending=true;
      if (row.path) useScanProgressStore.getState().resetProgress("recommendation");
      try {
        const fresh=await inspect(row,days,ru);
        if (!disposed) setResult(fresh);
      } catch {
        if (!disposed) setFailed(true);
      } finally {
        pending=false;
      }
    };
    queueMicrotask(()=>void run());
    return ()=>{
      disposed=true;
      if (pending && row.path) void invoke("cancel_active_scan",{kind:"recommendation"}).catch(console.error);
    };
  },[row,days,ru,attempt]);
  const pending = !result && !failed;
  return <div className="rounded-lg border border-[var(--border-card)] bg-[var(--fill-subtle)] p-3 space-y-2 text-sm" aria-live="polite">
    {pending && row.path && <LiveScanProgressWidget scanType="recommendation" showCancel={false}
      title={t("Повторная проверка файлов","Rechecking files")}
      subtitle={t("Два прохода, проверка процессов, блокировок и Git","Two passes, process, file usage and Git checks")} />}
    {pending && !row.path && <p>{t("Запрашиваю свежие данные Windows…","Requesting current Windows data…")}</p>}
    {failed && <p role="alert">{t("Проверка не завершилась. Не удаляйте объект. Обновите исходный отчёт и проверьте доступ к пути.","Check failed. Keep the item. Refresh the source report and check access.")}</p>}
    {result && <>
      <div className="flex gap-2 flex-wrap justify-between">
        <strong>{answers[result.verdict][ru?0:1]}</strong>
        <span className="text-xs text-[var(--text-secondary)]">{new Date(result.checked*1000).toLocaleString()}</span>
      </div>
      <ul className="list-disc pl-5 space-y-1 text-xs break-words">
        {result.evidence.map((line,i)=><li key={i}>{line}</li>)}
      </ul>
      {!!row.references?.length && <div className="text-xs">
        <strong>{t("Привязки из исходного отчёта","References in the source report")}</strong>
        {row.references.map((path)=><p key={path} className="break-all select-text font-code">{path}</p>)}
      </div>}
      <p className="text-xs">{result.verdict==="managed"
        ? t("Используйте только средства Windows или самого приложения. Не удаляйте папку вручную.","Use only Windows or application controls. Do not delete the folder manually.")
        : t("Если данные уникальны, сначала сохраните копию и проверьте её.","Back up unique data and verify the backup first.")}</p>
      {row.path && <p className="text-xs text-[var(--text-secondary)]">{t(
        "Сравниваются метаданные файлов. Открытые файлы проверяются выборочно. Фоновая задача может возобновиться после замера.",
        "Checks use file metadata and a sample of open files. Background tasks may resume later.")}</p>}
    </>}
    <div className="flex gap-2">
      {!pending && <WinUIButton size="sm" onClick={()=>{setResult(null);setFailed(false);setAttempt(n=>n+1);}}>{t("Проверить повторно","Check again")}</WinUIButton>}
      <WinUIButton size="sm" onClick={close}>{pending && row.path ? t("Остановить проверку","Cancel check") : t("Закрыть","Close")}</WinUIButton>
    </div>
  </div>;
}
