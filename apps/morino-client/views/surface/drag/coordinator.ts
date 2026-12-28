import { LayoutAnimation, reduceMotion, signal } from "nsh";
import { MOTION } from "@morino/kit";
import type { DragGeometrySnapshot, DragRect } from "@/surface/drag/geometry";
import {
  type TilingNode,
  collectLeaves,
  computeLeafRects,
  findLeaf,
  findLeafContainingPanel,
  rebalanceTilingRatios,
  swapLeaves,
  withoutLeaf,
} from "@/surface/model";
import {
  executeLayoutAction,
  findPanelForLeaf,
  leafMinSize,
  getActiveStageId,
  getOpenPanels,
  getStages,
  getSurfaceRevision,
  getVisibleRoot,
  moveTab,
  splitLeafWithExistingPanel,
  splitRootWithPanel,
} from "@/surface/store";
import { isSinglePaneLayout } from "@/state";
import { findStageForLeaf, findStageForPanel } from "@/surface/stages";
import { registerFrameTransientReset } from "@/surface/guards/transientReset";

export type DropZone = "left" | "right" | "top" | "bottom" | "center";
export type SplitEdge = "left" | "right" | "top" | "bottom";

export type DragTarget =
  | { kind: "tab"; leafId: string }
  | { kind: "swap"; leafId: string }
  | { kind: "split"; leafId: string; edge: SplitEdge }
  | { kind: "globalSplit"; edge: SplitEdge }
  | { kind: "topStageReorder"; stageId: string; index: number }
  | { kind: "topStageMerge"; targetResource: string; edge: SplitEdge }
  | { kind: "topSplitMerge"; targetLeaf: string; edge: SplitEdge }
  | { kind: "topSplitSwap"; stageId: string; targetLeaf: string }
  | { kind: "topSplitReorder"; stageId: string; targetLeaf: string; after: boolean }
  | { kind: "topDetachToStage"; index: number | null };

export interface DragPreview {
  dropWell: DragRect | null;
  hideSourceLeaf: boolean;
  /** Projected pane rects relative to the frame lane while dragging. */
  leafRects: Record<string, DragRect>;
  laneSize: { width: number; height: number } | null;
}

export interface DragTilt {
  rotateZ: number;
  rotateX: number;
  rotateY: number;
}

const ZERO_TILT: DragTilt = { rotateZ: 0, rotateX: 0, rotateY: 0 };

function previewTargetKey(target: DragTarget | null): string {
  if (!target) return "none";
  switch (target.kind) {
    case "tab":
    case "swap":
      return `${target.kind}:${target.leafId}`;
    case "split":
      return `split:${target.leafId}:${target.edge}`;
    case "globalSplit":
      return `globalSplit:${target.edge}`;
    case "topStageReorder":
      return `topStageReorder:${target.stageId}:${target.index}`;
    case "topStageMerge":
      return `topStageMerge:${target.targetResource}:${target.edge}`;
    case "topSplitMerge":
      return `topSplitMerge:${target.targetLeaf}:${target.edge}`;
    case "topSplitSwap":
      return `topSplitSwap:${target.stageId}:${target.targetLeaf}`;
    case "topSplitReorder":
      return `topSplitReorder:${target.stageId}:${target.targetLeaf}:${target.after ? 1 : 0}`;
    case "topDetachToStage":
      return `topDetachToStage:${target.index ?? "end"}`;
  }
}

function animatePaneReflow() {
  if (reduceMotion()) return;
  LayoutAnimation.configureNext({
    duration: 220,
    update: { type: "spring", stiffness: 380, damping: 34 },
  });
}

export interface TabDragState {
  id: number;
  panelId: string;
  sourceStageId: string;
  sourceLeafId: string;
  singleTabSource: boolean;
  singlePaneSourceStage: boolean;
  pointer: { x: number; y: number } | null;
  pointerLane: { x: number; y: number } | null;
  target: DragTarget | null;
  preview: DragPreview | null;
  geometry: DragGeometrySnapshot | null;
  tilt: DragTilt;
  /** Legacy drop fields retained for the old coordinator API. */
  targetLeafId: string | null;
  zone: DropZone | null;
  targetIndex?: number;
}

