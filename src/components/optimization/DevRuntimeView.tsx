import React, { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18nStore } from "@/i18n";
import { toast } from "@/stores/toast-store";
import { WinUIButton } from "@/components/winui/WinUIButton";
import { Badge, Card, EmptyState, FilterTabs, StatCard } from "@/components/ui";
import {
  ArrowClockwise20Regular,
  Delete20Regular,
  Flash20Regular,
  Globe20Regular,
  Play20Regular,
  Search20Regular,
  Shield20Filled,
  Stop20Regular,
  Wrench20Regular,
} from "@fluentui/react-icons";

interface DevOrphanProcess {
  startTicks: string;
  pid: number;
  name: string;
  group: "mcp" | "lsp" | "dev" | "other";
  memoryBytes: number;
  cmd: string;
  why: string;
  protected: boolean;
}

interface TcpPortEntry {
  startTicks: string | null;
  port: number;
  state: "inUse" | "free" | "system";
  pid: number | null;
  process: string | null;
  addresses: string[];
  memoryBytes: number | null;
  exe: string | null;
  cmd: string | null;
  hint: string | null;
  common: boolean;
}

interface WindowsServiceItem {
  name: string;
  displayName: string;
  description: string;
  state: string;
  startType: string;
  pid: number | null;
  memoryBytes: number | null;
  path: string;
  account: string;
  verdict: "protected" | "dev" | "optional" | "unknown";
  reason: string;
  canChange: boolean;
  needsAdmin: boolean;
}

interface TerminateResult {
  terminated: number[];
  refused: string[];
}

function fmtMem(bytes: number | null | undefined, ru: boolean): string {
  if (!bytes || bytes <= 0) return "—";
  const gb = bytes / (1024 * 1024 * 1024);
  if (gb >= 1) return `${gb.toFixed(2)} ${ru ? "ГБ" : "GB"}`;
  const mb = bytes / (1024 * 1024);
  if (mb >= 1) return `${mb.toFixed(0)} ${ru ? "МБ" : "MB"}`;
  return `${Math.round(bytes / 1024)} ${ru ? "КБ" : "KB"}`;
}

