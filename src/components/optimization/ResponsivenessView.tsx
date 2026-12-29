import React, { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18nStore } from "@/i18n";
import { toast } from "@/stores/toast-store";
import { WinUIButton } from "@/components/winui/WinUIButton";
import { Badge, Card, ProgressBar, SectionTitle, StatCard } from "@/components/ui";
import {
  ArrowClockwise20Regular,
  ArrowUndo20Regular,
  CheckmarkCircle20Filled,
  Flash20Regular,
  Gauge20Regular,
  Layer20Regular,
  Sparkle20Regular,
} from "@fluentui/react-icons";

interface TopMemoryApp {
  name: string;
  processCount: number;
  memoryBytes: number;
  protected: boolean;
}

interface MemoryPressureSnapshot {
  timestamp: number;
  totalBytes: number;
  availableBytes: number;
  availPct: number;
  commitUsedBytes: number;
  commitLimitBytes: number;
  commitPct: number;
  pagesInPerSec: number;
  pagefileUsedBytes: number | null;
  level: "low" | "moderate" | "high";
  topApps: TopMemoryApp[];
}

interface RamReleaseResult {
  trimmedProcesses: number;
  excludedProcesses: number;
  availableBeforeBytes: number;
  availableAfterBytes: number;
  reclaimedBytes: number;
  foregroundExcluded: string | null;
}

interface ResponsivenessItem {
  id: string;
  title: string;
  evidence: string;
  impact: number;
  note: string;
  state: "applied" | "available" | "na";
  detail: string;
  code: string;
}

interface TuneJournalEntry {
  id: string;
  tweak: string;
  title: string;
  summary: string;
  appliedAt: number;
  undoneAt: number | null;
  undoNote: string | null;
}

interface ResponsivenessOverview {
  items: ResponsivenessItem[];
  goodChips: string[];
  journal: TuneJournalEntry[];
}

interface TuneActionResult {
  id: string;
  ok: boolean;
  message: string;
  entryId: string | null;
}

function fmtGb(bytes: number, ru: boolean): string {
  if (!bytes) return ru ? "0 ГБ" : "0 GB";
  const gb = bytes / (1024 * 1024 * 1024);
  if (gb >= 1) return `${gb.toFixed(1)} ${ru ? "ГБ" : "GB"}`;
  return `${Math.round(bytes / (1024 * 1024))} ${ru ? "МБ" : "MB"}`;
}

