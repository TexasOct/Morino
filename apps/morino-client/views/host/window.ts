import { platform, signal, windowSize } from "nsh";
import { defineFrontendSlice } from "@/state/registry";
import { type Backdrop, type WindowRef } from "nsh/desktop";
import { LAYOUT } from "@morino/kit";
import { MorinoHost } from "morino-client/native";

export type ClientWindowMode = "normal" | "maximized" | "fullScreen";

export const MACOS_TRAFFIC_LIGHTS_FALLBACK_WIDTH = 76;

export function usesCustomWindowControls(os: string = platform.os): boolean {
  return os === "windows" || os === "linux";
}

export function computeTitlebarLeftClearance(
  os: string,
  mode: ClientWindowMode,
  areaLeft: number,
  canvasInset = LAYOUT.canvasInset,
): number {
  if (areaLeft > 0) return areaLeft;
  if (os === "macos" && mode !== "fullScreen") return MACOS_TRAFFIC_LIGHTS_FALLBACK_WIDTH;
  return canvasInset;
}

const windowVisible = signal(true);
const windowFocused = signal(true);
const windowMode = signal<ClientWindowMode>("normal");
const keyboardVisible = signal(false);
const closeChoiceOpen = signal(false);
defineFrontendSlice("window", {
  windowVisible,
  windowFocused,
  windowMode,
  keyboardVisible,
  closeChoiceOpen,
});

let mainWindow: WindowRef | null = null;

export const isWindowOpen = () => windowVisible();
export const isWindowForeground = () => windowFocused();
export const getWindowMode = () => windowMode();
export const isWindowMaximizedOrFullscreen = () => {
  const mode = windowMode();
  return mode === "maximized" || mode === "fullScreen";
};
export const isKeyboardVisible = () => keyboardVisible();
export const isCloseChoiceOpen = () => closeChoiceOpen();
export const openCloseChoice = () => closeChoiceOpen.set(true);
export const closeCloseChoice = () => closeChoiceOpen.set(false);
export function minimizeMainWindow() {
  mainWindow?.minimize();
}
export function setMainWindowMode(mode: ClientWindowMode) {
  mainWindow?.setMode(mode);
}
export function toggleMaximizeMainWindow() {
  const current = mainWindow?.state()?.mode ?? windowMode();
  mainWindow?.setMode(
    current === "maximized" || current === "fullScreen" ? "normal" : "maximized",
  );
}
export function requestCloseMainWindow() {
  openCloseChoice();
}
export const hideWindow = () => {
  closeCloseChoice();
  markWindowHidden();
  mainWindow?.hide();
};
export function closeMainWindow() {
  closeCloseChoice();
  markWindowHidden();
  mainWindow?.close();
}
export function showWindow() {
  windowVisible.set(true);
  mainWindow?.show();
  mainWindow?.focus();
  try { MorinoHost.activate(); } catch { /* isolated */ }
}

export function setWindowFocused(focused: boolean) {
  if (windowFocused() !== focused) windowFocused.set(focused);
}

export function setWindowMode(mode: ClientWindowMode) {
  if (windowMode() !== mode) windowMode.set(mode);
}

export function setKeyboardVisible(visible: boolean) {
  if (keyboardVisible() !== visible) keyboardVisible.set(visible);
}

/** Rust `titlebar_height`: desktop is 50; mobile compact varies by short height/keyboard. */
export function titlebarHeight(): number {
  if (windowSize().width > LAYOUT.phoneBreakpoint) return LAYOUT.windowHeaderHeight;
  if (windowSize().height <= LAYOUT.mobileShortHeightBreakpoint) return LAYOUT.mobileHeaderShortHeight;
  if (keyboardVisible()) return LAYOUT.mobileHeaderTypingHeight;
  return LAYOUT.mobileHeaderHeight;
}

export function windowControlInset(height = titlebarHeight()): number {
  return Math.max(0, (height - LAYOUT.windowControlSize) / 2);
}


let desiredTransparent = false;
let desiredBackdrop: Backdrop = "none";

export function bindMainWindow(node: WindowRef | null) {
  mainWindow = node;
  if (node) {
    applyWindowMaterial(desiredTransparent, desiredBackdrop);
    const state = node.state();
    if (state?.mode) setWindowMode(state.mode);
  }
}

/** Applies real native window transparency/backdrop attributes after material policy changes. */
export function applyWindowMaterial(transparent: boolean, backdrop: Backdrop) {
  desiredTransparent = transparent;
  desiredBackdrop = backdrop;
  try {
    mainWindow?.set({ transparent, backdrop });
  } catch {
    /* isolated previews without a native window */
  }
}

export function markWindowHidden() {
  if (windowVisible()) windowVisible.set(false);
}

export function resetWindowForTest() {
  windowVisible.set(true);
  windowFocused.set(true);
  windowMode.set("normal");
  keyboardVisible.set(false);
  closeChoiceOpen.set(false);
}