export interface TabDragSettleState {
  id: number;
  panelId: string;
  fromRect: DragRect;
  toRect: DragRect;
  fromRotateZ: number;
  /** Optional held preview rects for non-dragged panes during the 1-frame async Rust flush. */
  holdPreview: {
    preDropRevision: number;
    leafRects: Record<string, DragRect>;
    laneSize: { width: number; height: number };
  } | null;
}

export interface ActivePreview {
  leafRects: Record<string, DragRect>;
  laneSize: { width: number; height: number };
  hideSourceLeaf: boolean;
  sourceLeafId: string;
}

const dragState = signal<TabDragState | null>(null);
const settleState = signal<TabDragSettleState | null>(null);
let nextDragId = 1;
let preparedGeometry: DragGeometrySnapshot | null = null;
let lastPointer: { x: number; y: number; at: number } | null = null;
let tiltDecayTimer: ReturnType<typeof setTimeout> | null = null;
let settleSafetyTimer: ReturnType<typeof setTimeout> | null = null;

export const getTabDragState = () => dragState();
export const getTabDragSettleState = () => settleState();

/** Returns the active tiling preview during drag or while Rust flushes the drop commit. */
export function getActivePreview(): ActivePreview | null {
  const drag = dragState();
  if (drag?.preview?.laneSize) {
    return {
      leafRects: drag.preview.leafRects,
      laneSize: drag.preview.laneSize,
      hideSourceLeaf: drag.preview.hideSourceLeaf,
      sourceLeafId: drag.sourceLeafId,
    };
  }
  const settle = settleState();
  if (settle?.holdPreview && getSurfaceRevision() === settle.holdPreview.preDropRevision) {
    return {
      leafRects: settle.holdPreview.leafRects,
      laneSize: settle.holdPreview.laneSize,
      hideSourceLeaf: true,
      sourceLeafId: "",
    };
  }
  return null;
}

function clearSettleTimer() {
  if (settleSafetyTimer !== null) {
    clearTimeout(settleSafetyTimer);
    settleSafetyTimer = null;
  }
}

function clearTabDragSettle() {
  clearSettleTimer();
  if (settleState() !== null) settleState.set(null);
}

export function finishTabDragSettle(id: number) {
  if (settleState()?.id !== id) return;
  clearSettleTimer();
  settleState.set(null);
}

registerFrameTransientReset(() => {
  cancelTabDrag();
});

export function prepareTabDragGeometry(geometry: DragGeometrySnapshot | null) {
  preparedGeometry = geometry;
}

/** Maps normalized pointer coordinates `[0, 1]` inside a leaf pane to a drop zone. */
export function computeDropZone(normX: number, normY: number): DropZone {
  if (normX < 0.25) return "left";
  if (normX > 0.75) return "right";
  if (normY < 0.25) return "top";
  if (normY > 0.75) return "bottom";
  return "center";
}

function stageRoot(stageId: string): TilingNode | null {
  return getStages().find((stage) => stage.id === stageId)?.root ?? null;
}

function clearTiltTimer() {
  if (tiltDecayTimer !== null) {
    clearTimeout(tiltDecayTimer);
    tiltDecayTimer = null;
  }
}

function dragTilt(vx: number, _vy: number): DragTilt {
  if (!Number.isFinite(vx)) return ZERO_TILT;
  return {
    rotateZ: Math.max(-2.2, Math.min(2.2, vx * 0.0016)),
    rotateX: 0,
    rotateY: 0,
  };
}

