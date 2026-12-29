import React, { useEffect, useState, Suspense } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Sidebar, NavTab } from "@/components/layout/Sidebar";
import { TitleBar } from "@/components/layout/TitleBar";
import { UpdateBanner } from "@/components/shared/UpdateBanner";
import { UpdateDialog } from "@/components/shared/UpdateDialog";
import { RecoveryAlert } from "@/components/shared/RecoveryAlert";
import { ErrorBoundary } from "@/components/shared/ErrorBoundary";
import { ToastContainer } from "@/components/shared/ToastContainer";
import { DashboardPage } from "@/pages/DashboardPage";
import { useUpdaterStore } from "@/stores/updater-store";
import { useSettingsStore } from "@/stores/settings-store";
import { useI18nStore } from "@/i18n";

// Lazy-loaded secondary pages to minimize cold start footprint and RAM usage
const HistoryPage = React.lazy(() => import("@/pages/HistoryPage").then((m) => ({ default: m.HistoryPage })));
const SettingsPage = React.lazy(() => import("@/pages/SettingsPage").then((m) => ({ default: m.SettingsPage })));
const CleanupPage = React.lazy(() => import("@/pages/CleanupPage").then((m) => ({ default: m.CleanupPage })));
const StoragePage = React.lazy(() => import("@/pages/StoragePage").then((m) => ({ default: m.StoragePage })));
const LargeFilesPage = React.lazy(() => import("@/pages/LargeFilesPage").then((m) => ({ default: m.LargeFilesPage })));
const DuplicatesPage = React.lazy(() => import("@/pages/DuplicatesPage").then((m) => ({ default: m.DuplicatesPage })));
const StartupPage = React.lazy(() => import("@/pages/StartupPage").then((m) => ({ default: m.StartupPage })));
const ApplicationsPage = React.lazy(() => import("@/pages/ApplicationsPage").then((m) => ({ default: m.ApplicationsPage })));
const SystemMaintenancePage = React.lazy(() => import("@/pages/SystemMaintenancePage").then((m) => ({ default: m.SystemMaintenancePage })));
const PrivacyPage = React.lazy(() => import("@/pages/PrivacyPage").then((m) => ({ default: m.PrivacyPage })));
const OptimizationPage = React.lazy(() => import("@/pages/OptimizationPage").then((m) => ({ default: m.OptimizationPage })));

const PageLoadingFallback: React.FC = () => {
  const { t } = useI18nStore();
  return (
    <div className="flex flex-col items-center justify-center h-full min-h-[360px] text-[var(--text-secondary)] space-y-3">
      <div className="w-7 h-7 rounded-full border-2 border-[#0078d4]/30 border-t-[#0078d4] animate-spin" />
      <span className="text-xs font-medium tracking-wide opacity-80">{t.common.loading}</span>
    </div>
  );
};

export interface NavOptions {
  drive?: string;
  cleanupTab?: "system" | "projects" | "aiAndToolchains";
  autoScan?: boolean;
}

