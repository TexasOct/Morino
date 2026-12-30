import { LAYOUT, MOTION } from "@morino/kit";
import type { SettingsCategory } from "@morino/sdk";
import { reduceMotion, signal, windowSize } from "nsh";
import { MorinoStorage } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { getDrawerSpecs, getPanelSpec } from "@/plugins/registry";
import { quantizeWindowGeometry } from "@/state/system";
import type { TilingNode } from "@/surface/model";
import { animateDisclosure, animateDockedDrawerEnter, animateDockedDrawerExit } from "@/surface/motion";
import {
  beginCloseDrawerInCore,
  closeDrawerInCore,
  closeMainPage,
  getActiveDrawerId,
  getMainPageId,
  getOpenPanels,
  getTilingRoot,
  openMainPage,
  setActiveDrawer,
} from "@/surface/store";

export type { SettingsCategory };
export type NavigatorMode = "projects" | "activity";
export type SidebarPresentation = "docked" | "overlay" | "fullscreen";

const SHELL_PREFS_KEY = "morino.shell.preferences";
const SIDEBAR_ORDER_KEY = "morino.sidebar.order";
const SIDEBAR_WORKSPACE_MIN = 320;
const SESSIONS_MIN_HEIGHT = 104;
const SESSIONS_DEFAULT_HEIGHT = 220;
const SESSIONS_MAX_HEIGHT = 520;
const SESSIONS_PROJECTS_MIN = 132;
const SHELL_RESIZE_STEP = 10;

const DRAWER_DOCK_THRESHOLD = LAYOUT.drawerDockThreshold;
const DRAWER_TREE_MIN_WIDTH = 320;
const DRAWER_DEFAULT_WIDTH = LAYOUT.drawerWidth;
const DRAWER_MIN_WIDTH = 240;
const DRAWER_MAX_WIDTH = 560;
const DRAWER_EXIT_SETTLE_MS = 16;

interface StoredShellPreferences {
  schema_version: number;
  nav_width?: number;
  sessions_height?: number;
  sidebar_visible?: boolean;
}

interface StoredSidebarOrder {
  schema_version: number;
  project_order?: string[];
  workspace_order?: Record<string, string[]>;
}

function validShellDimension(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value > 0 && value <= 10000
    ? value
    : null;
}

function loadShellPreferences(): {
  navWidth: number | null;
  sessionsHeight: number | null;
  sidebarVisible: boolean;
} {
  try {
    const raw = MorinoStorage.get(SHELL_PREFS_KEY);
    if (!raw) return { navWidth: null, sessionsHeight: null, sidebarVisible: true };
    const parsed = JSON.parse(raw) as Partial<StoredShellPreferences>;
    if (parsed.schema_version !== 1) return { navWidth: null, sessionsHeight: null, sidebarVisible: true };
    return {
      navWidth: validShellDimension(parsed.nav_width),
      sessionsHeight: validShellDimension(parsed.sessions_height),
      sidebarVisible: parsed.sidebar_visible ?? true,
    };
  } catch {
    return { navWidth: null, sessionsHeight: null, sidebarVisible: true };
  }
}

function loadSidebarOrder(): { projects: string[]; workspaces: Record<string, string[]> } {
  try {
    const raw = MorinoStorage.get(SIDEBAR_ORDER_KEY);
    if (!raw) return { projects: [], workspaces: {} };
    const parsed = JSON.parse(raw) as Partial<StoredSidebarOrder>;
    if (parsed.schema_version !== 1) return { projects: [], workspaces: {} };
    const projects = Array.isArray(parsed.project_order)
      ? parsed.project_order.filter((entry): entry is string => typeof entry === "string")
      : [];
    const workspaces: Record<string, string[]> = {};
    if (parsed.workspace_order && typeof parsed.workspace_order === "object") {
      for (const [projectId, order] of Object.entries(parsed.workspace_order)) {
        if (Array.isArray(order)) {
          workspaces[projectId] = order.filter((entry): entry is string => typeof entry === "string");
        }
      }
    }
    return { projects, workspaces };
  } catch {
    return { projects: [], workspaces: {} };
  }
}

const loadedShellPreferences = loadShellPreferences();
const loadedSidebarOrder = loadSidebarOrder();