export const ResponsivenessView: React.FC<{ refreshToken?: number }> = ({ refreshToken = 0 }) => {
  const { locale } = useI18nStore();
  const ru = locale === "ru";

  const [pressure, setPressure] = useState<MemoryPressureSnapshot | null>(null);
  const [overview, setOverview] = useState<ResponsivenessOverview | null>(null);
  const [loading, setLoading] = useState(false);
  const [trimmingRam, setTrimmingRam] = useState(false);
  const [reclaimingWsl, setReclaimingWsl] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);

  const loadAll = async () => {
    setLoading(true);
    try {
      const [p, o] = await Promise.all([
        invoke<MemoryPressureSnapshot>("read_memory_pressure_cmd"),
        invoke<ResponsivenessOverview>("get_responsiveness_overview_cmd"),
      ]);
      setPressure(p);
      setOverview(o);
    } catch (e) {
      toast.error(ru ? "Ошибка диагностики" : "Diagnostics failed", String(e));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    loadAll();
    const timer = window.setInterval(async () => {
      try {
        setPressure(await invoke<MemoryPressureSnapshot>("read_memory_pressure_cmd"));
      } catch {
        /* ignore background poll errors */
      }
    }, 3000);
    return () => window.clearInterval(timer);
  }, [refreshToken]);

  const handleReleaseRam = async () => {
    setTrimmingRam(true);
    try {
      const res = await invoke<RamReleaseResult>("release_ram_working_sets_cmd", {
        skipForeground: true,
      });
      toast.success(
        ru ? "Рабочие наборы RAM сжаты" : "RAM working sets trimmed",
        ru
          ? `Освобождено ${fmtGb(res.reclaimedBytes, true)} · процессов: ${res.trimmedProcesses}${res.foregroundExcluded ? ` (активное окно ${res.foregroundExcluded} защищено)` : ""}`
          : `Reclaimed ${fmtGb(res.reclaimedBytes, false)} · processes: ${res.trimmedProcesses}`
      );
      setPressure(await invoke<MemoryPressureSnapshot>("read_memory_pressure_cmd"));
    } catch (e) {
      toast.error(ru ? "Ошибка сброса RAM" : "RAM trim failed", String(e));
    } finally {
      setTrimmingRam(false);
    }
  };

  const handleReclaimWsl = async () => {
    setReclaimingWsl(true);
    try {
      const msg = await invoke<string>("reclaim_wsl_page_cache_cmd");
      toast.success(ru ? "Кэш WSL2 сброшен" : "WSL2 cache dropped", msg);
      setPressure(await invoke<MemoryPressureSnapshot>("read_memory_pressure_cmd"));
    } catch (e) {
      toast.error(ru ? "WSL2 недоступен" : "WSL2 unavailable", String(e));
    } finally {
      setReclaimingWsl(false);
    }
  };

  const handleApplyTweak = async (id: string) => {
    setBusyId(id);
    try {
      const res = await invoke<TuneActionResult>("apply_responsiveness_tweak_cmd", { id });
      if (res.ok) {
        toast.success(ru ? "Твик применён" : "Tweak applied", res.message);
      } else {
        toast.error(ru ? "Не удалось применить" : "Apply failed", res.message);
      }
      await loadAll();
    } catch (e) {
      toast.error(ru ? "Ошибка" : "Error", String(e));
    } finally {
      setBusyId(null);
    }
  };

  const handleUndo = async (entryId: string) => {
    setBusyId(entryId);
    try {
      const res = await invoke<TuneActionResult>("undo_responsiveness_entry_cmd", { entryId });
      toast.success(ru ? "Изменение отменено" : "Change undone", res.message);
      await loadAll();
    } catch (e) {
      toast.error(ru ? "Ошибка отката" : "Undo failed", String(e));
    } finally {
      setBusyId(null);
    }
  };

  const pressureLabel = (lvl?: "low" | "moderate" | "high") => {
    if (lvl === "high") return ru ? "Высокое" : "High";
    if (lvl === "moderate") return ru ? "Среднее" : "Moderate";
    return ru ? "Низкое" : "Low";
  };

  const pressureTone = (lvl?: "low" | "moderate" | "high") =>
    lvl === "high" ? "danger" : lvl === "moderate" ? "warning" : "success";

  return (
    <div className="space-y-4">
      {/* Memory Pressure & Safe RAM Trim */}
      <SectionTitle
        action={
          <div className="flex items-center gap-2 flex-wrap">
            <WinUIButton
              variant="primary"
              size="sm"
              onClick={handleReleaseRam}
              disabled={trimmingRam}
              icon={<Sparkle20Regular className={`w-4 h-4 ${trimmingRam ? "animate-spin" : ""}`} />}
            >
              {ru ? "Безопасно освободить RAM" : "Safe RAM Release"}
            </WinUIButton>
            <WinUIButton
              variant="standard"
              size="sm"
              onClick={handleReclaimWsl}
              disabled={reclaimingWsl}
              icon={<Flash20Regular className="w-4 h-4" />}
            >
              {ru ? "Сбросить кэш WSL2" : "Drop WSL2 Cache"}
            </WinUIButton>
            <WinUIButton
              variant="subtle"
              size="sm"
              onClick={loadAll}
              disabled={loading}
              icon={<ArrowClockwise20Regular className={`w-4 h-4 ${loading ? "animate-spin" : ""}`} />}
            >
              {ru ? "Обновить" : "Refresh"}
            </WinUIButton>
          </div>
        }
      >
        {ru ? "Давление памяти (Memory Pressure) и быстрый сброс RAM" : "Memory Pressure & Safe RAM Trim"}
      </SectionTitle>

      <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
        <StatCard
          label={ru ? "Давление памяти" : "Memory Pressure"}
          value={pressureLabel(pressure?.level)}
          hint={
            ru
              ? "Commit + доступная RAM + подкачка с диска"
              : "Commit + available RAM + hard page faults"
          }
          icon={<Gauge20Regular />}
          tone={pressureTone(pressure?.level)}
        />
        <StatCard
          label={ru ? "Доступно RAM" : "Available RAM"}
          value={
            pressure
              ? `${fmtGb(pressure.availableBytes, ru)} / ${fmtGb(pressure.totalBytes, ru)}`
              : "—"
          }
          hint={pressure ? `${pressure.availPct.toFixed(0)}% свободно` : ""}
          icon={<Layer20Regular />}
        />
        <StatCard
          label={ru ? "Commit (RAM + Pagefile)" : "Committed Memory"}
          value={pressure ? `${pressure.commitPct.toFixed(0)}%` : "—"}
          hint={
            pressure
              ? `${fmtGb(pressure.commitUsedBytes, ru)} / ${fmtGb(pressure.commitLimitBytes, ru)}`
              : ""
          }
          icon={<Flash20Regular />}
          tone={
            (pressure?.commitPct ?? 0) >= 90
              ? "danger"
              : (pressure?.commitPct ?? 0) >= 75
              ? "warning"
              : "neutral"
          }
        />
        <StatCard
          label={ru ? "Чтение страниц с диска" : "Pages Input / sec"}
          value={pressure ? `${pressure.pagesInPerSec.toFixed(0)} /с` : "—"}
          hint={
            pressure?.pagefileUsedBytes
              ? `${ru ? "Файл подкачки" : "Pagefile"}: ${fmtGb(pressure.pagefileUsedBytes, ru)}`
              : ru
              ? "Жёсткие промахи страниц (PDH)"
              : "Hard page faults (PDH)"
          }
          icon={<Sparkle20Regular />}
        />
      </div>

      {pressure && pressure.topApps.length > 0 && (
        <Card className="space-y-2.5">
          <div className="flex items-center justify-between">
            <span className="text-xs font-semibold text-[var(--text-primary)]">
              {ru ? "Топ потребителей RAM сейчас" : "Top RAM consumers right now"}
            </span>
            <span className="text-xs text-[var(--text-muted)]">
              {ru
                ? "Сброс RAM (EmptyWorkingSet) затрагивает только ваши процессы и пропускает активное окно"
                : "Safe RAM release trims only same-user processes and skips the foreground window"}
            </span>
          </div>
          <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
            {pressure.topApps.map((app) => {
              const pct = pressure.totalBytes > 0 ? (app.memoryBytes / pressure.totalBytes) * 100 : 0;
              return (
                <div
                  key={app.name}
                  className="rounded-md border border-[var(--border-card)] bg-[var(--fill-subtle)] px-3 py-2 space-y-1"
                >
                  <div className="flex items-center justify-between gap-2 text-xs">
                    <span className="font-semibold text-[var(--text-primary)] truncate">
                      {app.name}
                      {app.processCount > 1 ? ` ×${app.processCount}` : ""}
                    </span>
                    <span className="font-mono text-[var(--text-secondary)] shrink-0">
                      {fmtGb(app.memoryBytes, ru)}
                    </span>
                  </div>
                  <ProgressBar value={Math.min(100, pct * 2.5)} />
                </div>
              );
            })}
          </div>
        </Card>
      )}

      {/* Good chips */}
      {overview && overview.goodChips.length > 0 && (
        <div className="flex items-center gap-2 flex-wrap">
          {overview.goodChips.map((chip) => (
            <Badge key={chip} tone="success">
              <CheckmarkCircle20Filled className="w-3.5 h-3.5" />
              {chip}
            </Badge>
          ))}
        </div>
      )}

      {/* Reversible Dev Responsiveness Tweaks */}
      <SectionTitle>
        {ru
          ? "Обратимые твики отзывчивости разработчика (с журналом Undo)"
          : "Reversible Developer Responsiveness Tweaks (with Undo)"}
      </SectionTitle>

      <Card padded={false} className="overflow-hidden">
        <div className="divide-y divide-[var(--border-divider)]">
          {(overview?.items ?? []).map((item) => (
            <div
              key={item.id}
              className="px-4 py-3 flex flex-col lg:flex-row lg:items-center justify-between gap-3 hover:bg-[var(--fill-subtle)]"
            >
              <div className="min-w-0 flex-1 space-y-1">
                <div className="flex items-center gap-2 flex-wrap">
                  <span className="text-sm font-semibold text-[var(--text-primary)]">{item.title}</span>
                  {item.state === "applied" ? (
                    <Badge tone="success">{ru ? "Применено" : "Applied"}</Badge>
                  ) : item.state === "available" ? (
                    <Badge tone="accent">{ru ? "Доступно" : "Available"}</Badge>
                  ) : (
                    <Badge>{ru ? "Не применимо" : "N/A"}</Badge>
                  )}
                  <Badge>{item.note}</Badge>
                </div>
                <p className="text-xs text-[var(--text-secondary)]">{item.evidence}</p>
                <p className="text-xs text-[var(--text-muted)]">{item.detail}</p>
                <pre className="mt-1 rounded bg-[var(--bg-input)] border border-[var(--border-card)] px-2.5 py-1.5 font-mono text-[11px] text-[var(--text-secondary)] overflow-x-auto select-text">
                  {item.code}
                </pre>
              </div>
              <div className="shrink-0">
                <WinUIButton
                  variant={item.state === "available" ? "primary" : "standard"}
                  size="sm"
                  disabled={item.state !== "available" || busyId !== null}
                  onClick={() => handleApplyTweak(item.id)}
                >
                  {item.state === "applied"
                    ? ru
                      ? "Уже настроено"
                      : "Applied"
                    : ru
                    ? "Применить"
                    : "Apply"}
                </WinUIButton>
              </div>
            </div>
          ))}
        </div>
      </Card>

      {/* Undo Journal */}
      {overview && overview.journal.length > 0 && (
        <>
          <SectionTitle>{ru ? "Журнал изменений (откат в 1 клик)" : "Change Journal (1-Click Undo)"}</SectionTitle>
          <Card padded={false} className="overflow-hidden">
            <div className="divide-y divide-[var(--border-divider)]">
              {overview.journal.slice(0, 15).map((entry) => (
                <div
                  key={entry.id}
                  className="px-4 py-2.5 flex flex-col sm:flex-row sm:items-center justify-between gap-2"
                >
                  <div className="min-w-0 flex-1 space-y-0.5">
                    <div className="flex items-center gap-2 flex-wrap">
                      <span className="text-xs font-semibold text-[var(--text-primary)]">{entry.title}</span>
                      {entry.undoneAt ? (
                        <Badge>{ru ? "Откачено" : "Undone"}</Badge>
                      ) : (
                        <Badge tone="success">{ru ? "Активно" : "Active"}</Badge>
                      )}
                    </div>
                    <p className="text-xs text-[var(--text-secondary)]">
                      {entry.undoNote || entry.summary}
                    </p>
                  </div>
                  {!entry.undoneAt && (
                    <WinUIButton
                      variant="standard"
                      size="sm"
                      disabled={busyId !== null}
                      onClick={() => handleUndo(entry.id)}
                      icon={<ArrowUndo20Regular className="w-3.5 h-3.5" />}
                    >
                      {ru ? "Откатить" : "Undo"}
                    </WinUIButton>
                  )}
                </div>
              ))}
            </div>
          </Card>
        </>
      )}
    </div>
  );
};

export default ResponsivenessView;
