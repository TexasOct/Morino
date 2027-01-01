import { LAYOUT } from "@morino/kit";
import type { AppAction, SettingsCategory } from "@morino/sdk";
import { effect, platform, windowSize } from "nsh";
import {
  MorinoCore,
  MorinoHost,
  MorinoI18n,
  MorinoNotifications,
  MorinoPreferences,
  MorinoRuntime,
  MorinoSurface,
  MorinoUpdates,
} from "morino-client/native";
import { dispatch } from "@/host/actions";
import { isKeyboardVisible, isWindowForeground } from "@/host/window";
import { installBuiltinPlugins } from "@/plugins/catalog";
import { defineFrontendSlice, registerFrontendAction } from "@/state/registry";
import {
  applyPreferencesSnapshot,
  applyRustTheme,
  attachLiveLocale,
  attachLivePreferences,
  attachLiveSettingsNav,
  localeVersion,
  locales,
  preferences,
} from "@/state/preferences";
import { startMobileUpdater } from "@/state/mobileUpdater";
import { attachLiveNotificationCenter } from "@/state/notifications";
import {
  attachLiveNotifications,
  attachLiveResize,
  attachLiveUpdates,
  bindSystemEnvironment,
  notificationsReady,
  quantizeWindowGeometry,
  systemEnvironmentReady,
  updatesReady,
} from "@/state/system";
import {
  drawerClosing,
  drawerOpen,
  drawerWidthRequest,
  getDrawerGeometry,
  isCompactLayout,
  isDrawerOpen,
  isDrawerOverlay,
  isSidebarDocked,
  isSidebarSearchOpen,
  isSinglePaneLayout,
  navigatorMode,
  projectOrder,
  reorderKeys,
  saveSidebarOrder,
  sessionsHeightRequest,
  setNavigatorMode,
  setSettingsCategory,
  setSidebarOpen,
  setSidebarSearch,
  setSidebarSearchOpen,
  settingsCategory,
  sidebarOpen,
  sidebarOverlayClosing,
  sidebarOverlayOpen,
  sidebarSearch,
  sidebarWidth,
  sidebarWidthRequest,
  toggleSidebar,
  toggleSidebarSearchOpen,
  workspaceOrder,
} from "@/state/layout";
import {
  activeWorkspace,
  attachLiveWorkspace,
  collapsedProjects,
  runtimeInfo,
  selectedHostFilter,
  setHostFilter,
  toggleProject,
  workspace,
  workspaceOverride,
  workspaceReady,
} from "@/state/workspace";
import { attachLiveSurface, setFrameViewportMetrics } from "@/surface/store";

export * from "@/state/dialogs";
export * from "@/state/layout";
export * from "@/state/notifications";
export * from "@/state/preferences";
export * from "@/state/system";
export * from "@/state/workspace";

export function reorderProjects(moving: string, target: string, after: boolean) {
  const current = projectOrder();
  const next = reorderKeys(
    [...current, ...(workspace().projects ?? []).map((project) => project.id).filter((id) => !current.includes(id))],
    moving,
    target,
    after,
  );
  projectOrder.set(next);
  saveSidebarOrder();
}

export function reorderWorkspaces(projectId: string, moving: string, target: string, after: boolean) {
  const all = workspaceOrder();
  const current =
    all[projectId] ??
    (workspace().workspaces ?? [])
      .filter((entry) => entry.projectId === projectId)
      .map((entry) => entry.key);
  const next = reorderKeys(
    [
      ...current,
      ...(workspace().workspaces ?? [])
        .filter((entry) => entry.projectId === projectId)
        .map((entry) => entry.key)
        .filter((key) => !current.includes(key)),
    ],
    moving,
    target,
    after,
  );
  workspaceOrder.set({ ...all, [projectId]: next });
  saveSidebarOrder();
}

defineFrontendSlice("shell", {
  sidebarOpen,
  sidebarOverlayOpen,
  sidebarOverlayClosing,
  sidebarWidthRequest,
  sessionsHeightRequest,
  projectOrder,
  workspaceOrder,
  navigatorMode,
  drawerOpen,
  drawerClosing,
  drawerWidthRequest,
  settingsCategory,
  sidebarSearch,
  selectedHostFilter,
  collapsedProjects,
  systemEnvironmentReady,
  updatesReady,
  notificationsReady,
  workspaceReady,
  workspaceOverride,
});

defineFrontendSlice("projection", {
  preferences,
  locales,
  localeVersion,
  runtimeInfo,
  workspace,
  activeWorkspace,
});

let pluginsInstalled = false;
let workspaceBootStarted = false;
let hostCommandsStop: (() => void) | null = null;

/** Reactively pushes window geometry and focus facts to the Rust core without polling. */
export function bindHostViewSync() {
  let lastKey = "";
  effect(() => {
    const size = windowSize();
    const compact = isCompactLayout();
    const singlePane = isSinglePaneLayout();
    const kb = isKeyboardVisible();
    const fg = isWindowForeground();
    const key = `${size.width}:${size.height}:${compact ? 1 : 0}:${singlePane ? 1 : 0}:${kb ? 1 : 0}:${fg ? 1 : 0}`;
    if (key === lastKey) return;
    lastKey = key;
    try {
      MorinoCore.syncHostView(size.width, size.height, compact, singlePane, kb, fg);
    } catch {
      // Isolated previews may omit the native core.
    }
  });
}

