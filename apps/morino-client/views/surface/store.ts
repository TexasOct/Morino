import { MOTION } from "@morino/kit";
import type { HostAction, PanelInstance, PanelRenderContext } from "@morino/sdk";
import { computed, signal, type Accessor, type Signal } from "nsh";
import {
  MorinoCore,
  MorinoPlugins,
  MorinoSurface,
  type CoreAddMenuEntry,
  type CoreSurfaceNode,
  type CoreSurfacePanel,
  type CoreSurfaceSnapshot,
  type CoreTabMenuEntry,
} from "morino-client/native";
import { animateLayout } from "@/surface/motion";
import { runTransientFrameResets } from "@/surface/guards/transientReset";
import { defineFrontendSlice, frontendSlice, registerFrontendAction } from "@/state/registry";
import { getHostContext } from "@/host/context";
import {
  getPanelOwner,
  getPanelSpec,
  getPluginRustBackendId,
  panelHasRustBackend,
} from "@/plugins/registry";
import {
  type LeafNode,
  type NormalizedRect,
  type PaneMinSize,
  type SplitAxis,
  type TilingNode,
  collectLeaves,
  computeLeafRects,
  findLeaf,
  findLeafContainingPanel,
} from "@/surface/model";
import {
  type StageState,
  findStageForPanel,
} from "@/surface/stages";

const surfaceSnapshot = signal<CoreSurfaceSnapshot | null>(null);
const liveSurface = signal<Accessor<CoreSurfaceSnapshot> | null>(null);
const modalCloseActive = signal(false);
const frameLaneSize = signal<{ width: number; height: number }>({ width: 0, height: 0 });
let initialSnapshot: CoreSurfaceSnapshot | null = null;
let committedSnapshot: CoreSurfaceSnapshot | null = null;
let viewportMetricsProvider: (() => { width: number; height: number; compact?: boolean }) | null = null;

/** Attaches the live Rust `Signal<CoreSurfaceSnapshot>` accessor from `MorinoSurface.subscribe()`. */
export function attachLiveSurface(accessor: Accessor<CoreSurfaceSnapshot> | null) {
  liveSurface.set(accessor);
}

defineFrontendSlice("surface", {
  surfaceSnapshot,
  frameLaneSize,
  modalCloseActive,
});

type SurfaceSlice = {
  surfaceSnapshot: Signal<CoreSurfaceSnapshot | null>;
};

function surfaceSignal(): Signal<CoreSurfaceSnapshot | null> {
  return frontendSlice<SurfaceSlice>("surface")?.surfaceSnapshot ?? surfaceSnapshot;
}

const EMPTY_SURFACE_SNAPSHOT: CoreSurfaceSnapshot = {
  revision: 0,
  ok: true,
  stages: [],
  activeStageId: "",
  panels: [],
  focusedLeafId: "leaf-1",
  activeDrawerId: "files-drawer",
  activeWorkspaceKey: null,
  mainPageId: null,
  maximizedLeafId: null,
  lastPanelId: null,
  close: {
    pending: false,
    awaiting: false,
    needsDecision: false,
    title: "",
    detail: null,
    confirmLabel: "",
    cancelLabel: "",
    items: [],
    entries: [],
  },
  addMenuEntries: [],
};

function flushSurfaceCore() {
  try { MorinoSurface.flush(); } catch { /* isolated previews */ }
}

function readSnapshot(): CoreSurfaceSnapshot {
  const live = liveSurface()?.() ?? null;
  const current = surfaceSignal()();
  if (live && live.revision > 0 && (!committedSnapshot || live.revision >= committedSnapshot.revision)) {
    if (committedSnapshot && live.revision >= committedSnapshot.revision) {
      committedSnapshot = null;
    }
    return live;
  }
  if (committedSnapshot && committedSnapshot !== current) return committedSnapshot;
  if (current) return current;
  if (live) return live;
  if (!initialSnapshot) {
    initialSnapshot = MorinoCore.isStarted() ? MorinoSurface.reset(null) : EMPTY_SURFACE_SNAPSHOT;
  }
  return initialSnapshot;
}