export const App: React.FC = () => {
  const [currentTab, setCurrentTab] = useState<NavTab>("dashboard");
  const [navOptions, setNavOptions] = useState<NavOptions | null>(null);
  const [navNonce, setNavNonce] = useState<number>(0);

  const handleNavigate = (tab: NavTab, options?: NavOptions) => {
    setNavOptions(options ?? null);
    setNavNonce((n) => n + 1);
    setCurrentTab(tab);
  };

  const handleSidebarSelect = (tab: NavTab) => {
    setNavOptions(null);
    setCurrentTab(tab);
  };

  // Handle Explorer context menu launch (`--analyze <path>`) on both cold start and warm single-instance
  useEffect(() => {
    invoke<string | null>("take_pending_analyze_path_cmd")
      .then((pending) => {
        if (pending) {
          handleNavigate("storage", { drive: pending, autoScan: true });
        }
      })
      .catch(() => {});

    let unlisten: (() => void) | null = null;
    listen<string>("diskspace-open-analyze", (ev) => {
      if (ev.payload) {
        handleNavigate("storage", { drive: ev.payload, autoScan: true });
      }
    })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {});

    return () => {
      if (unlisten) unlisten();
    };
  }, []);
  // The sidebar remembers whether it was collapsed, and starts collapsed in a
  // narrow window so the page keeps enough room.
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() => {
    try {
      const saved = localStorage.getItem("fmd.sidebarCollapsed");
      if (saved !== null) return saved === "1";
    } catch {
      /* storage unavailable */
    }
    return typeof window !== "undefined" && window.innerWidth < 1000;
  });
  const toggleSidebar = () =>
    setSidebarCollapsed((prev) => {
      try {
        localStorage.setItem("fmd.sidebarCollapsed", prev ? "0" : "1");
      } catch {
        /* storage unavailable */
      }
      return !prev;
    });

  const startAutomaticChecks = useUpdaterStore((s) => s.startAutomaticChecks);
  const { autoCheckUpdates } = useSettingsStore();

  // Upstream FreeMyDisk auto-updater is disabled in the DiskSpace fork so upstream
  // releases never overwrite local fork builds.
  void startAutomaticChecks;
  void autoCheckUpdates;

  const renderContent = () => {
    switch (currentTab) {
      case "dashboard":
        return <DashboardPage onNavigate={handleNavigate} />;
      case "history":
        return <HistoryPage />;
      case "settings":
        return <SettingsPage />;
      case "cleanup":
        return (
          <CleanupPage
            onMaintenance={() => handleNavigate("maintenance")}
            initialTab={navOptions?.cleanupTab}
            initialDrive={navOptions?.drive}
            autoScanProjects={navOptions?.autoScan}
            navNonce={navNonce}
          />
        );
      case "storage":
        return (
          <StoragePage
            initialDrive={navOptions?.drive}
            autoScan={navOptions?.autoScan}
            navNonce={navNonce}
          />
        );
      case "large_files":
        return <LargeFilesPage initialDrive={navOptions?.drive} />;
      case "duplicates":
        return <DuplicatesPage initialDrive={navOptions?.drive} />;
      case "privacy":
        return <PrivacyPage />;
      case "applications":
        return <ApplicationsPage />;
      case "startup":
        return <StartupPage />;
      case "maintenance":
        return <SystemMaintenancePage />;
      case "optimization":
        return <OptimizationPage />;
      default:
        return <DashboardPage onNavigate={handleNavigate} />;
    }
  };

  return (
    <ErrorBoundary onReset={() => handleSidebarSelect("dashboard")}>
      <div className="flex flex-col h-screen bg-[var(--bg-shell)] text-[var(--text-primary)] font-sans overflow-hidden select-none transition-colors duration-200">
        {/* App Body: Sidebar + Content */}
        <div className="flex flex-1 min-h-0 overflow-hidden">
          {/* Collapsible Navigation Sidebar */}
          <Sidebar
            currentTab={currentTab}
            onSelectTab={handleSidebarSelect}
            collapsed={sidebarCollapsed}
            onToggleCollapse={toggleSidebar}
          />

          {/* Main Content Column */}
          <div className="flex-1 flex flex-col min-w-0">
          <TitleBar title="DiskSpace" />
          <div className="flex-1 flex flex-col min-h-0 bg-[var(--bg-page)] rounded-tl-lg border-l border-t border-[var(--border-divider)] overflow-hidden">
            <UpdateBanner />
            <RecoveryAlert onNavigateToHistory={() => setCurrentTab("history")} />

            {/* Page Content */}
            <main className="flex-1 min-h-0 bg-[var(--bg-page)] overflow-auto relative">
              <Suspense fallback={<PageLoadingFallback />}>
                {renderContent()}
              </Suspense>
            </main>
          </div>
          </div>
        </div>
        <UpdateDialog />
        <ToastContainer />
      </div>
    </ErrorBoundary>
  );
};

export default App;