export function startTabDrag(panelId: string, sourceLeafId: string) {
  clearTiltTimer();
  clearTabDragSettle();
  lastPointer = null;
  const geometry = preparedGeometry;
  preparedGeometry = null;
  const stage = findStageForLeaf(getStages(), sourceLeafId);
  const leaf = stage?.leaf ?? findLeafContainingPanel(
    stage?.stage.root ?? { type: "leaf", id: sourceLeafId, tabIds: [panelId], activeTabId: panelId },
    panelId,
  );
  dragState.set({
    id: nextDragId++,
    panelId,
    sourceStageId: stage?.stage.id ?? "",
    sourceLeafId,
    singleTabSource: (leaf?.tabIds.length ?? 1) <= 1,
    singlePaneSourceStage: stage ? collectLeaves(stage.stage.root).length <= 1 : true,
    pointer: null,
    pointerLane: null,
    target: null,
    preview: null,
    geometry,
    tilt: ZERO_TILT,
    targetLeafId: sourceLeafId,
    zone: "center",
  });
}

function isSplitEdge(value: DropZone): value is SplitEdge {
  return value !== "center";
}

/** Legacy helper used by direct tests and older menu paths. */
export function updateTabDragTarget(
  targetLeafId: string,
  zone: DropZone,
  targetIndex?: number,
) {
  const current = dragState();
  if (!current) return;
  const target: DragTarget = zone === "center"
    ? { kind: "tab", leafId: targetLeafId }
    : { kind: "split", leafId: targetLeafId, edge: zone as SplitEdge };
  dragState.set({
    ...current,
    targetLeafId,
    zone,
    targetIndex,
    target,
    preview: previewForTarget(
      { ...current, target },
      target,
    ),
  });
}

function edgeOfTarget(target: DragTarget): SplitEdge | null {
  switch (target.kind) {
    case "split":
    case "topStageMerge":
    case "topSplitMerge":
    case "globalSplit":
      return target.edge;
    default:
      return null;
  }
}

const PREVIEW_LEAF_ID = "__preview__";

function previewLeaf(): TilingNode {
  return { type: "leaf", id: PREVIEW_LEAF_ID, tabIds: [], activeTabId: null };
}

function pixelRects(
  root: TilingNode,
  lane: { width: number; height: number },
): Record<string, DragRect> {
  const normalized = computeLeafRects(root, lane, leafMinSize);
  const rects: Record<string, DragRect> = {};
  for (const [leafId, rect] of normalized) {
    rects[leafId] = {
      x: rect.left * lane.width,
      y: rect.top * lane.height,
      width: rect.width * lane.width,
      height: rect.height * lane.height,
    };
  }
  return rects;
}

function replacePreviewLeaf(root: TilingNode, targetLeafId: string, replacement: TilingNode): TilingNode | null {
  if (root.type === "leaf") return root.id === targetLeafId ? replacement : null;
  const first = replacePreviewLeaf(root.first, targetLeafId, replacement);
  if (first) return { ...root, first };
  const second = replacePreviewLeaf(root.second, targetLeafId, replacement);
  if (second) return { ...root, second };
  return null;
}

function wrapPreviewRoot(root: TilingNode, edge: SplitEdge): TilingNode {
  const axis = edge === "left" || edge === "right" ? "horizontal" : "vertical";
  const previewFirst = edge === "left" || edge === "top";
  return {
    type: "split",
    id: "__preview_wrap__",
    axis,
    ratio: 0.5,
    first: previewFirst ? previewLeaf() : root,
    second: previewFirst ? root : previewLeaf(),
  };
}

function baseLeafRects(state: TabDragState, target: DragTarget, dropWell: DragRect | null, hideSourceLeaf: boolean): DragPreview | null {
  if (!state.geometry) return null;
  const rects: Record<string, DragRect> = {};
  for (const [leafId, rect] of state.geometry.panes) rects[leafId] = rect;
  return {
    dropWell,
    hideSourceLeaf,
    leafRects: rects,
    laneSize: state.geometry.laneSize,
  };
}