let prevNodesById = new Map<string, TilingNode>();
let prevPanelsById = new Map<string, PanelInstance>();

function panelsEqual(a: PanelInstance, b: PanelInstance): boolean {
  return (
    a.id === b.id &&
    a.pluginId === b.pluginId &&
    a.kind === b.kind &&
    a.resourceKey === b.resourceKey &&
    a.title === b.title &&
    a.icon === b.icon &&
    a.workspaceKey === b.workspaceKey &&
    a.mountMode === b.mountMode &&
    a.dirty === b.dirty &&
    a.status === b.status &&
    a.nativeChrome === b.nativeChrome &&
    a.inlineEditorActive === b.inlineEditorActive
  );
}

function stringArraysEqual(a: string[], b: string[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

function tilingNodesEqual(a: TilingNode, b: TilingNode): boolean {
  if (a.type !== b.type || a.id !== b.id) return false;
  if (a.type === "leaf" && b.type === "leaf") {
    return a.activeTabId === b.activeTabId && stringArraysEqual(a.tabIds, b.tabIds);
  }
  if (a.type === "split" && b.type === "split") {
    return (
      a.axis === b.axis &&
      a.ratio === b.ratio &&
      a.first === b.first &&
      a.second === b.second
    );
  }
  return false;
}

function stagesEqual(a: StageState, b: StageState): boolean {
  return (
    a.id === b.id &&
    a.activeLeafId === b.activeLeafId &&
    a.maximizedLeafId === b.maximizedLeafId &&
    a.root === b.root
  );
}

function mapNode(node: CoreSurfaceNode, nextCache: Map<string, TilingNode>): TilingNode {
  let mapped: TilingNode;
  if (node.kind === "split" && node.first.length > 0 && node.second.length > 0) {
    mapped = {
      type: "split",
      id: node.id,
      axis: node.axis === "vertical" ? "vertical" : "horizontal",
      ratio: node.ratio ?? 0.5,
      first: mapNode(node.first[0]!, nextCache),
      second: mapNode(node.second[0]!, nextCache),
    };
  } else {
    mapped = {
      type: "leaf",
      id: node.id,
      tabIds: node.tabIds,
      activeTabId: node.activeTabId ?? null,
    };
  }
  const prev = prevNodesById.get(mapped.id);
  const stable = prev && tilingNodesEqual(prev, mapped) ? prev : mapped;
  nextCache.set(stable.id, stable);
  return stable;
}

function mapPanel(panel: CoreSurfacePanel, nextCache: Map<string, PanelInstance>): PanelInstance {
  const spec = getPanelSpec(panel.kind);
  const specTitle = spec?.title;
  const mapped: PanelInstance = {
    id: panel.id,
    pluginId: getPanelOwner(panel.kind) ?? panel.kind,
    kind: panel.kind,
    resourceKey: panel.resourceKey,
    title: panel.title && panel.title !== panel.kind ? panel.title : (specTitle ?? panel.title),
    icon: panel.icon || spec?.icon || "stack",
    workspaceKey: panel.workspaceKey ?? null,
    mountMode: panel.mountMode === "retained" || spec?.mountMode === "retained" ? "retained" : "inline",
    dirty: panel.dirty,
    status: panel.status as PanelInstance["status"],
    nativeChrome: panel.nativeChrome,
    inlineEditorActive: panel.inlineEditorActive,
  };
  const prev = prevPanelsById.get(mapped.id);
  const stable = prev && panelsEqual(prev, mapped) ? prev : mapped;
  nextCache.set(stable.id, stable);
  return stable;
}

function computePanels(snapshot: CoreSurfaceSnapshot, commitCache: boolean): PanelInstance[] {
  const nextCache = new Map<string, PanelInstance>();
  const next = snapshot.panels.map((panel) => mapPanel(panel, nextCache));
  if (commitCache) prevPanelsById = nextCache;
  return next;
}

function computeStages(snapshot: CoreSurfaceSnapshot, commitCache: boolean): StageState[] {
  const nextCache = new Map<string, TilingNode>();
  const next = snapshot.stages.map((stage) => ({
    id: stage.id,
    root: mapNode(stage.root, nextCache),
    activeLeafId: stage.activeLeafId,
    maximizedLeafId: stage.maximizedLeafId ?? null,
  }));
  if (commitCache) prevNodesById = nextCache;
  return next;
}

let panelSource: CoreSurfaceSnapshot | null = null;
let panelValue: PanelInstance[] = [];
function readPanels(snapshot?: CoreSurfaceSnapshot): PanelInstance[] {
  if (snapshot) return computePanels(snapshot, false);
  const source = readSnapshot();
  if (source === panelSource && panelValue.length === source.panels.length) return panelValue;
  const next = computePanels(source, true);
  const same =
    next.length === panelValue.length && next.every((panel, index) => panel === panelValue[index]);
  const stable = same ? panelValue : next;
  panelSource = source;
  panelValue = stable;
  return stable;
}

let stageSource: CoreSurfaceSnapshot | null = null;
let stageValue: StageState[] = [];
function readStages(snapshot?: CoreSurfaceSnapshot): StageState[] {
  if (snapshot) return computeStages(snapshot, false);
  const source = readSnapshot();
  if (source === stageSource && stageValue.length === source.stages.length) return stageValue;
  const next = computeStages(source, true);
  const same =
    next.length === stageValue.length &&
    next.every((stage, index) => stagesEqual(stage, stageValue[index]!));
  const stable = same ? stageValue : next;
  stageSource = source;
  stageValue = stable;
  return stable;
}

function updateSnapshot(next: CoreSurfaceSnapshot): CoreSurfaceSnapshot {
  initialSnapshot = next;
  committedSnapshot = next;
  queueMicrotask(() => {
    if (committedSnapshot) surfaceSignal().set(committedSnapshot);
  });
  return next;
}

function applyAction(
  action: string,
  payload: Record<string, unknown> = {},
): CoreSurfaceSnapshot {
  readSnapshot();
  let next = MorinoSurface.apply(action, JSON.stringify(payload));
  flushSurfaceCore();
  try {
    const flushed = MorinoSurface.snapshot();
    if (flushed.revision > next.revision) next = flushed;
  } catch {
    // Isolated previews may omit snapshot sync.
  }
  return updateSnapshot(next);
}

function emitPanelLifecycle(
  panel: PanelInstance | null | undefined,
  event: "shown" | "hidden" | "disposed",
) {
  if (!panel || !panelHasRustBackend(panel.kind)) return;
  try {
    MorinoPlugins.notifyLifecycle(
      getPluginRustBackendId(panel.pluginId) ?? panel.pluginId,
      panel.id,
      event,
    );
  } catch {
    // Ignore when running outside a linked Rust backend.
  }
}

export function updatePanelTitle(id: string, title: string) {
  applyAction("update_panel_title", { panelId: id, title });
}

export function updatePanelDirty(id: string, dirty: boolean) {
  applyAction("update_panel_dirty", { panelId: id, dirty });
}

export function focusLeaf(leafId: string) {
  applyAction("focus_leaf", { leafId });
}

function panelByLastId(snapshot: CoreSurfaceSnapshot): PanelInstance | null {
  const id = snapshot.lastPanelId;
  if (!id) return null;
  return readPanels(snapshot).find((panel) => panel.id === id) ?? null;
}

export function openPanel(
  kind: string,
  workspaceKey: string | null = null,
  targetLeafId?: string,
  resourceKey?: string,
): PanelInstance {
  const next = applyAction("open_panel", {
    kind,
    workspaceKey,
    targetLeafId: targetLeafId ?? null,
    resourceKey: resourceKey ?? null,
  });
  return panelByLastId(next) ?? readPanels(next)[readPanels(next).length - 1]!;
}

export function promoteLeafItemsToStages(_stageId: string, leafId: string): boolean {
  const next = applyAction("promote_leaf_items", { leafId });
  return next.ok;
}

export function collapseEmptyLeaf(leafId: string): boolean {
  return applyAction("collapse_empty_leaf", { leafId }).ok;
}

export function openStagePanel(
  kind: string,
  workspaceKey: string | null = null,
  resourceKey?: string,
): PanelInstance | null {
  const next = applyAction("open_stage_panel", {
    kind,
    workspaceKey,
    resourceKey: resourceKey ?? null,
  });
  return next.ok ? panelByLastId(next) : null;
}

export function openOrFocusPanel(
  kind: string,
  workspaceKey: string | null = null,
): PanelInstance {
  const next = applyAction("open_or_focus_panel", { kind, workspaceKey });
  return panelByLastId(next) ?? readPanels(next).find((panel) => panel.kind === kind)!;
}

export function activatePanel(panelId: string) {
  applyAction("activate_panel", { panelId });
}

export function splitEmptyLeaf(leafId: string, axis: SplitAxis): boolean {
  const next = applyAction("split_empty_leaf", { leafId, axis });
  if (next.ok) animateLayout(MOTION.fastMs);
  return next.ok;
}

export function splitLeaf(
  leafId: string,
  axis: SplitAxis,
  newPanelKind?: string,
  workspaceKey: string | null = null,
  placement: "first" | "second" = "second",
  resourceKey?: string,
  ratio = 0.5,
  rebalance = false,
): PanelInstance | null {
  const next = applyAction("split_leaf", {
    leafId,
    axis,
    kind: newPanelKind ?? null,
    workspaceKey,
    placement,
    resourceKey: resourceKey ?? null,
    ratio,
    rebalance,
  });
  if (!next.ok) return null;
  animateLayout(MOTION.fastMs);
  return newPanelKind ? panelByLastId(next) : null;
}

export function splitLeafWithExistingPanel(
  targetLeafId: string,
  axis: SplitAxis,
  panelId: string,
  placement: "first" | "second" = "second",
  animate = true,
): boolean {
  const next = applyAction("split_leaf_with_existing_panel", {
    targetLeafId,
    axis,
    panelId,
    placement,
  });
  if (next.ok && animate) animateLayout(MOTION.fastMs);
  return next.ok;
}

export function splitRootWithPanel(
  panelId: string,
  edge: "left" | "right" | "top" | "bottom",
  animate = true,
): boolean {
  const next = applyAction("split_root_with_panel", { panelId, edge });
  if (next.ok && animate) animateLayout(MOTION.fastMs);
  return next.ok;
}

export function resizeSplit(splitId: string, nextRatio: number) {
  const root = getTilingRoot();
  let index = 0;
  let found: number | null = null;
  const visit = (node: TilingNode) => {
    if (node.type === "leaf") return;
    if (node.id === splitId) found = index;
    index += 1;
    visit(node.first);
    visit(node.second);
  };
  visit(root);
  if (found === null) return;
  applyAction("resize_split", { index: found, ratio: nextRatio });
}

export function moveTab(panelId: string, targetLeafId: string, targetIndex?: number) {
  applyAction("move_tab", {
    panelId,
    targetLeafId,
    targetIndex: targetIndex ?? null,
  });
}

export function finalizeClosePanel(panelId: string, allowLast = false): boolean {
  const next = applyAction("finalize_close_panel", { panelId, allowLast });
  if (next.ok) animateLayout(MOTION.fastMs);
  return next.ok;
}

export function retirePanel(panelId: string): boolean {
  const next = applyAction("retire_panel", { panelId });
  if (next.ok) animateLayout(MOTION.fastMs);
  return next.ok;
}

export function executeLayoutAction(action: HostAction): boolean {
  return applyAction("layout_action", { action }).ok;
}

export function setActiveDrawer(drawerId: string) {
  animateLayout(160);
  applyAction("set_active_drawer", { drawerId });
}

export function beginCloseDrawerInCore() {
  applyAction("begin_close_drawer");
}

export function closeDrawerInCore() {
  applyAction("close_drawer");
}

export function openMainPage(pageId: string) {
  animateLayout(MOTION.fastMs);
  applyAction("open_main_page", { pageId });
}

export function closeMainPage() {
  animateLayout(MOTION.fastMs);
  applyAction("close_main_page");
}

export function toggleMainPage(pageId: string) {
  applyAction("toggle_main_page", { pageId });
}

export function applyFrameSnapshot(snapshot: {
  root: TilingNode;
  panels: PanelInstance[];
  focusedLeafId: string;
  activeDrawerId: string;
  stages?: StageState[];
  activeStageId?: string;
}) {
  resetTransientFrameState();
  const next = applyAction("apply_frame_snapshot", {
    ...snapshot,
    panels: snapshot.panels,
  });
  updateSnapshot(next);
}

function resetTransientFrameState() {
  runTransientFrameResets();
  applyAction("close_main_page");
  if (modalCloseActive()) modalCloseActive.set(false);
}

export function resetFrameForWorkspace(workspaceKey: string | null) {
  resetTransientFrameState();
  const next = MorinoSurface.reset(workspaceKey);
  flushSurfaceCore();
  updateSnapshot(next);
}

/** Switches to another workspace layout through the shared SurfaceCore. */
export function switchWorkspaceLayoutInCore(workspaceKey: string) {
  applyAction("switch_workspace_layout", { workspaceKey });
  syncSurfaceFromCore();
}

export function resetFrameForTest() {
  resetFrameForWorkspace(null);
}

export const getTilingRoot = (): TilingNode => {
  const snapshot = readSnapshot();
  const stages = readStages(snapshot);
  const active = stages.find((stage) => stage.id === snapshot.activeStageId) ?? stages[0];
  return active?.root ?? { type: "leaf", id: "leaf-1", tabIds: [], activeTabId: null };
};

export const getOpenPanels = () => readPanels();
export const getCloseSnapshot = () => readSnapshot().close;
export const getFocusedLeafId = () => readSnapshot().focusedLeafId;
export const getActiveDrawerId = () => readSnapshot().activeDrawerId;
export const getActiveWorkspaceKey = () => readSnapshot().activeWorkspaceKey ?? null;
export const getMainPageId = () => readSnapshot().mainPageId ?? null;
export const getStages = () => readStages();
export const getActiveStageId = () => readSnapshot().activeStageId;
export const getSurfaceRevision = () => readSnapshot().revision;
export const getMaximizedLeafId = () => readSnapshot().maximizedLeafId ?? null;
export const getFrameLaneSize = () => frameLaneSize();

export function setFrameLaneSize(width: number, height: number) {
  if (!Number.isFinite(width) || !Number.isFinite(height) || width < 0 || height < 0) return;
  const current = frameLaneSize();
  if (Math.abs(current.width - width) < 0.01 && Math.abs(current.height - height) < 0.01) return;
  frameLaneSize.set({ width, height });
  try { MorinoCore.syncFrameSize(width, height); } catch { /* isolated previews */ }
}

export function setFrameViewportMetrics(
  provider: (() => { width: number; height: number; compact?: boolean }) | null,
) {
  viewportMetricsProvider = provider;
}

export function leafMinSize(leafId: string): PaneMinSize {
  const leaf = findLeaf(getTilingRoot(), leafId);
  const panel = leaf?.activeTabId
    ? readPanels().find((entry) => entry.id === leaf.activeTabId)
    : undefined;
  const min = panel ? getPanelSpec(panel.kind)?.minSize : undefined;
  return { width: min?.minWidth ?? 320, height: min?.minHeight ?? 180 };
}

function nodeMinWidth(node: TilingNode): number {
  if (node.type === "leaf") return leafMinSize(node.id).width;
  if (node.axis === "horizontal") return nodeMinWidth(node.first) + 6 + nodeMinWidth(node.second);
  return Math.max(nodeMinWidth(node.first), nodeMinWidth(node.second));
}

function nodeMinHeight(node: TilingNode): number {
  if (node.type === "leaf") return leafMinSize(node.id).height;
  if (node.axis === "vertical") return nodeMinHeight(node.first) + 6 + nodeMinHeight(node.second);
  return Math.max(nodeMinHeight(node.first), nodeMinHeight(node.second));
}

function narrowFoldedLeaf(stage: StageState): LeafNode | null {
  if (collectLeaves(stage.root).length <= 1) return null;
  const metrics = viewportMetricsProvider?.();
  if (!metrics) return null;
  const tooNarrow = metrics.compact === true
    || metrics.width + 0.01 < nodeMinWidth(stage.root)
    || metrics.height + 0.01 < nodeMinHeight(stage.root);
  if (!tooNarrow) return null;
  return findLeaf(stage.root, stage.activeLeafId) ?? collectLeaves(stage.root)[0] ?? null;
}

export function isFrameCompact(): boolean {
  return viewportMetricsProvider?.()?.compact === true;
}

export function isStageNarrowFolded(stageId?: string): boolean {
  const list = readStages();
  const stage = stageId
    ? list.find((entry) => entry.id === stageId)
    : (list.find((entry) => entry.id === readSnapshot().activeStageId) ?? list[0]);
  return Boolean(stage && !stage.maximizedLeafId && narrowFoldedLeaf(stage));
}

export const getVisibleRoot = (): TilingNode => {
  const snapshot = readSnapshot();
  const list = readStages(snapshot);
  const stage = list.find((entry) => entry.id === snapshot.activeStageId) ?? list[0];
  if (!stage) return getTilingRoot();
  if (stage.maximizedLeafId) {
    const leaf = findLeaf(stage.root, stage.maximizedLeafId);
    if (leaf) return leaf;
  }
  return narrowFoldedLeaf(stage) ?? stage.root;
};

export function activePanel(): PanelInstance | null {
  const snapshot = readSnapshot();
  const list = readPanels(snapshot);
  const stage = readStages(snapshot).find((entry) => entry.id === snapshot.activeStageId);
  if (!stage) return list[0] ?? null;
  const leaf =
    findLeaf(stage.root, snapshot.focusedLeafId) ??
    findLeaf(stage.root, stage.activeLeafId) ??
    collectLeaves(stage.root)[0] ??
    null;
  if (leaf?.activeTabId) return list.find((panel) => panel.id === leaf.activeTabId) ?? null;
  return null;
}

export const getActivePanelId = () => activePanel()?.id ?? "";

let retainedSource: PanelInstance[] = [];
let retainedCache: PanelInstance[] = [];
export function retainedPanels(): PanelInstance[] {
  const list = readPanels();
  if (list !== retainedSource) {
    retainedSource = list;
    retainedCache = list.filter((panel) => panel.mountMode === "retained");
  }
  return retainedCache;
}

export function leafRects(): Map<string, NormalizedRect> {
  const size = frameLaneSize();
  return computeLeafRects(
    getVisibleRoot(),
    size.width > 0 && size.height > 0 ? size : undefined,
    leafMinSize,
  );
}

export function visiblePanelIds(): Set<string> {
  const set = new Set<string>();
  for (const leaf of collectLeaves(getVisibleRoot())) {
    if (leaf.activeTabId) set.add(leaf.activeTabId);
  }
  return set;
}

export const isSurfaceOccluded = (): boolean => {
  if (getMainPageId() !== null || modalCloseActive()) return true;
  const visible = visiblePanelIds();
  for (const panel of readPanels()) {
    if (visible.has(panel.id) && getPanelSpec(panel.kind)?.occludesNative) return true;
  }
  return false;
};

export function isFocusOccludedFor(resource: string): boolean {
  const visible = visiblePanelIds();
  for (const panel of readPanels()) {
    if (panel.id !== resource && visible.has(panel.id) && getPanelSpec(panel.kind)?.occludesNative) {
      return true;
    }
  }
  return false;
}

export function setModalCloseActive(active: boolean) {
  modalCloseActive.set(active);
}

export function getPanelById(id: string): PanelInstance | null {
  return readPanels().find((panel) => panel.id === id) ?? null;
}

export function findPanelForLeaf(leafId: string): string | null {
  const list = readStages();
  const stage = list.find((entry) => findLeaf(entry.root, leafId));
  const leaf = stage ? findLeaf(stage.root, leafId) : findLeaf(getTilingRoot(), leafId);
  return leaf?.activeTabId ?? leaf?.tabIds[0] ?? null;
}

export function getLeafForPanel(panelId: string): LeafNode | null {
  return findStageForPanel(readStages(), panelId)?.leaf ?? null;
}

export function createPanelRenderContext(
  panelAccessor: () => PanelInstance,
): PanelRenderContext {
  return {
    host: getHostContext(),
    instance: panelAccessor,
    dispatch: action => getHostContext().actions.dispatch(action, panelAccessor().id),
    active: () => activePanel()?.id === panelAccessor().id,
    workspace: () => getHostContext().workspace.active(),
    invoke: (action: string, payload: unknown = {}) => {
      if (!panelHasRustBackend(panelAccessor().kind)) {
        return {
          ok: false,
          dataJson: "{}",
          error: `Plugin '${panelAccessor().pluginId}' has no Rust backend`,
        };
      }
      const wsKey = getHostContext().workspace.snapshot().selectedWorkspaceKey ?? null;
      const pluginId = panelAccessor().pluginId;
      return MorinoPlugins.invoke(
        getPluginRustBackendId(pluginId) ?? pluginId,
        action,
        wsKey,
        JSON.stringify(payload ?? {}),
      );
    },
    setTitle: title => updatePanelTitle(panelAccessor().id, title),
    setDirty: dirty => updatePanelDirty(panelAccessor().id, dirty),
  };
}

registerFrontendAction("FocusLeaf", (payload) => {
  if (typeof payload === "object" && payload !== null && "leaf" in payload) {
    const leaf = payload.leaf;
    if (typeof leaf === "string") focusLeaf(leaf);
  }
});

/** Reads Rust-owned `+` add-menu entries reactively from the projected SurfaceCore snapshot. */
export function readRustAddMenuEntries(): CoreAddMenuEntry[] {
  return readSnapshot().addMenuEntries ?? [];
}

/** Merges live Rust `+` add-menu entries with TSX-only plugin entries (deduping Rust-backed kinds). */
export function getMergedAddMenuEntries(
  tsxEntries: { id: string; panelKind: string; section: string; order: number; icon: string; iconKind?: string; label: string; disabled: boolean }[],
) {
  const rust = readRustAddMenuEntries();
  if (rust.length === 0) return tsxEntries;
  const coveredKinds = new Set(rust.map((entry) => entry.panelKind));
  const extra = tsxEntries.filter(
    (entry) => !coveredKinds.has(entry.panelKind) && entry.panelKind !== "file",
  );
  return [...rust, ...extra];
}

/** Invokes one Rust-owned `+` add-menu entry on the live Rust surface pump. */
export function invokeRustAddMenuEntry(kind: string, id: string, placement: string): void {
  if (!MorinoCore.isStarted()) return;
  MorinoSurface.invokeAddMenu(kind, id, placement);
}

/** Forwards a panel action (such as `save`) to a Rust panel instance on the live surface pump. */
export function sendToRustPanel(panelId: string, action: string, payload: unknown): void {
  if (!MorinoCore.isStarted()) return;
  MorinoSurface.sendToPanel(panelId, action, JSON.stringify(payload ?? null));
}

/** Reads Rust-owned tab context-menu entries reactively from the projected SurfaceCore snapshot. */
export function readRustTabMenuEntries(panelId: string): CoreTabMenuEntry[] {
  const panel = readSnapshot().panels.find((entry) => entry.id === panelId);
  return panel?.tabMenuEntries ?? [];
}

/** Invokes one Rust-owned tab context-menu entry safely. */
export function invokeRustTabMenuEntry(panelId: string, entryId: string): void {
  if (!MorinoCore.isStarted()) return;
  try {
    MorinoSurface.invokeTabMenuEntry(panelId, entryId);
  } catch {
    // Ignore stale entries from a panel that closed while the menu was closing.
  }
}

/** Synchronizes queued Rust surface actions into the reactive projection. */
export function syncSurfaceFromCore() {
  if (!MorinoCore.isStarted()) return;
  flushSurfaceCore();
  const next = MorinoSurface.snapshot();
  const current = surfaceSignal()();
  if (!current || next.revision !== current.revision || next.ok !== current.ok) {
    initialSnapshot = next;
    committedSnapshot = next;
    surfaceSignal().set(next);
  }
}
