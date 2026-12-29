import { useState } from "react";
import { useI18nStore } from "@/i18n";
import { Card, SectionTitle } from "@/components/ui";
import { WinUIButton } from "@/components/winui/WinUIButton";

type Change = { path: string; bytes: number; delta: number | null; growing: boolean };
type Period = { days: number; since: number; used_delta: number; changes: Change[] };
export type Trends = { captured: number; free: number; days_left: number | null; windows: Period[] };

export function DriveTrends({ data, size, reveal }: {
  data: Trends; size: (n: number) => string; reveal: (path: string) => void;
}) {
  const ru = useI18nStore((s) => s.locale === "ru");
  const t = (r: string, e: string) => ru ? r : e;
  const date = (seconds: number) => new Date(seconds * 1000).toLocaleString(ru ? "ru-RU" : "en-US");
  const signed = (n: number) => (n > 0 ? "+" : n < 0 ? "−" : "") + size(Math.abs(n));
  const [selected, setSelected] = useState(0);
  const [limit, setLimit] = useState(6);
  const period = data.windows.find((w) => w.days === selected) ?? data.windows[0];
  return <Card className="space-y-3">
    <div className="flex flex-wrap justify-between gap-2">
      <SectionTitle>{t("Динамика диска", "Drive trends")}</SectionTitle>
      <span className="text-xs">{date(data.captured)} · {t("Свободно ", "Free ")}{size(data.free)}</span>
    </div>
    {data.days_left != null && <p className="text-sm font-semibold">
      {t("При сохранении темпа свободного места хватит примерно на ", "At the current rate, free space may last about ")}
      {Math.ceil(data.days_left)} {t("дн.", "days")}
    </p>}
    {!period ? <p className="text-xs">{t("Первый снимок сохранён. Повторите полный анализ диска после работы.", "Baseline saved. Review the full drive again after work.")}</p> : <>
      <div className="flex gap-2 flex-wrap">
        {[0, 1, 7, 30].map((days) => <button key={days} aria-pressed={period.days === days}
          disabled={!data.windows.some((w) => w.days === days)}
          onClick={() => { setSelected(days); setLimit(6); }}
          className="text-xs border border-[var(--border-card)] rounded-md px-3 py-1.5 aria-pressed:border-[var(--accent)] disabled:opacity-40">
          {days ? days + t(" дн.", " days") : t("С прошлого замера", "Since last scan")}
        </button>)}
      </div>
      <p className="text-sm tabular-nums">{t("Изменение занятого места с ", "Used space change since ")}{date(period.since)} · <strong>{signed(period.used_delta)}</strong></p>
      <div className="space-y-1">{period.changes.slice(0, limit).map((c) =>
        <button key={c.path} title={c.path} onClick={() => reveal(c.path)}
          className="w-full flex gap-3 justify-between text-xs text-left hover:text-[var(--accent-text)]">
          <span className="truncate">{c.path}</span>
          <span className="shrink-0 tabular-nums">
            {c.growing && t("Растёт повторно · ", "Growing again · ")}
            {c.delta === null ? t("Впервые в сравнении · ", "New to comparison · ") + size(c.bytes) : signed(c.delta)}
          </span>
        </button>)}</div>
      {period.changes.length > limit && <WinUIButton size="sm" onClick={() => setLimit(limit + 10)}>{t("Ещё изменения", "More changes")}</WinUIButton>}
      <p className="text-xs text-[var(--text-secondary)]">{t(
        "В списке до 100 изменений среди найденных объектов. Новый объект мог раньше не попадать в отчёт. Размеры папок пересекаются. Нажмите на путь, чтобы открыть его в проводнике.",
        "Up to 100 changes among current findings. New entries may have been outside prior results. Folder sizes overlap. Select a path to reveal it.")}</p>
    </>}
  </Card>;
}