function previewForTarget(state: TabDragState, target: DragTarget | null): DragPreview | null {
  if (!target || !state.geometry) return null;
  const paneRect = state.geometry.panes.get(target.kind === "tab" || target.kind === "swap" || target.kind === "split" ? target.leafId : "");
  switch (target.kind) {
    case "tab": {
      if (!paneRect) return null;
      const header = 42;
      return baseLeafRects(state, target, {
        x: paneRect.x,
        y: paneRect.y + header,
        width: Math.max(0, paneRect.width),
        height: Math.max(0, paneRect.height - header),
      }, false);
    }
    case "swap": {
      if (!paneRect) return null;
      const root = stageRoot(getActiveStageId());
      if (!root) return baseLeafRects(state, target, paneRect, true);
      const swapped = swapLeaves(root, state.sourceLeafId, target.leafId);
      if (!swapped) return baseLeafRects(state, target, paneRect, true);
      const rects = pixelRects(swapped, state.geometry.laneSize);
      const dropWell = rects[state.sourceLeafId] ?? paneRect;
      delete rects[state.sourceLeafId];
      return {
        dropWell,
        hideSourceLeaf: true,
        leafRects: rects,
        laneSize: state.geometry.laneSize,
      };
    }
    case "split": {
      if (!paneRect) return null;
      const base = stageRoot(getActiveStageId());
      if (!base) return baseLeafRects(state, target, paneRect, false);
      const collapsingSource = state.singleTabSource &&
        state.geometry.panes.has(state.sourceLeafId) &&
        target.leafId !== state.sourceLeafId;
      let sim = collapsingSource ? (withoutLeaf(base, state.sourceLeafId) ?? base) : base;
      const axis = target.edge === "left" || target.edge === "right" ? "horizontal" : "vertical";
      const previewFirst = target.edge === "left" || target.edge === "top";
      const replacement: TilingNode = {
        type: "split",
        id: "__preview_split__",
        axis,
        ratio: 0.5,
        first: previewFirst ? previewLeaf() : { type: "leaf", id: target.leafId, tabIds: [], activeTabId: null },
        second: previewFirst ? { type: "leaf", id: target.leafId, tabIds: [], activeTabId: null } : previewLeaf(),
      };
      const replaced = replacePreviewLeaf(sim, target.leafId, replacement);
      if (!replaced) return baseLeafRects(state, target, paneRect, collapsingSource);
      sim = rebalanceTilingRatios(replaced);
      const rects = pixelRects(sim, state.geometry.laneSize);
      const dropWell = rects[PREVIEW_LEAF_ID] ?? null;
      delete rects[PREVIEW_LEAF_ID];
      return {
        dropWell,
        hideSourceLeaf: collapsingSource,
        leafRects: rects,
        laneSize: state.geometry.laneSize,
      };
    }
    case "globalSplit": {
      const base = stageRoot(getActiveStageId());
      if (!base) return baseLeafRects(state, target, null, false);
      const collapsingSource = state.singleTabSource && state.geometry.panes.has(state.sourceLeafId);
      const sim = collapsingSource ? (withoutLeaf(base, state.sourceLeafId) ?? base) : base;
      const wrapped = rebalanceTilingRatios(wrapPreviewRoot(sim, target.edge));
      const rects = pixelRects(wrapped, state.geometry.laneSize);
      const dropWell = rects[PREVIEW_LEAF_ID] ?? null;
      delete rects[PREVIEW_LEAF_ID];
      return {
        dropWell,
        hideSourceLeaf: collapsingSource,
        leafRects: rects,
        laneSize: state.geometry.laneSize,
      };
    }
    default:
      return baseLeafRects(state, target, null, false);
  }
}

function within(rect: DragRect, x: number, y: number): boolean {
  return rect.width > 0 && rect.height > 0
    && x >= rect.x && x <= rect.x + rect.width
    && y >= rect.y && y <= rect.y + rect.height;
}

function clamp01(value: number): number {
  return Math.max(0, Math.min(1, value));
}

function splitEdgeByProximity(rect: DragRect, x: number, y: number): SplitEdge {
  const u = clamp01((x - rect.x) / Math.max(1, rect.width));
  const v = clamp01((y - rect.y) / Math.max(1, rect.height));
  const candidates: Array<[number, SplitEdge]> = [];
  if (rect.width >= 240) {
    candidates.push([u, "left"], [1 - u, "right"]);
  }
  if (rect.height >= 160) {
    candidates.push([v, "top"], [1 - v, "bottom"]);
  }
  return candidates.sort((a, b) => a[0] - b[0])[0]?.[1] ?? (u < 0.5 ? "left" : "right");
}