// Module-level signals survive ~120ms TSX hot updates.
export const sidebarOpen = signal(loadedShellPreferences.sidebarVisible);
export const sidebarOverlayOpen = signal(false);
export const sidebarOverlayClosing = signal(false);
export const sidebarWidthRequest = signal<number | null>(loadedShellPreferences.navWidth);
export const sessionsHeightRequest = signal<number | null>(loadedShellPreferences.sessionsHeight);
export const projectOrder = signal<string[]>(loadedSidebarOrder.projects);
export const workspaceOrder = signal<Record<string, string[]>>(loadedSidebarOrder.workspaces);
export const navigatorMode = signal<NavigatorMode>("projects");
export const drawerOpen = signal(false);
export const drawerClosing = signal(false);
export const drawerWidthRequest = signal<number | null>(null);
export const settingsCategory = signal<SettingsCategory>("appearance");
export const sidebarSearch = signal("");
const sidebarSearchOpen = signal(false);

let sidebarOverlayTimer: ReturnType<typeof setTimeout> | null = null;
let sidebarOverlaySeq = 0;
let drawerCloseSeq = 0;
let drawerCloseTimer: number | null = null;

function saveShellPreferences() {
  const payload: StoredShellPreferences = {
    schema_version: 1,
    sidebar_visible: sidebarOpen(),
  };
  const navWidth = validShellDimension(sidebarWidthRequest());
  const sessionsHeight = validShellDimension(sessionsHeightRequest());
  if (navWidth !== null) payload.nav_width = navWidth;
  if (sessionsHeight !== null) payload.sessions_height = sessionsHeight;
  try {
    MorinoStorage.set(SHELL_PREFS_KEY, JSON.stringify(payload));
  } catch {
    // Isolated previews without native storage still keep in-memory state.
  }
}

export function saveSidebarOrder() {
  const payload: StoredSidebarOrder = {
    schema_version: 1,
    project_order: projectOrder(),
    workspace_order: workspaceOrder(),
  };
  try {
    MorinoStorage.set(SIDEBAR_ORDER_KEY, JSON.stringify(payload));
  } catch {
    // Isolated previews without native storage keep in-memory order.
  }
}

export const getProjectOrder = () => projectOrder();
export const getWorkspaceOrder = () => workspaceOrder();

function clearSidebarOverlayTimer() {
  if (sidebarOverlayTimer !== null) {
    clearTimeout(sidebarOverlayTimer);
    sidebarOverlayTimer = null;
  }
}

function finishSidebarOverlayClose(seq: number) {
  if (seq !== sidebarOverlaySeq) return;
  sidebarOverlayTimer = null;
  sidebarOverlayClosing.set(false);
}

function openSidebarOverlay() {
  clearSidebarOverlayTimer();
  sidebarOverlaySeq += 1;
  sidebarOverlayClosing.set(false);
  sidebarOverlayOpen.set(true);
}

export const isSidebarOverlayClosing = () => sidebarOverlayClosing();

export interface DrawerWidthRange {
  defaultWidth: number;
  minWidth: number;
  maxWidth: number;
}

export interface DrawerGeometry {
  mode: "docked" | "overlay";
  width: number;
  minWidth: number;
  maxWidth: number;
  visible: boolean;
  closing: boolean;
  mounted: boolean;
}

function clampDrawerWidth(width: number, minWidth: number, maxWidth: number): number {
  if (!Number.isFinite(width)) return minWidth;
  return Math.max(minWidth, Math.min(maxWidth, width));
}

/** Validates a drawer id against registered plugin drawers. */
export function isValidDrawerId(drawerId: string): boolean {
  return getDrawerSpecs().some((spec) => spec.id === drawerId);
}

export function resolveDrawerToShow(): string | null {
  const active = getActiveDrawerId();
  if (isValidDrawerId(active)) return active;
  return getDrawerSpecs()[0]?.id ?? null;
}

function nodeMinWidth(node: TilingNode): number {
  if (node.type === "leaf") {
    const panel = getOpenPanels().find((entry) => entry.id === node.activeTabId);
    return panel ? (getPanelSpec(panel.kind)?.minSize.minWidth ?? DRAWER_TREE_MIN_WIDTH) : DRAWER_TREE_MIN_WIDTH;
  }
  if (node.axis === "horizontal") {
    return nodeMinWidth(node.first) + LAYOUT.cardGap + nodeMinWidth(node.second);
  }
  return Math.max(nodeMinWidth(node.first), nodeMinWidth(node.second));
}

function treeMinWidth(): number {
  const root = getTilingRoot();
  if (!root) return DRAWER_TREE_MIN_WIDTH;
  return nodeMinWidth(root);
}

