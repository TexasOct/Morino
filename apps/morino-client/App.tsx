import { TYPE } from "@morino/kit";
import { CoreShellOverlays, CoreSurfaceMaterial, CoreSurfacePump, MorinoHost } from "morino-client/native";
import {
  Button,
  LAYOUT,
  MATERIAL,
  materialEnabled,
  registerModalOcclusionHandler,
  setUnifiedOverlayGlass,
  shellOpacity,
  skyOpacity,
} from "@morino/kit";
import { colorScheme, ErrorBoundary, effect, keyboardFrame, mount, platform, safeArea, Text, token, View } from "nsh";
import { Application, Window } from "nsh/desktop";
import { BackHandler } from "nsh/mobile";
import { dispatch } from "@/host/actions";
import { renderPluginShellOverlays } from "@/plugins/registry";
import {
  applyWindowMaterial,
  bindMainWindow,
  getWindowMode,
  isWindowOpen,
  markWindowHidden,
  openCloseChoice,
  setKeyboardVisible,
  setWindowFocused,
  setWindowMode,
  showWindow,
  titlebarHeight,
  windowControlInset,
} from "@/host/window";

import { SettingsSidebar, Sidebar } from "@/shell/sidebar/Sidebar";
import { SidebarOverlay } from "@/shell/sidebar/SidebarOverlay";
import { ShellModals } from "@/shell/ShellModals";
import { NotificationCenterDrawer } from "@/shell/NotificationCenterDrawer";
import { HostManager } from "@/hosts/HostManager";
import { CloseChoiceDialog, QuitFailureDialog } from "@/surface/close/CloseChoiceDialog";
import { isSurfaceBlocked } from "@/surface/guards/gates";
import { setDialogModalOpen } from "@/surface/guards/occlusion";
import { getMainPageId } from "@/surface/store";
import { getTabDragState } from "@/surface/drag/coordinator";
import { Titlebar } from "@/shell/Titlebar";
import {
  applyPreferencesSnapshot,
  bindHostViewSync,
  bindLocaleState,
  bindPreferencesState,
  closeNotificationCenter,
  finishSidebarOverlayCloseImmediately,
  getNotificationCenter,
  getNotificationEvent,
  getPreferences,
  getSystemEnvironment,
  hostProfile,
  initAppStore,
  isCompactLayout,
  isDrawerClosing,
  isSidebarDocked,
  isSettingsOpen,
  isSidebarFullscreen,
  isSidebarOpen,
  isSidebarOverlay,
  isSidebarOverlayClosing,
  isDrawerOpen,
  isDrawerOverlay,
  notificationCenterOpen,
  openNotificationCenter,
  refreshLocaleCatalog,
  sidebarDisplayWidth,
  t,
} from "@/state";
import { bindCloseCustodySync } from "@/surface/close/custody";
import { bindPanelLifecycle } from "@/surface/lifecycle";
import { bindWorkspaceLayout } from "@/surface/layoutPersistence";
import { bindCommands, runCommand } from "@/host/commands";
import { bindBootstrapFailureDesktop, bindDesktop } from "@/host/desktop";
import { getHostContext } from "@/host/context";
import { FrameworkFeedback } from "@/surface/close/feedback";
import { OverlayDrawerLayer } from "@/surface/views/RightDrawer";
import { SurfaceCanvas } from "@/surface/views/SurfaceCanvas";

registerModalOcclusionHandler(setDialogModalOpen);

function materialHost() {
  if (platform.os !== "macos") return "other" as const;
  return hostProfile().host === "gpui" ? ("gpui" as const) : ("appkit" as const);
}

function materialActive() {
  const prefs = getPreferences();
  return materialEnabled(
    prefs.materialEnabled,
    getSystemEnvironment().reduceTransparency,
    getWindowMode(),
    materialHost(),
  );
}

function ShellBackground() {
  const fillOpacity = () => {
    if (!materialActive()) return 1;
    return shellOpacity(getPreferences().materialIntensity, materialHost(), colorScheme() === "dark");
  };
  const gradientOpacity = () => {
    const intensity = getPreferences().materialIntensity;
    return (materialActive() ? skyOpacity(intensity) : 1) * 0.46;
  };
  return (
    <View
      class="absolute inset-0"
      style={{ pointerEvents: "none" }}
      macos={{
        backdrop: materialActive() && materialHost() === "appkit"
          ? {
              material: "hudWindow",
              blending: "behindWindow",
              state: "active",
            }
          : undefined,
      }}
    >
      <View
        class="flex-1 bg-shell"
        style={{ opacity: fillOpacity() }}
      />
      <View
        class="absolute inset-0"
        style={{
          pointerEvents: "none",
          opacity: gradientOpacity(),
          backgroundImage: `linear-gradient(${MATERIAL.skyAngleDeg}deg, ${token("muted")} 0%, transparent ${MATERIAL.skyMidStop * 100}%, ${token("accent")} 100%)`,
        }}
      />
    </View>
  );
}