function resolveTopStripTarget(state: TabDragState, x: number, y: number): DragTarget | null | undefined {
  if (!state.geometry) return undefined;
  const strip = state.geometry.strip;
  if (!strip || !within(strip, x, y)) return undefined;
  const stages = state.geometry.stages;
  for (let index = 0; index < stages.length; index += 1) {
    const stage = stages[index]!;
    if (!within(stage.rect, x, y)) continue;
    if (stage.leaves.size > 1) {
      for (const [leafId, rect] of stage.leaves) {
        if (!within(rect, x, y)) continue;
        const rel = clamp01((x - rect.x) / Math.max(1, rect.width));
        if (stage.stageId === state.sourceStageId) {
          if (leafId === state.sourceLeafId) return null;
          if (rel >= 0.26 && rel <= 0.74) {
            return { kind: "topSplitSwap", stageId: stage.stageId, targetLeaf: leafId };
          }
          return {
            kind: "topSplitReorder",
            stageId: stage.stageId,
            targetLeaf: leafId,
            after: rel > 0.74,
          };
        }
        return {
          kind: "topSplitMerge",
          targetLeaf: leafId,
          edge: rel < 0.5 ? "left" : "right",
        };
      }
      return null;
    }
    const root = stageRoot(stage.stageId);
    const onlyLeaf = root ? collectLeaves(root)[0] : null;
    const targetPanelId = onlyLeaf?.activeTabId ?? onlyLeaf?.tabIds[0] ?? null;
    const rel = clamp01((x - stage.rect.x) / Math.max(1, stage.rect.width));
    if (stage.stageId === state.sourceStageId && state.singlePaneSourceStage) {
      return null;
    }
    if (rel >= 0.25 && rel <= 0.75 && targetPanelId && targetPanelId !== state.panelId) {
      return {
        kind: "topStageMerge",
        targetResource: targetPanelId,
        edge: rel < 0.5 ? "left" : "right",
      };
    }
    const targetIndex = index + (rel > 0.75 ? 1 : 0);
    if (!state.singlePaneSourceStage) {
      return { kind: "topDetachToStage", index: targetIndex };
    }
    return { kind: "topStageReorder", stageId: state.sourceStageId, index: targetIndex };
  }
  if (!state.singlePaneSourceStage) {
    return { kind: "topDetachToStage", index: null };
  }
  return { kind: "topStageReorder", stageId: state.sourceStageId, index: stages.length };
}

function touchesEdge(rect: DragRect, edge: SplitEdge, lane: { width: number; height: number }, eps = 2): boolean {
  switch (edge) {
    case "left": return Math.abs(rect.x) <= eps;
    case "right": return Math.abs(rect.x + rect.width - lane.width) <= eps;
    case "top": return Math.abs(rect.y) <= eps;
    case "bottom": return Math.abs(rect.y + rect.height - lane.height) <= eps;
  }
}