/** Resolves the active drawer width policy (default/min/max in points). */
export function getDrawerWidthRange(): DrawerWidthRange {
  const spec = getDrawerSpecs().find((entry) => entry.id === getActiveDrawerId());
  const defaultWidth = spec?.defaultWidth ?? DRAWER_DEFAULT_WIDTH;
  return {
    defaultWidth,
    minWidth: spec?.minWidth ?? Math.min(DRAWER_MIN_WIDTH, defaultWidth),
    maxWidth: spec?.maxWidth ?? Math.max(DRAWER_MAX_WIDTH, defaultWidth),
  };
}

/** Resolves docked/overlay presentation and clamped width for the active drawer. */
export function drawerGeometry(): DrawerGeometry {
  const fullWidth = Math.max(0, quantizeWindowGeometry(windowSize().width));
  const viewportWidth = Math.max(0, fullWidth - LAYOUT.canvasInset * 2);
  const compact = isMobileCompact();
  const treeMin = compact ? DRAWER_TREE_MIN_WIDTH : treeMinWidth();
  const range = getDrawerWidthRange();
  const canFitDocked =
    viewportWidth + 0.01 >= treeMin + LAYOUT.cardGap + range.minWidth;
  const mode: "docked" | "overlay" =
    !compact && viewportWidth >= DRAWER_DOCK_THRESHOLD && canFitDocked
      ? "docked"
      : "overlay";
  const visible = drawerOpen() && !drawerClosing();
  const closing = drawerClosing();
  if (compact && mode === "overlay" && fullWidth > 0) {
    return {
      mode,
      width: fullWidth,
      minWidth: Math.min(range.minWidth, fullWidth),
      maxWidth: fullWidth,
      visible,
      closing,
      mounted: visible || closing,
    };
  }

  const minWidth = range.minWidth;
  const maxWidth =
    mode === "docked"
      ? Math.min(
          range.maxWidth,
          Math.max(viewportWidth - treeMin - LAYOUT.cardGap, minWidth),
        )
      : viewportWidth > 0
        ? Math.min(range.maxWidth, Math.max(viewportWidth, minWidth))
        : range.maxWidth;
  const requested = drawerWidthRequest() ?? range.defaultWidth;
  let width = clampDrawerWidth(
    clampDrawerWidth(requested, range.minWidth, range.maxWidth),
    minWidth,
    maxWidth,
  );
  if (mode === "overlay" && viewportWidth > 0) {
    width = Math.min(width, viewportWidth);
  }
  return {
    mode,
    width,
    minWidth,
    maxWidth,
    visible,
    closing,
    mounted: visible || closing,
  };
}

export const getDrawerGeometry = () => drawerGeometry();
export const getDrawerWidth = () => drawerGeometry().width;
export const getDrawerWidthRequest = () => drawerWidthRequest();

function clearDrawerCloseTimer() {
  if (drawerCloseTimer !== null) {
    clearTimeout(drawerCloseTimer);
    drawerCloseTimer = null;
  }
}

function closeDrawerImmediately() {
  clearDrawerCloseTimer();
  drawerCloseSeq += 1;
  drawerOpen.set(false);
  drawerClosing.set(false);
  closeDrawerInCore();
}

/** Shows the drawer on `drawerId`, interrupting any in-flight slide-out close. */
export function showDrawerState(drawerId: string): boolean {
  if (!isValidDrawerId(drawerId)) return false;
  if (!isDrawerOverlay()) animateDockedDrawerEnter();
  clearDrawerCloseTimer();
  drawerCloseSeq += 1;
  setActiveDrawer(drawerId);
  drawerClosing.set(false);
  drawerOpen.set(true);
  if (isDrawerOverlay() && isSidebarOverlay()) {
    dismissSidebarOverlay();
  }
  return true;
}

/**
 * Begins closing the drawer. When hidden or covered by a main page it closes
 * immediately; otherwise it starts the slide-out and schedules FinishCloseDrawer.
 */
export function beginCloseDrawer(): boolean {
  if (!drawerOpen() || getMainPageId() !== null) {
    closeDrawerImmediately();
    return false;
  }
  if (reduceMotion()) {
    closeDrawerImmediately();
    return true;
  }
  if (!isDrawerOverlay()) animateDockedDrawerExit();
  drawerCloseSeq += 1;
  const seq = drawerCloseSeq;
  drawerOpen.set(false);
  drawerClosing.set(true);
  beginCloseDrawerInCore();
  clearDrawerCloseTimer();
  drawerCloseTimer = setTimeout(() => {
    drawerCloseTimer = null;
    if (seq === drawerCloseSeq && drawerClosing()) {
      void dispatch({ type: "FinishCloseDrawer" });
    }
  }, isDrawerOverlay() ? MOTION.drawerExitMs + 240 : MOTION.drawerExitMs + DRAWER_EXIT_SETTLE_MS);
  return true;
}