function ShellRoot() {
  bindCommands();
  bindHostViewSync();
  bindCloseCustodySync();
  bindPanelLifecycle();
  bindWorkspaceLayout();
  effect(() => {
    const docked = !isSidebarOverlay();
    if (docked) queueMicrotask(() => finishSidebarOverlayCloseImmediately());
  });
  effect(() => {
    if (isSurfaceBlocked() && getTabDragState()) {
      queueMicrotask(() => {
        if (isSurfaceBlocked() && getTabDragState()) void dispatch({ type: "CancelTabDrag" });
      });
    }
  });
  effect(() => {
    if (!platform.desktop) {
      setKeyboardVisible(keyboardFrame().height > 100);
    }
  });
  effect(() => {
    if (platform.os !== "android") return;
    return BackHandler.on("press", () => {
      if (notificationCenterOpen()) {
        closeNotificationCenter();
        return true;
      }
      if (isDrawerOpen() && isDrawerOverlay()) {
        void dispatch({ type: "CloseDrawer" });
        return true;
      }
      if (isSidebarOpen() && isSidebarOverlay()) {
        void dispatch({ type: "SetSidebarOpen", open: false });
        return true;
      }
      if (getMainPageId() !== null) {
        void runCommand("shell.close");
        return true;
      }
      return false;
    });
  });
  effect(() => {
    const active = materialActive();
    applyWindowMaterial(active, active && materialHost() === "gpui" ? "window" : "none");
    const prefs = getPreferences();
    const overlayGlass = platform.os === "macos"
      ? prefs.materialEnabled && !getSystemEnvironment().reduceTransparency
      : prefs.materialEnabled;
    queueMicrotask(() => setUnifiedOverlayGlass(overlayGlass));
  });
  let lastNotificationSeq = 0;
  let lastActivateSeq = 0;
  let lastOpenCenterSeq = 0;
  effect(() => {
    const center = getNotificationCenter();
    if (center.openCenterSeq !== lastOpenCenterSeq) {
      lastOpenCenterSeq = center.openCenterSeq;
      queueMicrotask(() => openNotificationCenter());
    }
  });
  effect(() => {
    const event = getNotificationEvent();
    if (event.activateSeq !== lastActivateSeq) {
      lastActivateSeq = event.activateSeq;
      if (platform.desktop) {
        queueMicrotask(() => showWindow());
      }
    }
    if (event.seq === lastNotificationSeq || !event.message) return;
    lastNotificationSeq = event.seq;
    const message = event.message;
    const level = event.level === "error" || event.level === "warning" || event.level === "success"
      ? event.level
      : "info";
    queueMicrotask(() => void dispatch({ type: "ShowToast", message, level }));
  });
  effect(() => {
    const host = getHostContext();
    const off = host.events.on("preferences.changed", (next) => {
      applyPreferencesSnapshot(next as Parameters<typeof applyPreferencesSnapshot>[0]);
    });
    return off;
  });
  let lastPreferredLanguage: string | null = null;
  effect(() => {
    const env = getSystemEnvironment();
    const language = env.preferredLanguage;
    if (lastPreferredLanguage === language) return;
    lastPreferredLanguage = language;
    queueMicrotask(() => {
      if (getPreferences().locale === "system") refreshLocaleCatalog();
    });
  });

  return (
    <ErrorBoundary
      fallback={(error, reset) => (
        <View class="flex-1 items-center justify-center gap-3 bg-shell p-8">
          <Text class={`${TYPE.heading} font-semibold text-destructive`}>
            {t("navigator-status-error")}
          </Text>
          <Text class={`${TYPE.small} text-muted-foreground`}>
            {String((error as Error)?.stack ?? error)}
          </Text>
          <Button variant="primary" label={t("navigator-retry")} onPress={reset} />
        </View>
      )}
    >
      <View
        class="relative flex-1 flex-col min-w-0 min-h-0 font-sans selection:bg-text-selection"
        style={{ paddingTop: platform.desktop ? 0 : safeArea().top }}
      >
        <CoreSurfacePump />
        <ShellBackground />
        <Titlebar />
        <View
          testID="shell-content-stage"
          class="relative flex-1 flex-row min-w-0 min-h-0"
          style={{ marginBottom: platform.desktop ? 0 : Math.max(0, keyboardFrame().height) }}
        >
          <If when={isSidebarDocked()}>
            <If when={isSettingsOpen()} else={<Sidebar />}>
              <SettingsSidebar />
            </If>
          </If>
          <View class="flex-1 flex-row min-w-0 min-h-0">
            <SurfaceCanvas />
          </View>
          <If when={(isSidebarOpen() || isSidebarOverlayClosing()) && isSidebarOverlay() && !isSidebarFullscreen()}>
            <SidebarOverlay />
          </If>
          <If when={!isCompactLayout()}>
            <NotificationCenterDrawer />
          </If>
        </View>
        <If when={(isSidebarOpen() || isSidebarOverlayClosing()) && isSidebarFullscreen()}>
          <SidebarOverlay fullscreen />
        </If>
        <If when={getMainPageId() === null && (isDrawerOpen() || isDrawerClosing()) && isDrawerOverlay() && isCompactLayout()}>
          <OverlayDrawerLayer fullscreen />
        </If>
        <FrameworkFeedback />
        <ShellModals />
        <CoreShellOverlays />
        <>{renderPluginShellOverlays(getHostContext())}</>
        <HostManager />
        <If when={isCompactLayout()}>
          <NotificationCenterDrawer fullscreen />
        </If>
        <CloseChoiceDialog />
        <QuitFailureDialog />
      </View>
    </ErrorBoundary>
  );
}