function resolveGlobalSplit(state: TabDragState, x: number, y: number): DragTarget | null {
  if (!state.geometry || state.geometry.panes.size < 2) return null;
  const { panes, laneSize } = state.geometry;
  const active = getActiveStageId() === state.sourceStageId;
  const root = stageRoot(state.sourceStageId);
  const sourceInStage = active && panes.has(state.sourceLeafId);
  if (active && panes.size === 2 && state.singleTabSource && sourceInStage && root?.type === "split") {
    const allows = (edge: SplitEdge) => root.axis === "horizontal"
      ? edge === "top" || edge === "bottom"
      : edge === "left" || edge === "right";
    const rimX = Math.max(44, Math.min(110, laneSize.width * 0.18));
    const rimY = Math.max(44, Math.min(110, laneSize.height * 0.18));
    const topRim = Math.min(10, laneSize.height * 0.14);
    const candidates: Array<[number, boolean, SplitEdge]> = [
      [x / rimX, x < rimX, "left"],
      [(laneSize.width - x) / rimX, laneSize.width - x < rimX, "right"],
      [y / topRim, y <= topRim, "top"],
      [(laneSize.height - y) / rimY, laneSize.height - y < rimY, "bottom"],
    ];
    const near = candidates
      .filter(([, inside, edge]) => inside && allows(edge))
      .sort((a, b) => a[0] - b[0])[0];
    return near ? { kind: "globalSplit", edge: near[2] } : null;
  }
  const band = Math.min(26, laneSize.width * 0.14, laneSize.height * 0.14);
  const candidates: Array<[number, SplitEdge]> = [
    [x, "left"], [laneSize.width - x, "right"], [y, "top"], [laneSize.height - y, "bottom"],
  ];
  const exclude = active && state.singleTabSource ? state.sourceLeafId : null;
  for (const [distance, edge] of candidates.sort((a, b) => a[0] - b[0])) {
    const limit = edge === "top" ? Math.min(band, 14) : band;
    if (distance > limit) continue;
    const touching = Array.from(panes).filter(([leafId, rect]) =>
      leafId !== exclude && touchesEdge(rect, edge, laneSize),
    ).length;
    if (touching >= 2) return { kind: "globalSplit", edge };
  }
  return null;
}

function resolvePaneTarget(state: TabDragState, x: number, y: number): DragTarget | null {
  if (!state.geometry) return null;
  const { panes, laneSize } = state.geometry;
  const inLane = x >= 0 && y >= 0 && x <= laneSize.width && y <= laneSize.height;
  if (inLane) {
    const globalSplit = resolveGlobalSplit(state, x, y);
    if (globalSplit) return globalSplit;
  }
  const hit = Array.from(panes).find(([, rect]) => within(rect, x, y));
  if (!hit) return null;
  const [leafId, rect] = hit;
  const sourceInActiveStage = getActiveStageId() === state.sourceStageId && findStageForLeaf(getStages(), state.sourceLeafId)?.stage.id === state.sourceStageId;
  if (!sourceInActiveStage || !state.singleTabSource) {
    if (sourceInActiveStage && leafId === state.sourceLeafId) return null;
    return { kind: "split", leafId, edge: splitEdgeByProximity(rect, x, y) };
  }
  if (leafId === state.sourceLeafId) return null;
  if (y < rect.y + 42) return { kind: "swap", leafId };
  const contentY = rect.y + 42;
  const contentH = Math.max(0, rect.height - 42);
  if (rect.width <= 0 || contentH <= 0) return { kind: "swap", leafId };
  const distances: Array<[number, SplitEdge]> = [
    [(x - rect.x) / rect.width, "left"],
    [(rect.x + rect.width - x) / rect.width, "right"],
    [(y - contentY) / contentH, "top"],
    [(rect.y + rect.height - y) / contentH, "bottom"],
  ];
  const closest = distances.sort((a, b) => a[0] - b[0])[0]!;
  return closest[0] <= 0.28
    ? { kind: "split", leafId, edge: closest[1] }
    : { kind: "swap", leafId };
}

/** Resolves the live drop target from a page-coordinate pointer update. */
export function updateTabDragPointer(point: { x: number; y: number }) {
  const current = dragState();
  if (!current) return false;
  const geometry = current.geometry;
  if (!geometry) return false;
  const laneX = point.x - geometry.laneOrigin.x;
  const laneY = point.y - geometry.laneOrigin.y;
  const now = Date.now();
  let tilt = ZERO_TILT;
  if (lastPointer) {
    const dt = now - lastPointer.at;
    if (dt > 0) {
      const vx = ((point.x - lastPointer.x) / dt) * 1000;
      const vy = ((point.y - lastPointer.y) / dt) * 1000;
      tilt = dragTilt(vx, vy);
    }
  }
  lastPointer = { x: point.x, y: point.y, at: now };
  clearTiltTimer();
  if (tilt.rotateZ !== 0 || tilt.rotateX !== 0 || tilt.rotateY !== 0) {
    tiltDecayTimer = setTimeout(() => {
      tiltDecayTimer = null;
      const latest = dragState();
      if (!latest) return;
      dragState.set({ ...latest, tilt: ZERO_TILT });
    }, MOTION.dragTiltDecayMs);
  }

  const topTarget = resolveTopStripTarget({ ...current, pointerLane: { x: laneX, y: laneY } }, laneX, laneY);
  const target = topTarget === undefined ? resolvePaneTarget(current, laneX, laneY) : topTarget;
  const next: TabDragState = {
    ...current,
    pointer: point,
    pointerLane: { x: laneX, y: laneY },
    target,
  };
  const nextPreview = previewForTarget(next, target);
  if (
    previewTargetKey(current.target) !== previewTargetKey(target) &&
    (current.preview?.leafRects || nextPreview?.leafRects)
  ) {
    animatePaneReflow();
  }
  dragState.set({ ...next, preview: nextPreview, tilt });
  return target !== null;
}