export function initAppStore(autoConnect = true) {
  applyRustTheme(preferences());
  setFrameViewportMetrics(() => {
    const sidebar = isSidebarDocked() ? sidebarWidth() : 0;
    const drawer =
      isDrawerOpen() && !isDrawerOverlay()
        ? getDrawerGeometry().width + LAYOUT.cardGap
        : 0;
    return {
      width: Math.max(0, quantizeWindowGeometry(windowSize().width) - sidebar - drawer - LAYOUT.canvasInset * 2),
      height: Math.max(0, quantizeWindowGeometry(windowSize().height) - LAYOUT.windowHeaderHeight - LAYOUT.canvasInset * 2),
      compact: isSinglePaneLayout(),
    };
  });
  if (!pluginsInstalled) {
    pluginsInstalled = true;
    installBuiltinPlugins();
  }
  if (workspaceBootStarted) return;
  workspaceBootStarted = true;
  queueMicrotask(() => {
    const dispatchHostCommands = (commands: ReturnType<typeof MorinoCore.takeHostCommands>) => {
      for (const command of commands) {
        try {
          const payload = JSON.parse(command.payloadJson) as Record<string, unknown>;
          void dispatch({ ...payload, type: command.action } as AppAction);
        } catch {
          // Malformed native payloads are ignored; the core remains authoritative.
        }
      }
    };
    if (!hostCommandsStop) {
      try {
        hostCommandsStop = MorinoCore.onHostCommands(dispatchHostCommands);
      } catch {
        // Isolated tests may omit the live native host command bridge.
      }
    }
    MorinoSurface.subscribe()
      .then((accessor) => {
        attachLiveSurface(typeof accessor === "function" ? accessor : null);
      })
      .catch(() => attachLiveSurface(null));
    runtimeInfo.set(MorinoRuntime.info());
    locales.set(MorinoI18n.supportedLocales());
    MorinoPreferences.state()
      .then((accessor) => {
        attachLivePreferences(typeof accessor === "function" ? accessor : null);
      })
      .catch(() => attachLivePreferences(null));
    MorinoPreferences.settingsNavState()
      .then((accessor) => {
        attachLiveSettingsNav(typeof accessor === "function" ? accessor : null);
      })
      .catch(() => attachLiveSettingsNav(null));
    MorinoI18n.locale()
      .then((accessor) => {
        attachLiveLocale(typeof accessor === "function" ? accessor : null);
      })
      .catch(() => attachLiveLocale(null));
    MorinoHost.systemEnvironment()
      .then((accessor) => {
        bindSystemEnvironment(typeof accessor === "function" ? accessor : null);
      })
      .catch(() => bindSystemEnvironment(null));
    MorinoHost.liveResize()
      .then((accessor) => {
        attachLiveResize(typeof accessor === "function" ? accessor : null);
      })
      .catch(() => attachLiveResize(null));
    if (platform.os === "android" || platform.os === "ios") {
      startMobileUpdater();
    } else {
      MorinoUpdates.start()
        .then((accessor) => {
          attachLiveUpdates(typeof accessor === "function" ? accessor : null);
        })
        .catch(() => attachLiveUpdates(null));
    }
    MorinoNotifications.start()
      .then((accessor) => {
        attachLiveNotifications(typeof accessor === "function" ? accessor : null);
      })
      .catch(() => attachLiveNotifications(null));
    MorinoNotifications.centerState()
      .then((accessor) => {
        attachLiveNotificationCenter(typeof accessor === "function" ? accessor : null);
      })
      .catch(() => attachLiveNotificationCenter(null));
    void MorinoPreferences.applyCurrentTheme()
      .then((snap) => {
        if (snap) applyPreferencesSnapshot(snap);
      })
      .catch(() => {
        applyPreferencesSnapshot(MorinoPreferences.snapshot());
      });
    MorinoRuntime.startWorkspace(autoConnect)
      .then((accessor) => {
        attachLiveWorkspace(typeof accessor === "function" ? accessor : null);
      })
      .catch(() => {
        // Headless tests or offline runs may not have a running daemon.
      });
  });
}

registerFrontendAction("ToggleSidebar", () => toggleSidebar());
registerFrontendAction("SetSidebarOpen", (payload) => {
  if (typeof payload === "object" && payload !== null && "open" in payload && typeof payload.open === "boolean") {
    setSidebarOpen(payload.open);
  }
});
registerFrontendAction("SetNavigatorMode", (payload) => {
  if (typeof payload === "object" && payload !== null && "mode" in payload) {
    if (payload.mode === "projects" || payload.mode === "activity") setNavigatorMode(payload.mode);
  }
});
registerFrontendAction("SetSidebarSearch", (payload) => {
  if (typeof payload === "object" && payload !== null && "query" in payload) {
    setSidebarSearch(String(payload.query ?? ""));
  }
});
registerFrontendAction("SetHostFilter", (payload) => {
  if (typeof payload === "object" && payload !== null && "hostKey" in payload) {
    setHostFilter(typeof payload.hostKey === "string" ? payload.hostKey : null);
  }
});
registerFrontendAction("ToggleProject", (payload) => {
  if (typeof payload === "object" && payload !== null && "projectId" in payload && typeof payload.projectId === "string") {
    toggleProject(payload.projectId);
  }
});
registerFrontendAction("SetSettingsCategory", (payload) => {
  if (typeof payload === "object" && payload !== null && "category" in payload) {
    setSettingsCategory(payload.category as SettingsCategory);
  }
});
