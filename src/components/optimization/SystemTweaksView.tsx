import React, { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18nStore } from "@/i18n";
import { toast } from "@/stores/toast-store";
import { Card, Badge, StatCard, FilterTabs } from "@/components/ui";
import { WinUIButton } from "@/components/winui/WinUIButton";
import { WinUIToggle } from "@/components/winui/WinUIToggle";
import {
  ArrowUndo20Regular,
  FolderOpen20Regular,
  Shield16Regular,
  ShieldCheckmark20Regular,
  Wrench20Regular,
} from "@fluentui/react-icons";

type TweakCategory = "explorer" | "taskbar" | "privacy" | "gaming" | "storage";

interface SystemTweakItem {
  id: string;
  category: TweakCategory;
  title: string;
  description: string;
  applied: boolean;
  applicable: boolean;
  requires_admin: boolean;
  requires_explorer_restart: boolean;
  current_value: string;
  optimized_value: string;
  has_backup: boolean;
}

interface SystemTweaksOverview {
  windows_build: number;
  is_elevated: boolean;
  total_count: number;
  applied_count: number;
  backup_count: number;
  items: SystemTweakItem[];
}

interface SystemTweakActionResult {
  id: string;
  success: boolean;
  applied: boolean;
  message: string;
  requires_explorer_restart: boolean;
}

interface ExplorerMenuStatus {
  enabled: boolean;
  menu_title: string;
  registered_executable: string | null;
  current_executable: string;
  executable_matches: boolean;
  classic_menu_enabled: boolean;
}