function panelForLeaf(leafId: string): string | null {
  return findPanelForLeaf(leafId);
}

function applyDropMutation(current: TabDragState): boolean {
  if (current.target) {
    const target = current.target;
    switch (target.kind) {
      case "tab":
        moveTab(current.panelId, target.leafId);
        return true;
      case "swap":
        return executeLayoutAction({
          type: "SwapStageLeaves",
          stage: current.sourceStageId,
          first: current.sourceLeafId,
          second: target.leafId,
        });
      case "split": {
        const source = findStageForPanel(getStages(), current.panelId);
        const targetStage = findStageForLeaf(getStages(), target.leafId);
        if (source && targetStage && source.stage.id !== targetStage.stage.id) {
          const targetPanel = panelForLeaf(target.leafId);
          return !!targetPanel && executeLayoutAction({
            type: "CombineIntoSplit",
            source: current.panelId,
            target: targetPanel,
            edge: target.edge,
          });
        }
        const axis = target.edge === "left" || target.edge === "right"
          ? "horizontal"
          : "vertical";
        return splitLeafWithExistingPanel(
          target.leafId,
          axis,
          current.panelId,
          target.edge === "left" || target.edge === "top" ? "first" : "second",
          false,
        );
      }
      case "globalSplit":
        return splitRootWithPanel(current.panelId, target.edge, false);
      case "topStageReorder":
        return executeLayoutAction({
          type: "ReorderStages",
          stage: current.sourceStageId,
          toIndex: target.index,
        });
      case "topStageMerge":
        return executeLayoutAction({
          type: "CombineIntoSplit",
          source: current.panelId,
          target: target.targetResource,
          edge: target.edge,
        });
      case "topSplitMerge": {
        const panelId = panelForLeaf(target.targetLeaf);
        return !!panelId && executeLayoutAction({
          type: "CombineIntoSplit",
          source: current.panelId,
          target: panelId,
          edge: target.edge,
        });
      }
      case "topSplitSwap":
        return executeLayoutAction({
          type: "SwapStageLeaves",
          stage: target.stageId,
          first: current.sourceLeafId,
          second: target.targetLeaf,
        });
      case "topSplitReorder":
        return executeLayoutAction({
          type: "ReorderSplitLeaf",
          stage: target.stageId,
          source: current.sourceLeafId,
          target: target.targetLeaf,
          after: target.after,
        });
      case "topDetachToStage": {
        const before = new Set(getStages().map((stage) => stage.id));
        if (!executeLayoutAction({ type: "DetachLeafToStage", leaf: current.sourceLeafId })) {
          return false;
        }
        const detached = getStages().find((stage) =>
          !before.has(stage.id) && Boolean(findLeaf(stage.root, current.sourceLeafId)),
        );
        if (detached && target.index !== null) {
          executeLayoutAction({
            type: "ReorderStages",
            stage: detached.id,
            toIndex: target.index,
          });
        }
        return true;
      }
    }
  }

  // Compatibility path for callers of the original updateTabDragTarget API.
  if (!current.targetLeafId || !current.zone) return false;
  if (current.zone === "center") {
    moveTab(current.panelId, current.targetLeafId, current.targetIndex);
    return true;
  }
  if (!isSplitEdge(current.zone)) return false;
  const axis = current.zone === "left" || current.zone === "right" ? "horizontal" : "vertical";
  const placement = current.zone === "left" || current.zone === "top" ? "first" : "second";
  return splitLeafWithExistingPanel(current.targetLeafId, axis, current.panelId, placement, false);
}

