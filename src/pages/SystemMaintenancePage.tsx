import React, { useEffect, useState, useMemo } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18nStore, localizeMaintenanceTask } from "@/i18n";
import { WinUIButton } from "@/components/winui/WinUIButton";
import { Page, PageHeader, SectionTitle, Card, StatCard, Badge, riskTone, EmptyState, FilterTabs } from "@/components/ui";
import { RegistryAndSecurityView, DriveHealthView } from "@/components/maintenance/CareSecurityHealthView";
import {
  Wrench20Regular,
  Play20Regular,
  ArrowClockwise20Regular,
  Sparkle20Regular,
  CheckmarkCircle20Filled,
  Warning20Filled,
  ShieldCheckmark20Regular,
  Globe20Regular,
  Image20Regular,
  Search20Regular,
  Database20Regular,
  Pulse20Regular,
  Clock20Regular,
  DocumentText20Regular,
  Flash20Regular,
} from "@fluentui/react-icons";

export interface MaintenanceTask {
  id: string;
  title: string;
  description: string;
  category: string;
  risk_level: "Safe" | "Caution";
  recommended: boolean;
}

export interface TaskExecutionResult {
  task_id: string;
  success: boolean;
  message: string;
  duration_ms: number;
}

interface DriverPackage {
  published: string;
  version: string;
  date: string;
  size_bytes: number;
  keep: boolean;
  in_use: boolean;
}

interface DriverGroup {
  key: string;
  original: string;
  provider: string;
  class: string;
  versions: DriverPackage[];
  reclaimable_bytes: number;
}

interface DriverScanReport {
  supported: boolean;
  groups: DriverGroup[];
  total_superseded_count: number;
  total_reclaimable_bytes: number;
}

interface SquirrelOldVersion {
  app_name: string;
  version: string;
  newest_version: string;
  path: string;
  size_bytes: number;
  in_use: boolean;
}

function fmtBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} ГБ`;
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} МБ`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(0)} КБ`;
  return `${bytes} Б`;
}

export const SystemMaintenancePage: React.FC = () => {
  const { t, locale } = useI18nStore();
  const ru = locale === "ru";
  const [activeTab, setActiveTab] = useState<"tasks" | "care" | "health">("tasks");
  const [tasks, setTasks] = useState<MaintenanceTask[]>([]);
  const [loading, setLoading] = useState(false);
  const [runningTaskId, setRunningTaskId] = useState<string | null>(null);
  const [batchRunning, setBatchRunning] = useState(false);
  const [results, setResults] = useState<Record<string, TaskExecutionResult>>({});
  const [driverReport, setDriverReport] = useState<DriverScanReport | null>(null);
  const [squirrelOld, setSquirrelOld] = useState<SquirrelOldVersion[] | null>(null);
  const [deepScanning, setDeepScanning] = useState(false);
  const [deepStatus, setDeepStatus] = useState<string | null>(null);

  const loadTasks = async () => {
    setLoading(true);
    try {
      const res = await invoke<MaintenanceTask[]>("get_maintenance_tasks");
      setTasks(res);
    } catch (e) {
      console.error("Failed to load maintenance tasks:", e);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    loadTasks();
  }, []);

  const handleRunTask = async (taskId: string) => {
    setRunningTaskId(taskId);
    try {
      const res = await invoke<TaskExecutionResult>("run_maintenance_task", { taskId });
      setResults((prev) => ({ ...prev, [taskId]: res }));
    } catch (e) {
      console.error(`Failed to execute task ${taskId}:`, e);
      setResults((prev) => ({
        ...prev,
        [taskId]: {
          task_id: taskId,
          success: false,
          message: `Execution failed: ${e}`,
          duration_ms: 0,
        },
      }));
    } finally {
      setRunningTaskId(null);
    }
  };

  const handleRunAllRecommended = async () => {
    const recommendedTasks = tasks.filter((t) => t.recommended);
    if (recommendedTasks.length === 0) return;

    setBatchRunning(true);
    try {
      for (const task of recommendedTasks) {
        setRunningTaskId(task.id);
        const res = await invoke<TaskExecutionResult>("run_maintenance_task", { taskId: task.id });
        setResults((prev) => ({ ...prev, [task.id]: res }));
      }
    } catch (e) {
      console.error("Batch maintenance execution failed:", e);
    } finally {
      setRunningTaskId(null);
      setBatchRunning(false);
    }
  };

  const handleScanDeepC = async () => {
    setDeepScanning(true);
    setDeepStatus(null);
    try {
      const [drivers, squirrel] = await Promise.all([
        invoke<DriverScanReport>("scan_superseded_drivers"),
        invoke<SquirrelOldVersion[]>("scan_squirrel_old_versions_cmd"),
      ]);
      setDriverReport(drivers);
      setSquirrelOld(squirrel);
    } catch (e) {
      setDeepStatus(`${e}`);
    } finally {
      setDeepScanning(false);
    }
  };

  const handlePruneDrivers = async () => {
    if (!driverReport) return;
    const targets = driverReport.groups
      .flatMap((g) => g.versions)
      .filter((v) => !v.keep && !v.in_use)
      .map((v) => v.published);
    if (targets.length === 0) return;
    setDeepScanning(true);
    try {
      const res = await invoke<{ removed: string[]; refused: string[]; freed_bytes: number; message: string }>(
        "prune_superseded_drivers_cmd",
        { publishedNames: targets }
      );
      setDeepStatus(res.message);
      await handleScanDeepC();
    } catch (e) {
      setDeepStatus(`${e}`);
    } finally {
      setDeepScanning(false);
    }
  };

  const handleCleanSquirrel = async () => {
    if (!squirrelOld) return;
    const targets = squirrelOld.filter((v) => !v.in_use).map((v) => v.path);
    if (targets.length === 0) return;
    setDeepScanning(true);
    try {
      const res = await invoke<{ cleaned_count: number; freed_bytes: number }>(
        "clean_squirrel_old_versions_cmd",
        { paths: targets }
      );
      setDeepStatus(
        locale === "ru"
          ? `В корзину отправлено ${res.cleaned_count} старых версий (${fmtBytes(res.freed_bytes)}).`
          : `Moved ${res.cleaned_count} old Squirrel versions to Recycle Bin (${fmtBytes(res.freed_bytes)}).`
      );
      await handleScanDeepC();
    } catch (e) {
      setDeepStatus(`${e}`);
    } finally {
      setDeepScanning(false);
    }
  };

  const getTaskIcon = (id: string) => {
    switch (id) {
      case "icon_cache":
        return <Image20Regular />;
      case "dns_flush":
        return <Globe20Regular />;
      case "search_index":
        return <Search20Regular />;
      case "update_cache":
        return <Database20Regular />;
      case "winsxs_cleanup":
        return <Database20Regular />;
      case "windows_old_cleanup":
        return <Clock20Regular />;
      case "driver_store_prune":
        return <Wrench20Regular />;
      case "create_restore_point":
        return <ShieldCheckmark20Regular />;
      case "network_reset":
        return <ShieldCheckmark20Regular />;
      case "print_queue":
        return <DocumentText20Regular />;
      case "audio_service":
        return <Flash20Regular />;
      case "time_sync":
        return <Clock20Regular />;
      case "store_cache":
        return <Sparkle20Regular />;
      case "system_integrity":
        return <Pulse20Regular />;
      default:
        return <Wrench20Regular />;
    }
  };

  const safeCount = useMemo(() => tasks.filter((t) => t.risk_level === "Safe").length, [tasks]);
  const recommendedCount = useMemo(() => tasks.filter((t) => t.recommended).length, [tasks]);
  const executedResults = Object.values(results);
  const executedCount = executedResults.length;
  const failedCount = executedResults.filter((r) => !r.success).length;
  const allRecommendedDone =
    recommendedCount > 0 &&
    tasks.filter((task) => task.recommended).every((task) => results[task.id]?.success);
  const executedSubtitle =
    executedCount === 0
      ? t.maintenance.noTasksRunYet
      : failedCount > 0
      ? `${executedCount - failedCount} ${t.maintenance.tasksSucceeded} · ${failedCount} ${t.maintenance.tasksFailed}`
      : allRecommendedDone
      ? t.maintenance.allCompleted
      : `${executedCount} ${t.maintenance.tasksSucceeded}`;

  return (
    <Page className="select-none">
      <PageHeader
        icon={<Wrench20Regular />}
        title={t.maintenance.title}
        description={t.maintenance.subtitle}
        actions={
          activeTab === "tasks" ? (
            <>
              <span title={t.common.refresh}>
                <WinUIButton
                  variant="standard"
                  className="w-8 !px-0"
                  onClick={loadTasks}
                  disabled={loading}
                  aria-label={t.common.refresh}
                  icon={<ArrowClockwise20Regular className={`w-4 h-4 ${loading ? "animate-spin" : ""}`} />}
                />
              </span>
              <WinUIButton
                variant="primary"
                onClick={handleRunAllRecommended}
                disabled={batchRunning || runningTaskId !== null}
                icon={<Sparkle20Regular className={`w-4 h-4 ${batchRunning ? "animate-spin" : ""}`} />}
              >
                {batchRunning ? t.maintenance.runningBatch : t.maintenance.runAllRecommended}
              </WinUIButton>
            </>
          ) : undefined
        }
      />

      <FilterTabs<"tasks" | "care" | "health">
        items={[
          { id: "tasks", label: ru ? "Обслуживание и диск C:" : "Maintenance & C:" },
          { id: "care", label: ru ? "Реестр и безопасность (Undo)" : "Registry & Security (Undo)" },
          { id: "health", label: ru ? "Здоровье дисков (SMART)" : "Drive Health (SMART)" },
        ]}
        value={activeTab}
        onChange={setActiveTab}
      />

      {activeTab === "care" ? (
        <RegistryAndSecurityView />
      ) : activeTab === "health" ? (
        <DriveHealthView />
      ) : (
        <>

      {/* Stat row */}
      <div className="grid gap-3 sm:grid-cols-3">
        <StatCard
          label={t.maintenance.availableTasks}
          value={tasks.length}
          hint={t.maintenance.availableTasksHint}
          icon={<Wrench20Regular />}
        />
        <StatCard
          label={t.maintenance.recommendedBadge}
          value={`${recommendedCount} / ${tasks.length}`}
          hint={`${safeCount} / ${tasks.length} ${t.maintenance.riskSafe}`}
          icon={<ShieldCheckmark20Regular />}
        />
        <StatCard
          label={t.maintenance.tasksRun}
          value={executedCount}
          hint={executedSubtitle}
          icon={<Pulse20Regular />}
          tone={failedCount > 0 ? "danger" : executedCount > 0 ? "success" : "neutral"}
        />
      </div>

      {/* Task list */}
      <SectionTitle>{t.maintenance.tasksListTitle}</SectionTitle>

      {tasks.length === 0 ? (
        <EmptyState icon={<Wrench20Regular />} title={loading ? t.common.scanning : t.maintenance.noTasksFound} />
      ) : (
        <Card padded={false} className="overflow-hidden">
          <div className="divide-y divide-[var(--border-divider)]">
            {tasks.map((task) => {
              const isRunning = runningTaskId === task.id || (batchRunning && task.recommended);
              const result = results[task.id];
              const localized = localizeMaintenanceTask(task.id, task.title, task.description, locale);

              return (
                <div
                  key={task.id}
                  className="px-4 py-3 flex flex-col sm:flex-row sm:items-center gap-3 hover:bg-[var(--fill-subtle)] transition-colors"
                >
                  <div className="flex items-start gap-3 flex-1 min-w-0">
                    <div className="w-9 h-9 rounded-md bg-[var(--fill-subtle)] border border-[var(--border-card)] flex items-center justify-center shrink-0 text-[var(--text-secondary)] [&_svg]:w-5 [&_svg]:h-5">
                      {getTaskIcon(task.id)}
                    </div>
                    <div className="flex-1 min-w-0 space-y-0.5">
                      <div className="flex items-center gap-2 flex-wrap">
                        <span className="text-sm font-semibold text-[var(--text-primary)]">{localized.title}</span>
                        <Badge tone={riskTone(task.risk_level === "Safe" ? "safe" : "caution")}>
                          {task.risk_level === "Safe" ? t.maintenance.riskSafe : t.maintenance.riskCaution}
                        </Badge>
                        {task.recommended && <Badge tone="accent">{t.maintenance.recommendedBadge}</Badge>}
                      </div>
                      <p className="text-xs text-[var(--text-secondary)] leading-relaxed">{localized.description}</p>

                      {result && (
                        <div className="flex items-start gap-2 pt-1.5 animate-fadeIn">
                          <Badge tone={result.success ? "success" : "danger"} className="shrink-0">
                            {result.success ? (
                              <CheckmarkCircle20Filled className="w-3 h-3" />
                            ) : (
                              <Warning20Filled className="w-3 h-3" />
                            )}
                            {result.success ? t.common.success : t.common.error}
                          </Badge>
                          <span
                            className={`text-xs leading-5 break-words select-text min-w-0 ${
                              result.success ? "text-[var(--text-secondary)]" : "text-[var(--danger)]"
                            }`}
                          >
                            {result.message}
                          </span>
                        </div>
                      )}
                    </div>
                  </div>

                  <div className="shrink-0 self-end sm:self-center">
                    <WinUIButton
                      variant="standard"
                      onClick={() => handleRunTask(task.id)}
                      disabled={isRunning}
                      className="min-w-[88px]"
                      icon={
                        isRunning ? (
                          <ArrowClockwise20Regular className="w-4 h-4 animate-spin" />
                        ) : (
                          <Play20Regular className="w-4 h-4" />
                        )
                      }
                    >
                      {isRunning ? t.maintenance.runningTask : t.maintenance.runTask}
                    </WinUIButton>
                  </div>
                </div>
              );
            })}
          </div>
        </Card>
      )}

      {/* Deep C: diagnostics: Superseded Drivers & Squirrel old versions */}
      <SectionTitle>
        {locale === "ru" ? "Глубокая диагностика диска C: (драйверы и Squirrel)" : "Deep C: Diagnostics (Drivers & Squirrel)"}
      </SectionTitle>
      <Card>
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="space-y-0.5">
            <div className="text-sm font-semibold text-[var(--text-primary)]">
              {locale === "ru"
                ? "Устаревшие копии драйверов (DriverStore) и старые версии Squirrel (app-*)"
                : "Superseded DriverStore packages & old Squirrel app-* versions"}
            </div>
            <p className="text-xs text-[var(--text-secondary)]">
              {locale === "ru"
                ? "Показывает точный объём неиспользуемых старых драйверов (с защитой активных и новейших) и старых версий Squirrel-приложений рядом с Update.exe."
                : "Inspects inactive older third-party drivers (preserving active and newest) and older Squirrel app-* versions beside Update.exe."}
            </p>
          </div>
          <WinUIButton
            variant="standard"
            onClick={handleScanDeepC}
            disabled={deepScanning}
            icon={<Search20Regular className="w-4 h-4" />}
          >
            {deepScanning
              ? locale === "ru"
                ? "Сканирование..."
                : "Scanning..."
              : locale === "ru"
              ? "Проверить диск C:"
              : "Scan C: Details"}
          </WinUIButton>
        </div>

        {deepStatus && (
          <p className="mt-2 text-xs text-[var(--text-secondary)] select-text">{deepStatus}</p>
        )}

        {driverReport && (
          <div className="mt-3 pt-3 border-t border-[var(--border-divider)] space-y-2">
            <div className="flex items-center justify-between gap-2 flex-wrap">
              <span className="text-xs font-semibold text-[var(--text-primary)]">
                {locale === "ru"
                  ? `Устаревшие драйверы: ${driverReport.total_superseded_count} шт. (${fmtBytes(driverReport.total_reclaimable_bytes)})`
                  : `Superseded drivers: ${driverReport.total_superseded_count} (${fmtBytes(driverReport.total_reclaimable_bytes)})`}
              </span>
              {driverReport.total_superseded_count > 0 && (
                <WinUIButton variant="primary" onClick={handlePruneDrivers} disabled={deepScanning}>
                  {locale === "ru" ? "Удалить устаревшие драйверы" : "Prune Superseded Drivers"}
                </WinUIButton>
              )}
            </div>
            {driverReport.groups.slice(0, 8).map((g) => (
              <div key={g.key} className="text-xs text-[var(--text-secondary)] flex justify-between gap-2">
                <span className="truncate">
                  {g.provider} · {g.original} ({g.class})
                </span>
                <span className="shrink-0 font-mono">{fmtBytes(g.reclaimable_bytes)}</span>
              </div>
            ))}
          </div>
        )}

        {squirrelOld && (
          <div className="mt-3 pt-3 border-t border-[var(--border-divider)] space-y-2">
            <div className="flex items-center justify-between gap-2 flex-wrap">
              <span className="text-xs font-semibold text-[var(--text-primary)]">
                {locale === "ru"
                  ? `Старые версии Squirrel (app-*): ${squirrelOld.length} шт. (${fmtBytes(squirrelOld.reduce((a, b) => a + b.size_bytes, 0))})`
                  : `Old Squirrel app-* versions: ${squirrelOld.length} (${fmtBytes(squirrelOld.reduce((a, b) => a + b.size_bytes, 0))})`}
              </span>
              {squirrelOld.some((v) => !v.in_use) && (
                <WinUIButton variant="standard" onClick={handleCleanSquirrel} disabled={deepScanning}>
                  {locale === "ru" ? "Отправить старые версии в корзину" : "Move Old Versions to Trash"}
                </WinUIButton>
              )}
            </div>
            {squirrelOld.slice(0, 8).map((v) => (
              <div key={v.path} className="text-xs text-[var(--text-secondary)] flex justify-between gap-2">
                <span className="truncate">
                  {v.app_name} · {v.version} ({locale === "ru" ? "актуальная" : "latest"}: {v.newest_version})
                  {v.in_use ? (locale === "ru" ? " · запущено" : " · running") : ""}
                </span>
                <span className="shrink-0 font-mono">{fmtBytes(v.size_bytes)}</span>
              </div>
            ))}
          </div>
        )}
      </Card>
        </>
      )}
    </Page>
  );
};

export default SystemMaintenancePage;