/** Completes a deferred close after slide-out; no-op if reopened meanwhile. */
export function finishCloseDrawer(): boolean {
  if (!drawerClosing()) return false;
  closeDrawerImmediately();
  return true;
}

/** Stores a requested drawer width (clamped when geometry is resolved). */
export function setDrawerWidthRequest(width: number | null) {
  if (width === null) {
    drawerWidthRequest.set(null);
    return;
  }
  if (!Number.isFinite(width)) return;
  drawerWidthRequest.set(width);
}

/** Resets drawer open/closing/width state (for unit tests). */
export function hideDrawerImmediately() {
  closeDrawerImmediately();
}

export function resetDrawerForTest() {
  clearDrawerCloseTimer();
  drawerCloseSeq += 1;
  drawerOpen.set(false);
  drawerClosing.set(false);
  drawerWidthRequest.set(null);
}

export function sidebarPresentation(): SidebarPresentation {
  const width = windowSize().width;
  if (isMobileCompact()) return "fullscreen";
  if (width <= LAYOUT.sidebarOverlayBreakpoint) return "overlay";
  return "docked";
}

export const isSidebarFullscreen = () => sidebarPresentation() === "fullscreen";
export const isSidebarOverlay = () => sidebarPresentation() !== "docked";
export const isSidebarOpen = () =>
  sidebarPresentation() === "docked" ? sidebarOpen() : sidebarOverlayOpen();
export const isSidebarDocked = () => sidebarPresentation() === "docked" && sidebarOpen();

export function dismissSidebarOverlay() {
  if (!sidebarOverlayOpen() && !sidebarOverlayClosing()) return;
  if (sidebarSearch()) sidebarSearch.set("");
  clearSidebarOverlayTimer();
  sidebarOverlaySeq += 1;
  if (sidebarOverlayOpen()) sidebarOverlayOpen.set(false);
  if (reduceMotion()) {
    sidebarOverlayClosing.set(false);
    return;
  }
  const seq = sidebarOverlaySeq;
  sidebarOverlayClosing.set(true);
  sidebarOverlayTimer = setTimeout(
    () => finishSidebarOverlayClose(seq),
    MOTION.drawerExitMs + 240,
  );
}

export function finishSidebarOverlayCloseImmediately() {
  clearSidebarOverlayTimer();
  sidebarOverlaySeq += 1;
  sidebarOverlayOpen.set(false);
  sidebarOverlayClosing.set(false);
}

export interface SidebarWidthRange {
  defaultWidth: number;
  minWidth: number;
  maxWidth: number;
}

export function getSidebarWidthRange(): SidebarWidthRange {
  const maxWidth = Math.max(
    LAYOUT.sidebarMinWidth,
    Math.min(LAYOUT.sidebarMaxWidth, windowSize().width - SIDEBAR_WORKSPACE_MIN),
  );
  return { defaultWidth: LAYOUT.sidebarWidth, minWidth: LAYOUT.sidebarMinWidth, maxWidth };
}

export function sidebarWidth(): number {
  const range = getSidebarWidthRange();
  const requested = sidebarWidthRequest() ?? range.defaultWidth;
  return Math.max(range.minWidth, Math.min(range.maxWidth, requested));
}

export function sidebarDisplayWidth(): number {
  if (sidebarPresentation() === "fullscreen") return Math.max(0, windowSize().width);
  return sidebarWidth();
}

export function setSidebarWidth(width: number) {
  if (!Number.isFinite(width)) return;
  const range = getSidebarWidthRange();
  const clamped = Math.max(range.minWidth, Math.min(range.maxWidth, width));
  if (sidebarWidthRequest() === clamped) return;
  sidebarWidthRequest.set(clamped);
  saveShellPreferences();
}

export function resetSidebarWidth() {
  sidebarWidthRequest.set(null);
  saveShellPreferences();
}