export const DevRuntimeView: React.FC<{ refreshToken?: number }> = ({ refreshToken = 0 }) => {
  const { locale } = useI18nStore();
  const ru = locale === "ru";

  const [section, setSection] = useState<"orphans" | "ports" | "services">("orphans");
  const [orphans, setOrphans] = useState<DevOrphanProcess[]>([]);
  const [ports, setPorts] = useState<TcpPortEntry[]>([]);
  const [services, setServices] = useState<WindowsServiceItem[]>([]);
  const [showAllPorts, setShowAllPorts] = useState(false);
  const [serviceFilter, setServiceFilter] = useState<"dev" | "optional" | "running" | "all">("dev");
  const [serviceQuery, setServiceQuery] = useState("");
  const [loading, setLoading] = useState(false);
  const [busyKey, setBusyKey] = useState<string | null>(null);

  const loadSection = async (target = section, allPorts = showAllPorts) => {
    setLoading(true);
    try {
      if (target === "orphans") {
        setOrphans(await invoke<DevOrphanProcess[]>("list_dev_orphans_cmd"));
      } else if (target === "ports") {
        setPorts(await invoke<TcpPortEntry[]>("list_tcp_dev_ports_cmd", { includeAll: allPorts }));
      } else {
        setServices(await invoke<WindowsServiceItem[]>("list_windows_services_cmd"));
      }
    } catch (e) {
      toast.error(ru ? "Ошибка загрузки" : "Load failed", String(e));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    loadSection(section, showAllPorts);
  }, [section, showAllPorts, refreshToken]);

  const killPids = async (targets: Array<{ pid: number; startTicks: string }>, key: string) => {
    const pids = targets.map((t) => t.pid);
    const starts = Object.fromEntries(targets.map((t) => [t.pid, t.startTicks]));
    setBusyKey(key);
    try {
      const res = await invoke<TerminateResult>("terminate_dev_pids_cmd", { pids, starts });
      if (res.terminated.length > 0) {
        toast.success(
          ru ? "Процессы завершены" : "Processes terminated",
          ru
            ? `Завершено: ${res.terminated.length}${res.refused.length ? ` · Отклонено: ${res.refused.length}` : ""}`
            : `Terminated: ${res.terminated.length}${res.refused.length ? ` · Refused: ${res.refused.length}` : ""}`
        );
      } else if (res.refused.length > 0) {
        toast.error(ru ? "Не удалось завершить" : "Unable to terminate", res.refused[0]);
      }
      await loadSection(section, showAllPorts);
    } catch (e) {
      toast.error(ru ? "Ошибка" : "Error", String(e));
    } finally {
      setBusyKey(null);
    }
  };

  const actService = async (name: string, action: string) => {
    setBusyKey(`${name}:${action}`);
    try {
      const updated = await invoke<WindowsServiceItem>("act_windows_service_cmd", { name, action });
      setServices((prev) => prev.map((s) => (s.name === updated.name ? updated : s)));
      toast.success(
        ru ? "Служба обновлена" : "Service updated",
        `${updated.displayName}: ${updated.state} (${updated.startType})`
      );
    } catch (e) {
      toast.error(ru ? "Изменение службы отклонено" : "Service change failed", String(e));
    } finally {
      setBusyKey(null);
    }
  };

  const orphanRamTotal = useMemo(
    () => orphans.reduce((sum, o) => sum + o.memoryBytes, 0),
    [orphans]
  );
  const killableOrphanPids = useMemo(
    () => orphans.filter((o) => !o.protected),
    [orphans]
  );

  const filteredServices = useMemo(() => {
    const q = serviceQuery.trim().toLowerCase();
    return services.filter((s) => {
      if (serviceFilter === "dev" && s.verdict !== "dev") return false;
      if (serviceFilter === "optional" && s.verdict !== "optional") return false;
      if (serviceFilter === "running" && s.state !== "running") return false;
      if (!q) return true;
      return (
        s.name.toLowerCase().includes(q) ||
        s.displayName.toLowerCase().includes(q) ||
        s.reason.toLowerCase().includes(q)
      );
    });
  }, [services, serviceFilter, serviceQuery]);

  const groupBadge = (g: DevOrphanProcess["group"]) => {
    if (g === "mcp") return <Badge tone="accent">AI / MCP</Badge>;
    if (g === "lsp") return <Badge tone="warning">LSP / IDE</Badge>;
    if (g === "dev") return <Badge tone="success">Dev-сервер</Badge>;
    return <Badge>{ru ? "Прочее" : "Other"}</Badge>;
  };

  const startTypeLabel = (t: string) => {
    if (!ru) return t;
    switch (t) {
      case "auto":
        return "Авто";
      case "delayed":
        return "Отложенный";
      case "manual":
        return "Вручную";
      case "disabled":
        return "Отключена";
      default:
        return t;
    }
  };

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <FilterTabs<"orphans" | "ports" | "services">
          items={[
            {
              id: "orphans",
              label: ru ? "«Сироты» AI и dev" : "AI & Dev Orphans",
              count: orphans.length || undefined,
            },
            {
              id: "ports",
              label: ru ? "TCP-порты" : "TCP Dev Ports",
              count: ports.filter((p) => p.state === "inUse").length || undefined,
            },
            {
              id: "services",
              label: ru ? "Службы Windows" : "Windows Services",
              count: services.filter((s) => s.verdict === "dev" && s.state === "running").length || undefined,
            },
          ]}
          value={section}
          onChange={setSection}
        />

        <div className="flex items-center gap-2">
          {section === "orphans" && killableOrphanPids.length > 0 && (
            <WinUIButton
              variant="primary"
              onClick={() => killPids(killableOrphanPids, "kill-all-orphans")}
              disabled={busyKey !== null}
              icon={<Delete20Regular className="w-4 h-4" />}
            >
              {ru
                ? `Завершить все (${killableOrphanPids.length}) · ${fmtMem(orphanRamTotal, true)}`
                : `End all (${killableOrphanPids.length}) · ${fmtMem(orphanRamTotal, false)}`}
            </WinUIButton>
          )}
          <WinUIButton
            variant="standard"
            onClick={() => loadSection(section, showAllPorts)}
            disabled={loading}
            icon={<ArrowClockwise20Regular className={`w-4 h-4 ${loading ? "animate-spin" : ""}`} />}
          >
            {ru ? "Обновить" : "Refresh"}
          </WinUIButton>
        </div>
      </div>

      {section === "orphans" && (
        <div className="space-y-3">
          <div className="grid gap-3 sm:grid-cols-3">
            <StatCard
              label={ru ? "Найдено «сирот»" : "Orphan processes"}
              value={orphans.length}
              hint={ru ? "Родительский терминал/IDE/агент уже закрыт" : "Parent shell, IDE, or agent exited"}
              icon={<Flash20Regular />}
              tone={orphans.length > 0 ? "warning" : "success"}
            />
            <StatCard
              label={ru ? "Занятая RAM" : "Reclaimable RAM"}
              value={fmtMem(orphanRamTotal, ru)}
              hint={ru ? "Рабочий набор зависших процессов" : "Working set held by orphans"}
              icon={<Wrench20Regular />}
            />
            <StatCard
              label={ru ? "MCP / LSP / Dev" : "MCP / LSP / Dev"}
              value={`${orphans.filter((o) => o.group === "mcp").length} / ${orphans.filter((o) => o.group === "lsp").length} / ${orphans.filter((o) => o.group === "dev").length}`}
              hint={ru ? "AI-серверы · языковые серверы · dev-сборщики" : "MCP · language servers · dev servers"}
              icon={<Globe20Regular />}
            />
          </div>

          {orphans.length === 0 ? (
            <EmptyState
              icon={<Flash20Regular />}
              title={ru ? "Зависших процессов AI-агентов и dev-рантаймов нет" : "No orphaned dev processes found"}
              description={
                ru
                  ? "Все запущенные node, python, uv, bun, rust-analyzer и MCP-серверы имеют живого родителя."
                  : "All running node, python, uv, bun, rust-analyzer, and MCP processes still have live parents."
              }
            />
          ) : (
            <Card padded={false} className="overflow-hidden">
              <div className="divide-y divide-[var(--border-divider)]">
                {orphans.map((o) => (
                  <div
                    key={o.pid}
                    className="px-4 py-3 flex flex-col sm:flex-row sm:items-center justify-between gap-3 hover:bg-[var(--fill-subtle)]"
                  >
                    <div className="min-w-0 flex-1 space-y-1">
                      <div className="flex items-center gap-2 flex-wrap">
                        <span className="text-sm font-semibold text-[var(--text-primary)]">{o.name}</span>
                        {groupBadge(o.group)}
                        <Badge className="font-mono">PID {o.pid}</Badge>
                        <Badge tone="warning" className="font-mono">
                          {fmtMem(o.memoryBytes, ru)}
                        </Badge>
                      </div>
                      <div className="font-code text-xs text-[var(--text-secondary)] truncate select-all" title={o.cmd}>
                        {o.cmd}
                      </div>
                      <div className="text-xs text-[var(--text-muted)]">{o.why}</div>
                    </div>
                    <WinUIButton
                      variant="standard"
                      size="sm"
                      disabled={o.protected || busyKey !== null}
                      onClick={() => killPids([o], `orphan-${o.pid}`)}
                      icon={<Stop20Regular className="w-4 h-4" />}
                    >
                      {ru ? "Завершить" : "End"}
                    </WinUIButton>
                  </div>
                ))}
              </div>
            </Card>
          )}
        </div>
      )}

      {section === "ports" && (
        <div className="space-y-3">
          <div className="flex items-center justify-between gap-3 flex-wrap">
            <p className="text-xs text-[var(--text-secondary)]">
              {ru
                ? "Показывает процессы, слушающие порты разработки (Vite, Next.js, Postgres, Redis, Ollama, FastAPI). Системные порты защищены."
                : "Shows listening developer ports (Vite, Next.js, Postgres, Redis, Ollama, FastAPI). System ports are protected."}
            </p>
            <label className="flex items-center gap-2 text-xs text-[var(--text-primary)] cursor-pointer">
              <input
                type="checkbox"
                checked={showAllPorts}
                onChange={(e) => setShowAllPorts(e.target.checked)}
              />
              {ru ? "Показать все слушающие TCP-порты" : "Show all listening TCP ports"}
            </label>
          </div>

          <Card padded={false} className="overflow-hidden">
            <div className="divide-y divide-[var(--border-divider)]">
              {ports.map((p) => (
                <div
                  key={p.port}
                  className="px-4 py-2.5 flex flex-col sm:flex-row sm:items-center justify-between gap-2 hover:bg-[var(--fill-subtle)]"
                >
                  <div className="min-w-0 flex-1 space-y-0.5">
                    <div className="flex items-center gap-2 flex-wrap">
                      <span className="font-mono text-sm font-semibold text-[var(--text-primary)]">:{p.port}</span>
                      {p.state === "inUse" ? (
                        <Badge tone="warning">{ru ? "Занят" : "In use"}</Badge>
                      ) : p.state === "system" ? (
                        <Badge tone="accent">
                          <Shield20Filled className="w-3 h-3" />
                          {ru ? "Система" : "System"}
                        </Badge>
                      ) : (
                        <Badge tone="success">{ru ? "Свободен" : "Free"}</Badge>
                      )}
                      {p.hint && <Badge>{p.hint}</Badge>}
                      {p.process && (
                        <span className="text-xs font-medium text-[var(--text-primary)]">
                          {p.process} {p.pid ? `(PID ${p.pid})` : ""}
                        </span>
                      )}
                      {p.memoryBytes ? (
                        <span className="font-mono text-xs text-[var(--text-muted)]">
                          {fmtMem(p.memoryBytes, ru)}
                        </span>
                      ) : null}
                    </div>
                    {p.cmd && (
                      <div className="font-code text-xs text-[var(--text-muted)] truncate select-all" title={p.cmd}>
                        {p.cmd}
                      </div>
                    )}
                  </div>
                  {p.state === "inUse" && p.pid !== null && p.startTicks && (
                    <WinUIButton
                      variant="standard"
                      size="sm"
                      disabled={busyKey !== null}
                      onClick={() => killPids([{ pid: p.pid!, startTicks: p.startTicks! }], `port-${p.port}`)}
                      icon={<Stop20Regular className="w-4 h-4" />}
                    >
                      {ru ? "Освободить порт" : "Free port"}
                    </WinUIButton>
                  )}
                </div>
              ))}
            </div>
          </Card>
        </div>
      )}

      {section === "services" && (
        <div className="space-y-3">
          <div className="flex flex-col lg:flex-row lg:items-center justify-between gap-3">
            <FilterTabs<"dev" | "optional" | "running" | "all">
              items={[
                {
                  id: "dev",
                  label: ru ? "Dev-серверы" : "Dev servers",
                  count: services.filter((s) => s.verdict === "dev").length,
                },
                {
                  id: "optional",
                  label: ru ? "Необязательные" : "Optional",
                  count: services.filter((s) => s.verdict === "optional").length,
                },
                {
                  id: "running",
                  label: ru ? "Запущенные" : "Running",
                  count: services.filter((s) => s.state === "running").length,
                },
                { id: "all", label: ru ? "Все" : "All", count: services.length },
              ]}
              value={serviceFilter}
              onChange={setServiceFilter}
            />

            <div className="relative lg:w-64">
              <Search20Regular className="w-4 h-4 absolute left-2.5 top-2 text-[var(--text-muted)] pointer-events-none" />
              <input
                type="text"
                value={serviceQuery}
                onChange={(e) => setServiceQuery(e.target.value)}
                placeholder={ru ? "Поиск службы..." : "Search services..."}
                className="h-8 w-full rounded-md bg-[var(--bg-input)] border border-[var(--border-card)] pl-8 pr-3 text-sm text-[var(--text-primary)] placeholder-[var(--text-muted)] select-text focus:outline-none focus:border-[var(--accent)]"
              />
            </div>
          </div>

          {filteredServices.length === 0 ? (
            <EmptyState
              icon={<Wrench20Regular />}
              title={ru ? "Подходящих служб не найдено" : "No matching services"}
              description={
                ru
                  ? "Выберите другую вкладку фильтра или очистите поиск."
                  : "Pick another filter tab or clear the search."
              }
            />
          ) : (
            <Card padded={false} className="overflow-hidden">
              <div className="divide-y divide-[var(--border-divider)]">
                {filteredServices.slice(0, 120).map((s) => (
                  <div
                    key={s.name}
                    className="px-4 py-3 flex flex-col lg:flex-row lg:items-center justify-between gap-3 hover:bg-[var(--fill-subtle)]"
                  >
                    <div className="min-w-0 flex-1 space-y-0.5">
                      <div className="flex items-center gap-2 flex-wrap">
                        <span className="text-sm font-semibold text-[var(--text-primary)]">{s.displayName}</span>
                        <span className="font-mono text-xs text-[var(--text-muted)]">{s.name}</span>
                        <Badge tone={s.state === "running" ? "success" : "neutral"}>
                          {s.state === "running" ? (ru ? "Работает" : "Running") : ru ? "Остановлена" : s.state}
                        </Badge>
                        <Badge>{startTypeLabel(s.startType)}</Badge>
                        {s.verdict === "protected" && (
                          <Badge tone="accent">
                            <Shield20Filled className="w-3 h-3" />
                            {ru ? "Защищена" : "Protected"}
                          </Badge>
                        )}
                        {s.verdict === "dev" && <Badge tone="warning">Dev</Badge>}
                        {s.memoryBytes ? (
                          <Badge className="font-mono">{fmtMem(s.memoryBytes, ru)}</Badge>
                        ) : null}
                      </div>
                      {(s.reason || s.description) && (
                        <p className="text-xs text-[var(--text-secondary)] line-clamp-2">
                          {s.reason || s.description}
                        </p>
                      )}
                    </div>

                    {s.canChange && (
                      <div className="flex items-center gap-1.5 flex-wrap shrink-0">
                        {s.state === "running" ? (
                          <WinUIButton
                            variant="standard"
                            size="sm"
                            disabled={busyKey !== null}
                            onClick={() => actService(s.name, "stop")}
                            icon={<Stop20Regular className="w-3.5 h-3.5" />}
                          >
                            {ru ? "Стоп" : "Stop"}
                          </WinUIButton>
                        ) : (
                          <WinUIButton
                            variant="standard"
                            size="sm"
                            disabled={busyKey !== null}
                            onClick={() => actService(s.name, "start")}
                            icon={<Play20Regular className="w-3.5 h-3.5" />}
                          >
                            {ru ? "Старт" : "Start"}
                          </WinUIButton>
                        )}
                        {s.startType !== "delayed" && s.startType === "auto" && (
                          <WinUIButton
                            variant="subtle"
                            size="sm"
                            disabled={busyKey !== null}
                            onClick={() => actService(s.name, "delayed")}
                          >
                            {ru ? "Отложенный" : "Delayed"}
                          </WinUIButton>
                        )}
                        {s.startType !== "manual" && (
                          <WinUIButton
                            variant="subtle"
                            size="sm"
                            disabled={busyKey !== null}
                            onClick={() => actService(s.name, "manual")}
                          >
                            {ru ? "Вручную" : "Manual"}
                          </WinUIButton>
                        )}
                        {s.startType !== "disabled" && (
                          <WinUIButton
                            variant="subtle"
                            size="sm"
                            disabled={busyKey !== null}
                            onClick={() => actService(s.name, "disabled")}
                          >
                            {ru ? "Откл." : "Disable"}
                          </WinUIButton>
                        )}
                      </div>
                    )}
                  </div>
                ))}
              </div>
            </Card>
          )}
        </div>
      )}
    </div>
  );
};

export default DevRuntimeView;
