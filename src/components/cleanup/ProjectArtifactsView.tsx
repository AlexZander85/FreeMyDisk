import React, { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { WinUIButton } from "@/components/winui/WinUIButton";
import { LiveScanProgressWidget } from "@/components/shared/LiveScanProgressWidget";
import { toast } from "@/stores/toast-store";
import { useI18nStore } from "@/i18n";
import {
  Code20Regular,
  Folder20Regular,
  FolderOpen16Regular,
  Delete20Regular,
  ArrowClockwise20Regular,
  CheckmarkCircle20Filled,
  Clock20Regular,
  Wrench20Regular,
  ChevronDown16Regular,
  ChevronRight16Regular,
} from "@fluentui/react-icons";
import { describeDisposal } from "@/utils/disposal";
import {
  FailedTrashDialog,
  failedTrashItems,
  normalizePath,
  resolvedPaths,
  type FailedTrashItem,
} from "@/components/cleanup/FailedTrashDialog";
import { Card, StatCard, Badge, FilterTabs, EmptyState, ActionBar } from "@/components/ui";

/** Fills `{name}` placeholders in a translated string. */
const fill = (template: string, vars: Record<string, string | number>): string =>
  template.replace(/\{(\w+)\}/g, (m, k: string) => (k in vars ? String(vars[k]) : m));

export type SafetyTier = "junk" | "cold" | "idle" | "warm" | "hot" | "review" | "protected";
export type GitArtifactStatus = "no_repo" | "ignored" | "not_ignored" | "tracked";

export interface ProjectArtifact {
  path: string;
  relative_path: string;
  category: string;
  size_bytes: number;
  item_count: number;
  risk: string;
  verified_rebuildable: boolean;
  rebuild_command?: string;
  staleness_days: number;
  selected: boolean;
  safety_tier?: SafetyTier;
  git_status?: GitArtifactStatus;
  has_cachedir_tag?: boolean;
  has_active_lock?: boolean;
}

export interface ProjectMatch {
  project_root: string;
  project_type: string;
  additional_types?: string[];
  project_name: string;
  artifacts: ProjectArtifact[];
  total_reclaimable_bytes: number;
  last_modified_days_ago: number;
  is_worktree?: boolean;
  git_branch?: string | null;
}

export interface ProjectArtifactScanResult {
  total_projects: number;
  total_artifacts: number;
  total_reclaimable_bytes: number;
  projects: ProjectMatch[];
  scan_duration_ms: number;
}

interface DisposalSummary {
  session_id: string;
  total_requested_items: number;
  successful_items: number;
  failed_items: number;
  total_freed_bytes: number;
  recycled_bytes?: number;
  results: { path: string; success: boolean; bytes_freed: number; route_used: string; error?: string | null }[];
  failed_trash_paths: string[];
}

interface StorageVolumeInfo {
  mount_point: string;
  volume_name: string;
  total_bytes: number;
  available_bytes: number;
  file_system: string;
  is_removable: boolean;
}

interface ProjectArtifactsViewProps {
  initialDrive?: string;
  autoScan?: boolean;
  navNonce?: number;
}

const ecosystems = (project: ProjectMatch) => [project.project_type, ...(project.additional_types ?? [])];
const ecosystemLabel = (id: string) => id.replace(/^project_/, "").replace(/_/g, " ").toUpperCase();

export const ProjectArtifactsView: React.FC<ProjectArtifactsViewProps> = ({
  initialDrive,
  autoScan,
  navNonce,
}) => {
  const { t, locale } = useI18nStore();
  const ru = locale === "ru";
  const [volumes, setVolumes] = useState<StorageVolumeInfo[]>([]);
  const [selectedDrive, setSelectedDrive] = useState<string>(initialDrive || "ALL");
  const [customRoot, setCustomRoot] = useState("");

  const tierBadge = (tier?: SafetyTier): { label: string; tone: "success" | "accent" | "warning" | "danger" | "neutral" } | null => {
    if (!tier) return null;
    const isRu = locale === "ru";
    switch (tier) {
      case "junk":
        return { label: isRu ? "Мусор" : "Junk", tone: "success" };
      case "cold":
        return { label: isRu ? "Холодный" : "Cold", tone: "success" };
      case "idle":
        return { label: isRu ? "Простой" : "Idle", tone: "accent" };
      case "warm":
        return { label: isRu ? "Тёплый" : "Warm", tone: "warning" };
      case "hot":
        return { label: isRu ? "Активный" : "Hot", tone: "danger" };
      case "review":
        return { label: isRu ? "Проверить" : "Review", tone: "warning" };
      case "protected":
        return { label: isRu ? "Защищён (Git)" : "Protected (Git)", tone: "danger" };
    }
  };
  const [scanning, setScanning] = useState(false);
  const [cleaning, setCleaning] = useState(false);
  const localCleaning = React.useRef(false);
  const [scanResult, setScanResult] = useState<ProjectArtifactScanResult | null>(null);
  const [minSizeMb, setMinSizeMb] = useState<number>(5);
  const [expandedProjects, setExpandedProjects] = useState<Set<string>>(new Set());
  const [disposalSummary, setDisposalSummary] = useState<DisposalSummary | null>(null);
  // Artifacts the Recycle Bin refused (in use, or too big for it).
  const [failedItems, setFailedItems] = useState<FailedTrashItem[]>([]);

  /** Drops artifacts that are gone from disk; projects left empty go too. */
  const removeArtifacts = (removed: Set<string>) => {
    if (removed.size === 0) return;
    setScanResult((prev) => {
      if (!prev) return prev;
      const projects = prev.projects
        .map((proj) => {
          const artifacts = proj.artifacts.filter((a) => !removed.has(normalizePath(a.path)));
          return {
            ...proj,
            artifacts,
            total_reclaimable_bytes: artifacts.reduce((acc, a) =>
              acc + (a.safety_tier === "protected" || a.has_active_lock ? 0 : a.size_bytes), 0),
          };
        })
        .filter((p) => p.artifacts.length > 0);
      return {
        ...prev,
        total_projects: projects.length,
        total_artifacts: projects.reduce((acc, p) => acc + p.artifacts.length, 0),
        total_reclaimable_bytes: projects.reduce((acc, p) => acc + p.total_reclaimable_bytes, 0),
        projects,
      };
    });
  };
  const [filterType, setFilterType] = useState<string>("all");

  const formatBytes = (bytes: number): string => {
    if (!bytes || bytes === 0) return "0 B";
    const k = 1024;
    const sizes = ["B", "KB", "MB", "GB", "TB"];
    const i = Math.floor(Math.log(bytes) / Math.log(k));
    return `${(bytes / Math.pow(k, i)).toFixed(1)} ${sizes[i]}`;
  };

  const handleScan = async (driveOverride?: string) => {
    const targetDrive = driveOverride ?? (customRoot.trim() || selectedDrive);
    setScanning(true);
    setDisposalSummary(null);
    try {
      const res = await invoke<ProjectArtifactScanResult>("scan_project_artifacts", {
        roots: targetDrive === "ALL" ? [] : [targetDrive],
        minSizeBytes: minSizeMb * 1024 * 1024,
      });
      setScanResult(res);
      setFilterType("all");
      // Auto-expand top 5 projects
      const topIds = new Set(res.projects.slice(0, 5).map((p) => p.project_root));
      setExpandedProjects(topIds);
    } catch (e: any) {
      const errStr = String(e || "");
      if (!errStr.toLowerCase().includes("cancel")) {
        console.error("Project scan error:", e);
        toast.error(t.projectArtifacts.scanFailedTitle, String(e));
      }
    } finally {
      setScanning(false);
    }
  };

  useEffect(() => {
    invoke<StorageVolumeInfo[]>("get_storage_volumes")
      .then((vols) => setVolumes(vols))
      .catch(() => {});
  }, []);

  // A cleanup keeps running in the backend when this view unmounts. Restore its
  // state from the backend so the clean button stays disabled until it finishes.
  useEffect(() => {
    let cancelled = false;
    const sync = async () => {
      try {
        const active = await invoke<string[]>("get_active_operations");
        if (!cancelled && !localCleaning.current) {
          setCleaning(active.includes("disposal"));
        }
      } catch {
        /* non-Tauri test environment */
      }
    };
    void sync();
    const timer = window.setInterval(sync, 2000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, []);

  useEffect(() => {
    if (initialDrive) {
      setCustomRoot("");
      setSelectedDrive(initialDrive);
      if (autoScan) {
        void handleScan(initialDrive);
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [initialDrive, autoScan, navNonce]);

  const byDrive = useMemo(() => {
    if (!scanResult) return [];
    const map = new Map<string, number>();
    for (const p of scanResult.projects) {
      const m = /^([A-Za-z]:)/.exec(p.project_root);
      const drv = m ? m[1].toUpperCase() : "C:";
      map.set(drv, (map.get(drv) ?? 0) + p.total_reclaimable_bytes);
    }
    return Array.from(map.entries()).sort((a, b) => b[1] - a[1]);
  }, [scanResult]);

  const toggleExpand = (root: string) => {
    const next = new Set(expandedProjects);
    if (next.has(root)) next.delete(root);
    else next.add(root);
    setExpandedProjects(next);
  };

  const toggleArtifactSelected = (projectRoot: string, artifactPath: string) => {
    if (!scanResult) return;
    const nextProjects = scanResult.projects.map((proj) => {
      if (proj.project_root !== projectRoot) return proj;
      return {
        ...proj,
        artifacts: proj.artifacts.map((art) => {
          if (art.path !== artifactPath || art.has_active_lock || art.safety_tier === "protected") return art;
          return { ...art, selected: !art.selected };
        }),
      };
    });
    setScanResult({ ...scanResult, projects: nextProjects });
  };

  const projectTypes = Array.from(new Set(scanResult?.projects.flatMap(ecosystems) ?? []));
  const activeFilter = projectTypes.includes(filterType) ? filterType : "all";
  const matchesFilter = (p: ProjectMatch) => activeFilter === "all" || ecosystems(p).includes(activeFilter);

  const selectStaleOnly = (daysThreshold = 30) => {
    if (!scanResult) return;
    const nextProjects = scanResult.projects.map((proj) => !matchesFilter(proj) ? proj : ({
      ...proj,
      artifacts: proj.artifacts.map((art) => ({
        ...art,
        selected:
          art.safety_tier !== "protected" &&
          art.safety_tier !== "hot" &&
          art.safety_tier !== "review" &&
          art.verified_rebuildable &&
          (art.staleness_days >= daysThreshold || art.safety_tier === "cold" || art.safety_tier === "junk"),
      })),
    }));
    setScanResult({ ...scanResult, projects: nextProjects });
  };

  const selectAllSafe = () => {
    if (!scanResult) return;
    const nextProjects = scanResult.projects.map((proj) => !matchesFilter(proj) ? proj : ({
      ...proj,
      artifacts: proj.artifacts.map((art) => ({
        ...art,
        selected:
          art.safety_tier !== "protected" &&
          art.safety_tier !== "hot" &&
          art.safety_tier !== "review" &&
          art.verified_rebuildable,
      })),
    }));
    setScanResult({ ...scanResult, projects: nextProjects });
  };

  const deselectAll = () => {
    if (!scanResult) return;
    const nextProjects = scanResult.projects.map((proj) => !matchesFilter(proj) ? proj : ({
      ...proj,
      artifacts: proj.artifacts.map((art) => ({
        ...art,
        selected: false,
      })),
    }));
    setScanResult({ ...scanResult, projects: nextProjects });
  };

  const filteredProjects = scanResult?.projects.filter(matchesFilter) ?? [];
  const selectedArtifacts = filteredProjects.flatMap((p) => p.artifacts.filter((a) => a.selected));

  const totalSelectedBytes = selectedArtifacts.reduce((acc, a) => acc + a.size_bytes, 0);

  const handleCleanSelected = async () => {
    if (selectedArtifacts.length === 0 || !scanResult || localCleaning.current || cleaning) return;
    localCleaning.current = true;
    setCleaning(true);
    try {
      const paths = selectedArtifacts.map((a) => a.path);
      const summary = await invoke<DisposalSummary>("clean_project_artifacts", {
        artifactPaths: paths,
      });
      setDisposalSummary(summary);

      // Only artifacts the backend reports as removed leave the list.
      removeArtifacts(
        new Set(summary.results.filter((r) => r.success).map((r) => normalizePath(r.path)))
      );
      const refused = failedTrashItems(summary.results, summary.failed_trash_paths || []);
      if (refused.length > 0) setFailedItems(refused);
      if (summary.failed_items > refused.length) {
        toast.warning(
          t.cleanup.trashFailedTitle,
          `${summary.failed_items - refused.length} / ${summary.total_requested_items}`
        );
      }
      if (summary.successful_items > 0) {
        toast.success(
          t.projectArtifacts.cleanupCompleteTitle,
          `${summary.successful_items} ${t.common.items} · ${describeDisposal(summary, t, formatBytes)}`
        );
      }
    } catch (e) {
      console.error("Cleanup error:", e);
      toast.error(t.projectArtifacts.cleanupFailedTitle, String(e));
    } finally {
      localCleaning.current = false;
      setCleaning(false);
    }
  };

  const handleReveal = async (path: string) => {
    try {
      await revealItemInDir(path);
    } catch (e) {
      console.error("Failed to reveal:", e);
    }
  };

  return (
    <div className="space-y-5">
      {/* Controls */}
      <Card className="space-y-3">
        <div className="flex flex-col sm:flex-row items-start sm:items-center justify-between gap-3">
          <div className="flex items-center gap-3 min-w-0">
            <div className="w-9 h-9 rounded-lg bg-[var(--fill-subtle)] border border-[var(--border-card)] flex items-center justify-center shrink-0">
              <Code20Regular className="w-5 h-5 text-[var(--accent-text)]" />
            </div>
            <div className="min-w-0">
              <h3 className="text-sm font-semibold text-[var(--text-primary)]">{t.projectArtifacts.title}</h3>
              <p className="text-xs text-[var(--text-secondary)]">{t.projectArtifacts.subtitle}</p>
            </div>
          </div>

          <div className="flex items-center gap-2 shrink-0">
            <label className="h-8 flex items-center gap-2 px-2.5 rounded-md bg-[var(--bg-input)] border border-[var(--border-card)] text-sm text-[var(--text-secondary)]">
              <span>{t.projectArtifacts.threshold}</span>
              <select
                value={minSizeMb}
                onChange={(e) => setMinSizeMb(Number(e.target.value))}
                className="bg-transparent text-[var(--text-primary)] font-ibm-mono text-sm focus:outline-none cursor-pointer"
              >
                <option value={1 / 1024} className="bg-[var(--bg-card)] text-[var(--text-primary)]">≥ 1 KB</option>
                <option value={1} className="bg-[var(--bg-card)] text-[var(--text-primary)]">≥ 1 MB</option>
                <option value={5} className="bg-[var(--bg-card)] text-[var(--text-primary)]">≥ 5 MB</option>
                <option value={20} className="bg-[var(--bg-card)] text-[var(--text-primary)]">≥ 20 MB</option>
                <option value={100} className="bg-[var(--bg-card)] text-[var(--text-primary)]">≥ 100 MB</option>
              </select>
            </label>

            <WinUIButton
              variant={selectedArtifacts.length > 0 ? "standard" : "primary"}
              onClick={() => handleScan()}
              disabled={scanning || cleaning}
              icon={<ArrowClockwise20Regular className={`w-4 h-4 ${scanning ? "animate-spin" : ""}`} />}
            >
              {scanning ? t.projectArtifacts.scanning : t.projectArtifacts.scanButton}
            </WinUIButton>
          </div>
        </div>

        <label className="flex flex-wrap items-center gap-2 text-xs text-[var(--text-secondary)]">
          {ru ? "Папка вместо диска" : "Folder instead of drive"}
          <input
            className="h-8 flex-1 min-w-40 rounded-md border border-[var(--border-card)] bg-[var(--bg-input)] px-2 font-code text-[var(--text-primary)]"
            value={customRoot}
            disabled={scanning || cleaning}
            placeholder="D:\Projects"
            onChange={(event) => setCustomRoot(event.target.value)}
          />
        </label>

        {/* Drive selector */}
        {volumes.length > 0 && (
          <div className="pt-3 border-t border-[var(--border-divider)] flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-medium text-[var(--text-secondary)]">
                {ru ? "Диск для сканирования:" : "Target drive:"}
              </span>
              <FilterTabs
                items={[
                  { id: "ALL", label: ru ? `Все диски (${volumes.length})` : `All drives (${volumes.length})` },
                  ...volumes.map((v) => ({
                    id: v.mount_point,
                    label: `${v.mount_point.replace(/[\\/]+$/, "")}${v.volume_name ? ` (${v.volume_name})` : ""}`,
                  })),
                ]}
                value={customRoot.trim() ? "" : selectedDrive}
                onChange={(drive) => {
                  setCustomRoot("");
                  setSelectedDrive(drive);
                }}
              />
            </div>
            {byDrive.length > 0 && (
              <div className="flex items-center gap-1.5 flex-wrap">
                {byDrive.map(([drv, bytes]) => (
                  <Badge key={drv} tone="accent" className="font-mono">
                    {drv} {formatBytes(bytes)}
                  </Badge>
                ))}
              </div>
            )}
          </div>
        )}

        {/* Quick selection and type filter (when results exist) */}
        {scanResult && scanResult.projects.length > 0 && (
          <div className="pt-3 border-t border-[var(--border-divider)] flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-1">
              <WinUIButton
                variant="subtle"
                size="sm"
                onClick={() => selectStaleOnly(30)}
                icon={<Clock20Regular className="w-4 h-4 text-[var(--text-secondary)]" />}
              >
                {t.projectArtifacts.selectDormant}
              </WinUIButton>
              <WinUIButton variant="subtle" size="sm" onClick={selectAllSafe}>
                {t.projectArtifacts.selectAll}
              </WinUIButton>
              <WinUIButton variant="subtle" size="sm" onClick={deselectAll}>
                {t.projectArtifacts.clearSelection}
              </WinUIButton>
            </div>

            {projectTypes.length > 1 && (
              <FilterTabs
                items={[
                  { id: "all", label: t.projectArtifacts.filterAll, count: scanResult.projects.length },
                  ...projectTypes.map((tItem) => ({
                    id: tItem,
                    label: ecosystemLabel(tItem),
                  })),
                ]}
                value={activeFilter}
                onChange={setFilterType}
                className="min-w-0"
              />
            )}
          </div>
        )}
      </Card>

      {/* Result of the last cleanup */}
      {disposalSummary && (
        <Card className="py-3 flex items-center justify-between gap-3">
          <div className="flex items-center gap-2.5 min-w-0">
            <CheckmarkCircle20Filled className="w-5 h-5 text-[var(--success)] shrink-0" />
            <div className="min-w-0">
              <div className="text-sm font-semibold text-[var(--text-primary)]">{t.projectArtifacts.cleanupCompleteTitle}</div>
              <div className="text-xs text-[var(--text-secondary)] font-ibm-mono tabular-nums">
                {disposalSummary.successful_items} {t.common.items} · {describeDisposal(disposalSummary, t, formatBytes)}
              </div>
            </div>
          </div>
          <WinUIButton variant="subtle" size="sm" onClick={() => setDisposalSummary(null)}>
            {t.common.dismiss}
          </WinUIButton>
        </Card>
      )}

      {/* Stats */}
      {scanResult && (
        <div className="grid gap-3 sm:grid-cols-3">
          <StatCard
            label={t.projectArtifacts.discoveredProjects}
            value={scanResult.total_projects}
            icon={<Folder20Regular />}
          />
          <StatCard
            label={t.projectArtifacts.reclaimableArtifacts}
            value={scanResult.total_artifacts}
            icon={<Wrench20Regular />}
          />
          <StatCard
            label={t.projectArtifacts.totalReclaimableSpace}
            value={formatBytes(scanResult.total_reclaimable_bytes)}
            tone={scanResult.total_reclaimable_bytes > 0 ? "accent" : "neutral"}
            icon={<Delete20Regular />}
          />
        </div>
      )}

      {/* Progress */}
      {scanning ? (
        <LiveScanProgressWidget
          scanType="projects"
          title={t.projectArtifacts.scanning}
          subtitle={
            ru
              ? "Поиск артефактов сборки (node_modules, target, .gradle, .venv, bin, obj) с проверкой Git..."
              : "Searching for software build artifacts (node_modules, target, .gradle, bin, obj)..."
          }
        />
      ) : cleaning ? (
        <LiveScanProgressWidget
          scanType="disposal"
          title={ru ? "Очистка артефактов проектов..." : "Cleaning developer build artifacts..."}
          subtitle={
            ru
              ? "Перемещение выбранных папок сборки в Корзину"
              : "Recycling selected project build folders"
          }
        />
      ) : null}

      {/* Project list */}
      {!scanning && scanResult && filteredProjects.length > 0 && (
        <Card padded={false} className="overflow-hidden divide-y divide-[var(--border-divider)]">
          {filteredProjects.map((project) => {
            const isExpanded = expandedProjects.has(project.project_root);
            const typeLabel = ecosystems(project).map(ecosystemLabel).join(" · ");

            return (
              <div key={project.artifacts[0].path}>
                <div
                  onClick={() => toggleExpand(project.project_root)}
                  className="px-4 py-3 flex items-center justify-between gap-3 cursor-pointer hover:bg-[var(--fill-subtle)] transition-colors"
                >
                  <div className="flex items-center gap-3 min-w-0">
                    <span className="text-[var(--text-secondary)] shrink-0">
                      {isExpanded ? <ChevronDown16Regular className="w-4 h-4" /> : <ChevronRight16Regular className="w-4 h-4" />}
                    </span>
                    <Folder20Regular className="w-5 h-5 text-[var(--text-secondary)] shrink-0" />
                    <div className="min-w-0">
                      <div className="flex items-center gap-2 flex-wrap">
                        <span className="text-sm font-medium text-[var(--text-primary)] truncate">{project.project_name}</span>
                        <Badge>{typeLabel}</Badge>
                        {project.is_worktree && (
                          <Badge tone="accent">
                            Worktree{project.git_branch ? `: ${project.git_branch}` : ""}
                          </Badge>
                        )}
                        {!project.is_worktree && project.git_branch && (
                          <Badge className="font-code">{project.git_branch}</Badge>
                        )}
                        {project.last_modified_days_ago > 30 && (
                          <Badge tone="warning">
                            <Clock20Regular className="w-3.5 h-3.5" />
                            {project.last_modified_days_ago} {t.projectArtifacts.daysAgo} ({t.projectArtifacts.dormantBadge})
                          </Badge>
                        )}
                      </div>
                      <div className="text-xs text-[var(--text-muted)] font-code truncate mt-0.5">{project.project_root}</div>
                    </div>
                  </div>

                  <div className="flex items-center gap-2 shrink-0">
                    <span className="text-sm font-ibm-mono font-semibold text-[var(--text-primary)] tabular-nums">
                      {formatBytes(project.total_reclaimable_bytes)}
                    </span>
                    <button
                      onClick={(e) => {
                        e.stopPropagation();
                        handleReveal(project.project_root);
                      }}
                      className="p-1.5 rounded-md text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:bg-[var(--fill-subtle-hover)] transition-colors cursor-pointer"
                      title={t.projectArtifacts.revealInExplorer}
                    >
                      <FolderOpen16Regular className="w-4 h-4" />
                    </button>
                  </div>
                </div>

                {isExpanded && (
                  <div className="border-t border-[var(--border-divider)] bg-[var(--fill-subtle)] divide-y divide-[var(--border-divider)]">
                    {project.artifacts.map((art) => {
                      const tb = tierBadge(art.safety_tier);
                      const isBlocked = art.safety_tier === "protected" || !!art.has_active_lock;
                      return (
                      <div
                        key={art.path}
                        onClick={() => !isBlocked && toggleArtifactSelected(project.project_root, art.path)}
                        className={`pl-11 pr-4 py-2 flex items-center justify-between gap-3 transition-colors ${
                          isBlocked ? "opacity-60 cursor-not-allowed" : "hover:bg-[var(--fill-subtle-hover)] cursor-pointer"
                        }`}
                      >
                        <div className="flex items-center gap-3 min-w-0">
                          <input
                            type="checkbox"
                            checked={art.selected}
                            disabled={isBlocked}
                            onChange={() => {}}
                            className="accent-[var(--accent)] w-4 h-4 shrink-0 cursor-pointer disabled:cursor-not-allowed"
                          />
                          <div className="min-w-0">
                            <div className="flex items-center gap-2 flex-wrap">
                              <span className="font-code text-xs font-semibold text-[var(--text-primary)]">{art.relative_path}</span>
                              <Badge className="capitalize">{art.category}</Badge>
                              {tb && <Badge tone={tb.tone}>{tb.label}</Badge>}
                              {art.has_cachedir_tag && <Badge tone="success">CACHEDIR.TAG</Badge>}
                              {art.git_status === "ignored" && (
                                <Badge tone="success">{locale === "ru" ? "Git ignore ✓" : "Git ignored ✓"}</Badge>
                              )}
                              {art.rebuild_command && (
                                <span title={t.projectArtifacts.rebuildCommand}>
                                  <Badge className="font-code">
                                    <Wrench20Regular className="w-3.5 h-3.5" />
                                    {art.rebuild_command}
                                  </Badge>
                                </span>
                              )}
                            </div>
                            <div className="text-xs text-[var(--text-muted)] truncate mt-0.5">
                              {art.item_count} {t.common.files} · {art.staleness_days} {t.projectArtifacts.daysAgo}
                            </div>
                          </div>
                        </div>

                        <div className="text-sm font-ibm-mono text-[var(--text-primary)] tabular-nums shrink-0">
                          {formatBytes(art.size_bytes)}
                        </div>
                      </div>
                      );
                    })}
                  </div>
                )}
              </div>
            );
          })}
        </Card>
      )}

      {/* Empty state */}
      {!scanning && (!scanResult || scanResult.projects.length === 0) && (
        <EmptyState icon={<Code20Regular />} title={scanResult ? t.projectArtifacts.noProjectsFound : t.projectArtifacts.readyTitle} description={scanResult ? t.projectArtifacts.noProjectsDesc : t.projectArtifacts.readyDesc} />
      )}

      {/* Selection action bar — always visible after a scan so the clean action
          cannot disappear when nothing is selected yet. */}
      {!scanning && scanResult && scanResult.projects.length > 0 && (
        <ActionBar
          summary={
            selectedArtifacts.length > 0 ? (
              <span className="text-[var(--text-primary)] font-medium">
                {fill(t.cleanup.selectedSummary, {
                  count: selectedArtifacts.length,
                  size: formatBytes(totalSelectedBytes),
                })}
              </span>
            ) : (
              <span className="text-[var(--text-secondary)]">
                {ru ? "Выберите артефакты для очистки" : "Select artifacts to clean"}
              </span>
            )
          }
        >
          <WinUIButton
            variant="subtle"
            onClick={deselectAll}
            disabled={selectedArtifacts.length === 0}
          >
            {t.projectArtifacts.clearSelection}
          </WinUIButton>
          <WinUIButton
            variant="primary"
            onClick={handleCleanSelected}
            disabled={cleaning || scanning || selectedArtifacts.length === 0}
            icon={<Delete20Regular className="w-4 h-4" />}
          >
            {cleaning
              ? t.common.deleting
              : selectedArtifacts.length > 0
              ? `${t.projectArtifacts.cleanSelected} (${selectedArtifacts.length}) · ${formatBytes(totalSelectedBytes)}`
              : t.projectArtifacts.cleanSelected}
          </WinUIButton>
        </ActionBar>
      )}
      {failedItems.length > 0 && (
        <FailedTrashDialog
          items={failedItems}
          onChange={setFailedItems}
          onClose={(items) => {
            removeArtifacts(resolvedPaths(items));
            setFailedItems([]);
          }}
        />
      )}
    </div>
  );
};
