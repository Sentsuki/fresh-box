import { useEffect } from "react";
import { DaemonGate } from "./components/global/DaemonGate";
import { ErrorBoundary } from "./components/global/ErrorBoundary";
import { GlobalToaster } from "./components/global/GlobalToaster";
import { PageTransition } from "./components/layout/PageTransition";
import { Sidebar } from "./components/layout/Sidebar";
import { TitleBar } from "./components/layout/TitleBar";
import { Spinner } from "./components/ui/Spinner";
import { initializeApp } from "./hooks/useInit";
import { useTauriEvent } from "./hooks/useTauriEvent";
import { useTheme } from "./hooks/useTheme";
import { useToast } from "./hooks/useToast";
import { listProfiles } from "./services/api";
import { useConfigStore } from "./stores/configStore";
import { useSettingsStore } from "./stores/settingsStore";
import { useUpdateStore } from "./stores/updateStore";
import Connections from "./pages/Connections";
import Advanced from "./pages/Advanced";
import Logs from "./pages/Logs";
import Overview from "./pages/Overview";
import Profiles from "./pages/Profiles";
import Proxies from "./pages/Proxies";
import Settings from "./pages/Settings";
import { useAppStore } from "./stores/appStore";
import type { AppPage } from "./types/app";
import { useProxyStore } from "./stores/proxyStore";
import { useDaemonConnectionListener } from "./hooks/useDaemonConnection";
import { useWindowVisibilityListener } from "./hooks/useWindowVisibility";

function LoadingScreen() {
  return (
    <div className="flex h-full w-full items-center justify-center bg-(--wb-surface-base)">
      <div className="flex flex-col items-center gap-3">
        <Spinner size="lg" />
        <span className="text-sm text-(--wb-text-secondary)">Loading...</span>
      </div>
    </div>
  );
}

/**
 * 哪些页面离开 daemon 连接就没有内容可显示 —— 只有它们经过 `DaemonGate`。
 *
 * 其余页面在连不上时反而最有用：在 Settings 里更新应用、重装或卸载服务，在
 * Profiles 里导入配置，在 Advanced 里看崩溃报告、测直连。它们也有用户正在
 * 编辑的内容（Config Override），不能因为连接抖一下就被卸载掉。
 */
const NEEDS_DAEMON: Record<AppPage, boolean> = {
  overview: true,
  proxy: true,
  connections: true,
  logs: true,
  profiles: false,
  advanced: false,
  settings: false,
};

function PageContent({ page }: { page: AppPage }) {
  switch (page) {
    case "overview":
      return <Overview />;
    case "proxy":
      return <Proxies />;
    case "connections":
      return <Connections />;
    case "logs":
      return <Logs />;
    case "profiles":
      return <Profiles />;
    case "advanced":
      return <Advanced />;
    case "settings":
      return <Settings />;
    default:
      return <Overview />;
  }
}

export default function App() {
  const initialized = useAppStore((s) => s.initialized);
  const currentPage = useAppStore((s) => s.currentPage);
  useTheme();
  const toast = useToast();
  useWindowVisibilityListener();
  useDaemonConnectionListener();

  useEffect(() => {
    void initializeApp().catch((err: unknown) => {
      console.error("Failed to initialize:", err);
      useAppStore.getState().markInitialized();
    });
  }, []);

  useTauriEvent("tray-proxy-switched", () => {
    void useProxyStore.getState().refreshOverview();
  });

  // The backend's background auto-update scheduler (see
  // `spawn_auto_update_scheduler`) fires this after refreshing one or more
  // subscriptions on its own, with no user action involved — refetch so
  // the Profiles page's `lastUpdated` timestamps (and the config's actual
  // content) don't sit stale until the user happens to navigate away and
  // back.
  useTauriEvent("profiles-auto-updated", () => {
    void listProfiles().then((profiles) =>
      useConfigStore.getState().setProfiles(profiles),
    );
  });

  // Startup update flow — runs once settings are hydrated (`initialized`
  // implies `initializeApp()`'s `settings.hydrate()` already completed, see
  // that hook's doc comment). Two things happen here, mirroring the
  // official desktop client's own opt-in default
  // (`config::app_settings::UpdateSettings`):
  //   - First launch ever (or any launch before an answer was given): ask
  //     once whether to enable automatic checks at all. Answering either
  //     way marks the prompt "answered" so it never asks again.
  //   - Every launch after that, only if the user said yes: check once,
  //     and — if it finds a version newer than the last one already shown
  //     — surface it as a toast pointing at Settings, rather than
  //     re-announcing the same available update on every single launch.
  useEffect(() => {
    if (!initialized) return;

    const runStartupCheck = async () => {
      const update = await useUpdateStore.getState().checkNow();
      if (!update) return;
      const lastShown =
        useSettingsStore.getState().settings.updates.last_shown_update_version;
      if (update.version === lastShown) return;
      toast.updateAvailable(update.version, () => {
        useAppStore.getState().setCurrentPage("settings");
      });
      void useSettingsStore
        .getState()
        .setLastShownUpdateVersion(update.version);
    };

    const { check_update_enabled, update_check_prompted } =
      useSettingsStore.getState().settings.updates;

    if (!update_check_prompted) {
      toast.enableUpdateCheckPrompt(
        () => {
          const settings = useSettingsStore.getState();
          void settings.setCheckUpdateEnabled(true);
          void settings.setUpdateCheckPrompted();
          void runStartupCheck();
        },
        () => {
          void useSettingsStore.getState().setUpdateCheckPrompted();
        },
      );
      return;
    }

    if (check_update_enabled) {
      void runStartupCheck();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [initialized]);

  if (!initialized) {
    return <LoadingScreen />;
  }

  return (
    <div
      className="flex flex-col h-full w-full overflow-hidden"
      style={{ background: "var(--wb-surface-base)" }}
    >
      <TitleBar />
      <div className="flex flex-1 min-h-0 overflow-hidden">
        <Sidebar />
        <main className="flex-1 min-w-0 overflow-hidden flex flex-col bg-(--wb-surface-base) border-t border-l border-(--wb-border-subtle)">
          <PageTransition pageKey={currentPage}>
            <div className="flex-1 overflow-y-auto">
              <div className="max-w-7xl mx-auto w-full p-5">
                <ErrorBoundary key={currentPage}>
                  {/* daemon 连接相位的唯一闸门 —— 见 DaemonGate 的注释：
                        相位穷举由类型系统保证，漏掉一个是编译错误。 */}
                  {NEEDS_DAEMON[currentPage] ? (
                    <DaemonGate>
                      <PageContent page={currentPage} />
                    </DaemonGate>
                  ) : (
                    <PageContent page={currentPage} />
                  )}
                </ErrorBoundary>
              </div>
            </div>
          </PageTransition>
        </main>
      </div>
      <GlobalToaster />
    </div>
  );
}
