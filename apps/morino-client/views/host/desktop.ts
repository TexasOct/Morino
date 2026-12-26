import { cleanup, effect, windowSize } from "nsh";
import { Application, Tray, type MenuItem } from "nsh/desktop";
import { MorinoHost } from "morino-client/native";
// Template copy of assets/icons/brand/morino-tray.pdf for NSH SVG import.
import trayIcon from "../assets/tray.svg";
import { dispatch } from "@/host/actions";
import { finishWindowClose } from "@/surface/close/custody";
import { isWindowOpen, showWindow } from "@/host/window";
import { t, workspace } from "@/state";

const TRAY_TOOLTIP = "Morino";

function cancelQuitRequest() {
  try { Application.cancelQuitRequest(); } catch { /* isolated previews */ }
}

async function runQuit(kind: "closeWindow" | "quitService"): Promise<boolean> {
  const accepted = kind !== "closeWindow" && !isWindowOpen()
    ? await finishWindowClose(kind)
    : await dispatch({ type: "RequestWindowClose", kind });
  if (!accepted) cancelQuitRequest();
  return accepted;
}

/** Declarative tray menu matching the AppKit host rows, order, and actions. */
export function trayMenuItems(open: boolean, connected: boolean): MenuItem[] {
  const items: MenuItem[] = [];
  if (!connected) {
    items.push({
      label: t("window-tray-startup-failed"),
      disabled: true,
    });
    items.push({
      label: t("window-tray-retry"),
      onSelect: () => { void dispatch({ type: "RequestReconnect" }); },
    });
  } else {
    items.push({
      label: t("window-tray-open"),
      onSelect: () => showWindow(),
    });
  }
  items.push({ type: "separator" });
  if (open) {
    items.push({
      label: t("window-quit-client"),
      onSelect: () => { void runQuit("closeWindow"); },
    });
  }
  items.push({
    label: t("window-quit-service"),
    onSelect: () => { void runQuit("quitService"); },
  });
  return items;
}

/** Minimal tray menu shown when native host bootstrap fails before mount. */
export function bootstrapFailureTrayMenuItems(): MenuItem[] {
  return [
    {
      label: t("window-tray-startup-failed"),
      disabled: true,
    },
    { type: "separator" },
    {
      label: t("window-quit-service"),
      onSelect: () => {
        try { Application.quit(); } catch { /* isolated previews */ }
      },
    },
  ];
}

/**
 * Keeps the tray visible and lets closing the error window exit cleanly when
 * `MorinoHost.bootstrap()` fails.
 */
export function bindBootstrapFailureDesktop() {
  try {
    Application.setQuitMode("lastWindowClosed");
  } catch {
    /* isolated previews without a desktop runtime */
  }
  effect(() => {
    try {
      Tray.set({
        icon: trayIcon,
        tooltip: TRAY_TOOLTIP,
        menu: bootstrapFailureTrayMenuItems(),
      });
    } catch {
      /* isolated previews without a desktop runtime */
    }
  });
  cleanup(() => {
    try { Tray.set(null); } catch { /* isolated previews */ }
  });
}

let bound = false;

/**
 * Binds the TSX root to native desktop lifecycle: explicit quit mode, tray,
 * Dock reopen, and last-window handling. Presentation state stays in TSX.
 */
export function bindDesktop() {
  if (bound) return;
  bound = true;

  try {
    Application.setQuitMode("explicit");
  } catch {
    /* isolated previews without a desktop runtime */
  }

  const unsubscribers = [
    Application.on("quitRequest", () => {
      void runQuit("quitService");
    }),
    Application.on("reopen", () => showWindow()),
    Application.on("secondInstance", () => showWindow()),
    Application.on("lastWindowClosed", () => {
      if (!isWindowOpen()) {
        try { MorinoHost.setActivationPolicy("accessory"); } catch { /* isolated previews */ }
      }
    }),
  ];

  effect(() => {
    const open = isWindowOpen();
    const connected = workspace().connected;
    Tray.set({
      icon: trayIcon,
      tooltip: TRAY_TOOLTIP,
      menu: trayMenuItems(open, connected),
    });
  });

  effect(() => {
    const size = windowSize();
    MorinoHost.reportWindowSize(size.width, size.height);
  });

  cleanup(() => {
    bound = false;
    for (const unsubscribe of unsubscribers) unsubscribe();
    try { Tray.set(null); } catch { /* isolated previews */ }
  });
}