export const SystemTweaksView: React.FC<{ refreshToken?: number }> = ({ refreshToken = 0 }) => {
  const { locale } = useI18nStore();
  const ru = locale === "ru";
  const [overview, setOverview] = useState<SystemTweaksOverview | null>(null);
  const [menuStatus, setMenuStatus] = useState<ExplorerMenuStatus | null>(null);
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [menuBusy, setMenuBusy] = useState(false);
  const [undoBusy, setUndoBusy] = useState(false);
  const [category, setCategory] = useState<"all" | TweakCategory>("all");
  const [search, setSearch] = useState("");

  const loadAll = useCallback(async () => {
    setLoading(true);
    try {
      const [tw, ms] = await Promise.all([
        invoke<SystemTweaksOverview>("get_system_tweaks_overview_cmd"),
        invoke<ExplorerMenuStatus>("get_explorer_menu_status_cmd"),
      ]);
      setOverview(tw);
      setMenuStatus(ms);
    } catch (e) {
      toast.error(ru ? "Ошибка загрузки настроек" : "Failed to load tweaks", String(e));
    } finally {
      setLoading(false);
    }
  }, [ru]);

  useEffect(() => {
    void loadAll();
  }, [loadAll, refreshToken]);

  const handleToggleTweak = async (item: SystemTweakItem) => {
    setBusyId(item.id);
    try {
      const res = await invoke<SystemTweakActionResult>("set_system_tweak_cmd", {
        id: item.id,
        enable: !item.applied,
      });
      if (res.success) {
        toast.success(
          item.title,
          res.requires_explorer_restart
            ? `${res.message}. ${ru ? "Для применения перезапустите Проводник." : "Restart Explorer to apply."}`
            : res.message
        );
      } else {
        toast.warning(item.title, res.message);
      }
      await loadAll();
    } catch (e) {
      toast.error(item.title, String(e));
    } finally {
      setBusyId(null);
    }
  };

  const handleUndoAll = async () => {
    setUndoBusy(true);
    try {
      const count = await invoke<number>("undo_all_system_tweaks_cmd");
      toast.success(
        ru ? "Настройки восстановлены" : "Tweaks Restored",
        ru ? `Возвращено исходных значений: ${count}` : `Restored ${count} settings`
      );
      await loadAll();
    } catch (e) {
      toast.warning(ru ? "Частичный откат" : "Partial Undo", String(e));
      await loadAll();
    } finally {
      setUndoBusy(false);
    }
  };

  const handleToggleExplorerMenu = async (nextEnabled: boolean) => {
    setMenuBusy(true);
    try {
      const res = await invoke<ExplorerMenuStatus>("set_explorer_menu_enabled_cmd", {
        enabled: nextEnabled,
        title: "Анализировать в DiskSpace",
      });
      setMenuStatus(res);
      toast.success(
        ru ? "Контекстное меню Проводника" : "Explorer Context Menu",
        nextEnabled
          ? ru
            ? "Пункт «Анализировать в DiskSpace» добавлен в меню папок и дисков (HKCU, без UAC)."
            : "Added 'Analyze in DiskSpace' to folder and drive context menus."
          : ru
          ? "Пункт меню Проводника удалён."
          : "Removed Explorer context menu entry."
      );
    } catch (e) {
      toast.error(ru ? "Ошибка меню Проводника" : "Explorer Menu Error", String(e));
    } finally {
      setMenuBusy(false);
    }
  };

  const filteredItems = useMemo(() => {
    if (!overview) return [];
    const q = search.trim().toLowerCase();
    return overview.items.filter((item) => {
      if (!item.applicable) return false;
      if (category !== "all" && item.category !== category) return false;
      if (q && !item.title.toLowerCase().includes(q) && !item.description.toLowerCase().includes(q)) {
        return false;
      }
      return true;
    });
  }, [overview, category, search]);

  const catLabel = (c: TweakCategory): string => {
    switch (c) {
      case "explorer":
        return ru ? "Проводник" : "Explorer";
      case "taskbar":
        return ru ? "Панель и Пуск" : "Taskbar & Start";
      case "privacy":
        return ru ? "Приватность и ИИ" : "Privacy & AI";
      case "gaming":
        return ru ? "Игры и отклик" : "Gaming & UI";
      case "storage":
        return ru ? "ФС и разработка" : "FS & Dev";
    }
  };

  return (
    <div className="space-y-4">
      {/* Explorer Context Menu Card */}
      <Card className="space-y-2.5">
        <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-3">
          <div className="flex items-start gap-3 min-w-0">
            <div className="w-9 h-9 rounded-lg bg-[var(--fill-subtle)] border border-[var(--border-card)] flex items-center justify-center shrink-0 text-[var(--accent-text)]">
              <FolderOpen20Regular className="w-5 h-5" />
            </div>
            <div className="min-w-0">
              <div className="flex items-center gap-2 flex-wrap">
                <h3 className="text-sm font-semibold text-[var(--text-primary)]">
                  {ru
                    ? "Пункт «Анализировать в DiskSpace» в контекстном меню Проводника"
                    : "Explorer Context Menu ('Analyze in DiskSpace')"}
                </h3>
                <Badge tone={menuStatus?.enabled ? "success" : "neutral"}>
                  {menuStatus?.enabled ? (ru ? "Включено" : "Enabled") : ru ? "Выключено" : "Disabled"}
                </Badge>
                <Badge tone="accent">HKCU · {ru ? "без UAC" : "No UAC"}</Badge>
              </div>
              <p className="text-xs text-[var(--text-secondary)] mt-0.5">
                {ru
                  ? "Добавляет пункт по ПКМ на любой папке и диске (C:, D:, G:). Открывает «Карту диска» сразу на выбранной папке. Полностью портативно, без установки и без прав администратора."
                  : "Adds a right-click action on folders and drives to open Disk Map directly on that path. Fully portable, per-user HKCU without UAC."}
              </p>
              {menuStatus?.enabled && !menuStatus.classic_menu_enabled && (
                <p className="text-xs text-[var(--text-muted)] mt-1">
                  {ru
                    ? "В Windows 11 пункт доступен через Shift+ПКМ или «Показать дополнительные параметры» (либо включите ниже «Классическое контекстное меню Windows 10», чтобы видеть его сразу)."
                    : "On Windows 11, appears under Shift+Right-Click / Show more options (or enable Classic Context Menu below)."}
                </p>
              )}
              {menuStatus?.enabled && !menuStatus.executable_matches && (
                <div className="flex items-center gap-2 mt-1.5">
                  <span className="text-xs text-[var(--brand-amber)]">
                    {ru
                      ? `Меню указывает на другой exe (${menuStatus.registered_executable}).`
                      : `Points to a different exe (${menuStatus.registered_executable}).`}
                  </span>
                  <WinUIButton
                    variant="subtle"
                    size="sm"
                    onClick={() => handleToggleExplorerMenu(true)}
                    disabled={menuBusy}
                  >
                    {ru ? "Обновить путь" : "Update path"}
                  </WinUIButton>
                </div>
              )}
            </div>
          </div>

          <div className="shrink-0">
            <WinUIToggle
              checked={Boolean(menuStatus?.enabled)}
              onChange={(checked) => handleToggleExplorerMenu(checked)}
              disabled={menuBusy || loading}
            />
          </div>
        </div>
      </Card>

      {/* Stats + Undo All */}
      {overview && (
        <div className="grid gap-3 sm:grid-cols-3">
          <StatCard
            label={ru ? "Безопасных настроек" : "Safe Settings"}
            value={overview.total_count}
            hint={`Windows Build ${overview.windows_build || "?"}`}
            icon={<Wrench20Regular />}
          />
          <StatCard
            label={ru ? "Активно сейчас" : "Currently Applied"}
            value={`${overview.applied_count} / ${overview.total_count}`}
            tone="accent"
            icon={<ShieldCheckmark20Regular />}
          />
          <Card className="flex items-center justify-between gap-3">
            <div>
              <div className="text-xs text-[var(--text-secondary)]">
                {ru ? "Точка отката (JSON)" : "Recovery Backup"}
              </div>
              <div className="text-base font-semibold font-ibm-mono text-[var(--text-primary)]">
                {overview.backup_count} {ru ? "измен." : "saved"}
              </div>
            </div>
            <WinUIButton
              variant="standard"
              size="sm"
              onClick={handleUndoAll}
              disabled={undoBusy || overview.backup_count === 0}
              icon={<ArrowUndo20Regular className="w-4 h-4" />}
            >
              {ru ? "Откатить всё" : "Undo All"}
            </WinUIButton>
          </Card>
        </div>
      )}

      {/* Filter + Search */}
      <Card className="space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <FilterTabs<"all" | TweakCategory>
            items={[
              { id: "all", label: ru ? "Все" : "All", count: overview?.total_count ?? 0 },
              { id: "explorer", label: catLabel("explorer") },
              { id: "taskbar", label: catLabel("taskbar") },
              { id: "privacy", label: catLabel("privacy") },
              { id: "gaming", label: catLabel("gaming") },
              { id: "storage", label: catLabel("storage") },
            ]}
            value={category}
            onChange={setCategory}
          />
          <input
            type="text"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder={ru ? "Поиск настройки..." : "Filter settings..."}
            className="h-8 px-3 rounded-md bg-[var(--bg-input)] border border-[var(--border-card)] text-xs text-[var(--text-primary)] focus:outline-none focus:border-[var(--accent)] w-52"
          />
        </div>
        <div className="text-xs text-[var(--text-muted)]">
          {ru
            ? "Опасные твики (отключение Defender, SmartScreen, VBS, SMB2, System Restore и Windows Update) сознательно исключены. Каждое изменение проверяется чтением из реестра и сохраняет исходное значение для точного отката."
            : "High-risk tweaks (disabling Defender, SmartScreen, VBS, SMB2, System Restore, or Windows Update) are intentionally excluded. Every change is readback-verified with exact rollback."}
        </div>
      </Card>

      {/* Catalog List */}
      <Card padded={false} className="overflow-hidden divide-y divide-[var(--border-divider)]">
        {filteredItems.map((item) => {
          const needsAdminNow = item.requires_admin && !(overview?.is_elevated ?? false);
          return (
            <div
              key={item.id}
              className="px-4 py-3 flex items-center justify-between gap-4 hover:bg-[var(--fill-subtle)]"
            >
              <div className="min-w-0 space-y-0.5">
                <div className="flex items-center gap-2 flex-wrap">
                  <span className="text-sm font-medium text-[var(--text-primary)]">{item.title}</span>
                  <Badge>{catLabel(item.category)}</Badge>
                  {item.requires_admin && (
                    <Badge tone={needsAdminNow ? "warning" : "neutral"}>
                      <Shield16Regular className="w-3 h-3" />
                      {ru ? "HKLM · Админ" : "HKLM · Admin"}
                    </Badge>
                  )}
                  {item.has_backup && (
                    <Badge tone="accent">{ru ? "Есть откат" : "Backed up"}</Badge>
                  )}
                </div>
                <p className="text-xs text-[var(--text-secondary)]">{item.description}</p>
                <div className="text-[11px] font-ibm-mono text-[var(--text-muted)]">
                  {ru ? "Сейчас:" : "Current:"} {item.current_value} · {ru ? "Оптим.:" : "Target:"}{" "}
                  {item.optimized_value}
                </div>
              </div>

              <div className="shrink-0 flex items-center gap-2">
                <WinUIToggle
                  checked={item.applied}
                  onChange={() => handleToggleTweak(item)}
                  disabled={busyId === item.id || needsAdminNow}
                />
              </div>
            </div>
          );
        })}
      </Card>
    </div>
  );
};