const bootstrapOk = MorinoHost.bootstrap();
if (bootstrapOk) {
  initAppStore(true);
} else {
  console.error("Morino host bootstrap failed");
}

function BootstrapFailureWindow() {
  bindBootstrapFailureDesktop();
  const quit = () => {
    try { Application.quit(); } catch { /* isolated previews */ }
  };
  return (
    <Window
      id="main"
      title="Morino"
      open
      closeOnPress
      onOpenChange={(event) => { if (!event.open) quit(); }}
      defaultSize={{ width: 520, height: 280 }}
    >
      <View
        testID="bootstrap-failure-window"
        class="flex-1 items-center justify-center gap-3 bg-shell p-8"
      >
        <Text class={`${TYPE.heading} font-semibold text-destructive`}>
          {t("navigator-status-error")}
        </Text>
        <Text class={`${TYPE.small} text-muted-foreground`}>
          {t("window-tray-startup-failed")}
        </Text>
        <Button
          testID="bootstrap-failure-quit"
          variant="primary"
          label={t("window-quit-service")}
          onPress={quit}
        />
      </View>
    </Window>
  );
}

function RootWindow() {
  bindPreferencesState();
  bindLocaleState();
  if (!platform.desktop) {
    return (
      <CoreSurfaceMaterial>
        <ShellRoot />
      </CoreSurfaceMaterial>
    );
  }
  bindDesktop();
  const height = () => titlebarHeight();
  const systemWindowControls = platform.os === "macos";
  return (
    <Window
      id="main"
      title="Morino"
      open={isWindowOpen()}
      closeOnPress={false}
      onClosePress={() => openCloseChoice()}
      onOpenChange={(event) => { if (!event.open) markWindowHidden(); }}
      onFocusChange={(event) => setWindowFocused(event.focused)}
      onModeChange={(event) => setWindowMode(event.mode)}
      ref={bindMainWindow}
      titleBar={{
        style: "hidden",
        height: height(),
        controls: systemWindowControls ? "system" : "app",
        controlsOffset: systemWindowControls
          ? { x: 9, y: windowControlInset(height()) }
          : undefined,
      }}
      transparent={materialActive()}
      backdrop={materialActive() && materialHost() === "gpui" ? "window" : "none"}
      defaultSize={{ width: 1180, height: 780 }}
      restoreBounds
    >
      <CoreSurfaceMaterial>
        <ShellRoot />
      </CoreSurfaceMaterial>
    </Window>
  );
}

mount(() => (bootstrapOk ? <RootWindow /> : <BootstrapFailureWindow />));