export function sessionsHeightRange(): { defaultHeight: number; minHeight: number; maxHeight: number } {
  const available = Math.max(0, quantizeWindowGeometry(windowSize().height) - LAYOUT.windowHeaderHeight);
  const maxHeight = Math.max(
    SESSIONS_MIN_HEIGHT,
    Math.min(SESSIONS_MAX_HEIGHT, available - SESSIONS_PROJECTS_MIN),
  );
  return { defaultHeight: SESSIONS_DEFAULT_HEIGHT, minHeight: SESSIONS_MIN_HEIGHT, maxHeight };
}

export function sessionsHeight(): number {
  const range = sessionsHeightRange();
  const requested = sessionsHeightRequest() ?? range.defaultHeight;
  return Math.max(range.minHeight, Math.min(range.maxHeight, requested));
}

export function setSessionsHeight(height: number) {
  if (!Number.isFinite(height)) return;
  const range = sessionsHeightRange();
  const clamped = Math.max(range.minHeight, Math.min(range.maxHeight, height));
  if (sessionsHeightRequest() === clamped) return;
  sessionsHeightRequest.set(clamped);
  saveShellPreferences();
}

export function resetSessionsHeight() {
  sessionsHeightRequest.set(null);
  saveShellPreferences();
}

export const getSessionsResizeStep = () => SHELL_RESIZE_STEP;
export const isDrawerOverlay = () => drawerGeometry().mode === "overlay";
export const isMobileCompact = () => windowSize().width <= LAYOUT.phoneBreakpoint;
export const isSinglePaneLayout = () =>
  isMobileCompact() || windowSize().width <= LAYOUT.singlePaneBreakpoint;
export const isCompactLayout = () => isMobileCompact();
export const getNavigatorMode = () => navigatorMode();
export const isDrawerOpen = () => drawerGeometry().visible;
export const isDrawerClosing = () => drawerGeometry().closing;
export const isDrawerMounted = () => drawerGeometry().mounted;
export const isSettingsOpen = () => getMainPageId() === "settings";
export const activeSettingsCategory = () => settingsCategory();
export const getSidebarSearch = () => sidebarSearch();
export const isSidebarSearchOpen = () => sidebarSearchOpen();

export function setSidebarOpen(open: boolean) {
  if (sidebarPresentation() !== "docked") {
    if (open && isDrawerOpen() && isDrawerOverlay()) {
      void dispatch({ type: "CloseDrawer" });
    }
    if (open) {
      openSidebarOverlay();
    } else if (sidebarOverlayOpen() || sidebarOverlayClosing()) {
      dismissSidebarOverlay();
    }
    return;
  }
  if (sidebarOpen() === open) return;
  const opening = open;
  if (opening && isSidebarOverlay() && isDrawerOpen() && isDrawerOverlay()) {
    void dispatch({ type: "CloseDrawer" });
  }
  animateDisclosure();
  sidebarOpen.set(opening);
  saveShellPreferences();
}

export function toggleSidebar() {
  setSidebarOpen(!isSidebarOpen());
}

export function setNavigatorMode(mode: NavigatorMode) {
  animateDisclosure();
  navigatorMode.set(mode);
}

export function toggleDrawer() {
  if (isDrawerOpen()) {
    void dispatch({ type: "CloseDrawer" });
    return;
  }
  const drawerId = resolveDrawerToShow();
  if (drawerId) void dispatch({ type: "ShowDrawer", drawerId });
}

export function openSettings(category?: SettingsCategory) {
  if (category) settingsCategory.set(category);
  openMainPage("settings");
  if (isSidebarFullscreen()) {
    dismissSidebarOverlay();
  }
}

export function closeSettings() {
  closeMainPage();
}

export function setSettingsCategory(category: SettingsCategory) {
  settingsCategory.set(category);
}

export function setSidebarSearch(value: string) {
  sidebarSearch.set(value);
}

export function setSidebarSearchOpen(open: boolean) {
  sidebarSearchOpen.set(open);
}

export function toggleSidebarSearchOpen() {
  sidebarSearchOpen.update((v) => !v);
}

export function reorderKeys(
  keys: readonly string[],
  moving: string,
  target: string,
  after: boolean,
): string[] {
  if (moving === target || !keys.includes(moving) || !keys.includes(target)) return [...keys];
  const rest = keys.filter((key) => key !== moving);
  const targetIndex = rest.indexOf(target);
  if (targetIndex < 0) return [...keys];
  const insert = targetIndex + (after ? 1 : 0);
  return [...rest.slice(0, insert), moving, ...rest.slice(insert)];
}