function resolveSettleTargetRect(current: TabDragState): DragRect | null {
  if (!current.geometry) return null;
  const { panes, laneSize } = current.geometry;
  if (current.target) {
    switch (current.target.kind) {
      case "swap":
        return current.preview?.dropWell ?? panes.get(current.target.leafId) ?? null;
      case "split":
      case "globalSplit":
        return current.preview?.dropWell ?? null;
      case "tab":
        return panes.get(current.target.leafId) ?? null;
      case "topDetachToStage":
        return { x: 0, y: 0, width: laneSize.width, height: laneSize.height };
      case "topSplitSwap": {
        const root = stageRoot(current.target.stageId);
        if (!root) return null;
        const swapped = swapLeaves(root, current.sourceLeafId, current.target.targetLeaf);
        if (!swapped) return null;
        return pixelRects(swapped, laneSize)[current.sourceLeafId] ?? null;
      }
      case "topStageMerge":
      case "topSplitMerge": {
        const isHorizontal = current.target.edge === "left" || current.target.edge === "right";
        const first = current.target.edge === "left" || current.target.edge === "top";
        if (isHorizontal) {
          const w = Math.max(1, (laneSize.width - 6) * 0.5);
          return { x: first ? 0 : w + 6, y: 0, width: w, height: laneSize.height };
        }
        const h = Math.max(1, (laneSize.height - 6) * 0.5);
        return { x: 0, y: first ? 0 : h + 6, width: laneSize.width, height: h };
      }
      case "topStageReorder":
      case "topSplitReorder":
        return null;
    }
  }
  if (current.targetLeafId && current.zone) {
    return panes.get(current.targetLeafId) ?? panes.get(current.sourceLeafId) ?? null;
  }
  return panes.get(current.sourceLeafId) ?? null;
}

function finishDrop(): boolean {
  clearTiltTimer();
  lastPointer = null;
  const current = dragState();
  if (!current) return false;

  const preDropRevision = getSurfaceRevision();
  let fromRect: DragRect | null = null;
  let toRect: DragRect | null = null;
  if (current.geometry && current.pointer && !reduceMotion()) {
    const { anchor, laneOrigin } = current.geometry;
    const curX = current.pointer.x - laneOrigin.x - anchor.anchorX;
    const curY = current.pointer.y - laneOrigin.y - anchor.anchorY;
    const curScale = anchor.liftScale;
    fromRect = {
      x: curX + anchor.anchorX * (1 - curScale),
      y: curY + anchor.anchorY * (1 - curScale),
      width: Math.max(1, anchor.width * curScale),
      height: Math.max(1, anchor.height * curScale),
    };
    toRect = resolveSettleTargetRect(current);
  }

  const result = applyDropMutation(current);

  if (fromRect && toRect && !isSinglePaneLayout()) {
    const holdPreview =
      current.preview?.laneSize && getSurfaceRevision() === preDropRevision
        ? {
            preDropRevision,
            leafRects: current.preview.leafRects,
            laneSize: current.preview.laneSize,
          }
        : null;
    clearSettleTimer();
    settleState.set({
      id: current.id,
      panelId: current.panelId,
      fromRect,
      toRect,
      fromRotateZ: current.tilt.rotateZ,
      holdPreview,
    });
    const settleId = current.id;
    settleSafetyTimer = setTimeout(() => finishTabDragSettle(settleId), 340);
  }

  dragState.set(null);
  return result;
}

export function commitTabDrop(): boolean {
  return finishDrop();
}

export function cancelTabDrag() {
  clearTiltTimer();
  clearTabDragSettle();
  lastPointer = null;
  preparedGeometry = null;
  dragState.set(null);
}

/** Stable unique id for the active drag ghost. */
export function dragSourcePanelId(): string | null {
  return dragState()?.panelId ?? null;
}

export { findStageForPanel };
