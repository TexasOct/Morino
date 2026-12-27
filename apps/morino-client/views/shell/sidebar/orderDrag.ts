import { cleanup, reduceMotion, signal, type ViewRef, type ViewStyle } from "nsh";
import { Haptics } from "nsh/mobile";

const LONG_PRESS_DELAY_MS = 300;
const LONG_PRESS_MOVE_SLOP = 8;
const PRESS_SUPPRESS_MS = 400;

export type SidebarOrderKind = "project" | "workspace";

export interface SidebarOrderRowMeta {
  kind: SidebarOrderKind;
  id: string;
  projectId: string | null;
  title: string;
}

interface MeasuredRow extends SidebarOrderRowMeta {
  top: number;
  bottom: number;
  left: number;
  right: number;
  height: number;
}

interface Geometry {
  rows: MeasuredRow[];
}

interface DragState {
  kind: SidebarOrderKind;
  projectId: string | null;
  sourceId: string;
  startY: number;
  fromIndex: number;
  targetIndex: number;
  delta: number;
  movedStride: number;
  rows: MeasuredRow[];
}

interface SettleState {
  kind: SidebarOrderKind;
  projectId: string | null;
  sourceId: string;
  offset: number;
  animating: boolean;
  settleSiblings: boolean;
}

const rowNodes = new Map<string, { node: ViewRef; owner: object; meta: () => SidebarOrderRowMeta }>();

const drag = signal<DragState | null>(null);
const settle = signal<SettleState | null>(null);
let settleTimer: ReturnType<typeof setTimeout> | null = null;
let animationFrameTimer: ReturnType<typeof setTimeout> | null = null;

function rowKey(meta: SidebarOrderRowMeta): string {
  return `${meta.kind}:${meta.projectId ?? ""}:${meta.id}`;
}

function sameGroup(
  group: { kind: SidebarOrderKind; projectId: string | null },
  meta: SidebarOrderRowMeta,
): boolean {
  return meta.kind === group.kind &&
    (group.kind !== "workspace" || meta.projectId === group.projectId);
}

export function sidebarOrderTarget(meta: () => SidebarOrderRowMeta) {
  const owner = {};
  return (node: ViewRef) => {
    const key = rowKey(meta());
    rowNodes.set(key, { node, owner, meta });
    cleanup(() => {
      if (rowNodes.get(key)?.owner === owner) rowNodes.delete(key);
    });
  };
}

async function measure(node: ViewRef) {
  try {
    const rect = await node.measure();
    if (!rect) return null;
    return {
      x: rect.pagePosition.x,
      y: rect.pagePosition.y,
      width: rect.bounds.size.width,
      height: rect.bounds.size.height,
    };
  } catch {
    return null;
  }
}

async function captureGeometry(source: SidebarOrderRowMeta): Promise<Geometry | null> {
  const rows: MeasuredRow[] = [];
  await Promise.all(Array.from(rowNodes.values(), async ({ node, meta }) => {
    const info = meta();
    if (!sameGroup(source, info)) return;
    const rect = await measure(node);
    if (!rect || rect.height <= 0) return;
    rows.push({
      ...info,
      top: rect.y,
      bottom: rect.y + rect.height,
      left: rect.x,
      right: rect.x + rect.width,
      height: rect.height,
    });
  }));
  rows.sort((a, b) => a.top - b.top);
  if (rows.length < 2) return null;
  if (!rows.some((row) => row.id === source.id)) return null;
  return { rows };
}

function midpoints(rows: MeasuredRow[]): number[] {
  return rows.map((row, index) => {
    const stride = index + 1 < rows.length
      ? rows[index + 1]!.top - row.top
      : row.height;
    return row.top + stride * 0.5;
  });
}

function strides(rows: MeasuredRow[]): number[] {
  return rows.map((row, index) =>
    index + 1 < rows.length ? rows[index + 1]!.top - row.top : row.height
  );
}

function computeTargetIndex(fromIndex: number, pointerY: number, mids: number[]): number {
  for (let j = mids.length - 1; j > fromIndex; j--) {
    if (pointerY >= mids[j]!) return j;
  }
  for (let j = 0; j < fromIndex; j++) {
    if (pointerY <= mids[j]!) return j;
  }
  return fromIndex;
}

function displacement(fromIndex: number, targetIndex: number, movedStride: number, index: number): number {
  if (fromIndex < targetIndex && index > fromIndex && index <= targetIndex) {
    return -movedStride;
  }
  if (targetIndex < fromIndex && index >= targetIndex && index < fromIndex) {
    return movedStride;
  }
  return 0;
}

function clampDelta(raw: number, rows: MeasuredRow[], fromIndex: number): number {
  const source = rows[fromIndex]!;
  const min = rows[0]!.top - source.top - 8;
  const max = rows[rows.length - 1]!.bottom - source.bottom + 8;
  return Math.max(min, Math.min(max, raw));
}

function newSlotTop(fromIndex: number, targetIndex: number, rows: MeasuredRow[]): number {
  if (targetIndex > fromIndex) {
    return rows[targetIndex]!.top +
      (strides(rows)[targetIndex] ?? rows[targetIndex]!.height) -
      (strides(rows)[fromIndex] ?? rows[fromIndex]!.height);
  }
  return rows[targetIndex]!.top;
}

function clearSettleTimers() {
  if (settleTimer !== null) {
    clearTimeout(settleTimer);
    settleTimer = null;
  }
  if (animationFrameTimer !== null) {
    clearTimeout(animationFrameTimer);
    animationFrameTimer = null;
  }
}

function beginSettle(
  state: SettleState,
  animate: boolean,
  clearAfterMs = 340,
) {
  clearSettleTimers();
  settle.set(state);
  if (!animate) {
    settle.set(null);
    return;
  }
  settleTimer = setTimeout(() => {
    settle.set(null);
    settleTimer = null;
  }, clearAfterMs);
}

function finishReturnSettle(state: DragState) {
  if (reduceMotion()) {
    beginSettle({
      kind: state.kind,
      projectId: state.projectId,
      sourceId: state.sourceId,
      offset: 0,
      animating: false,
      settleSiblings: false,
    }, false);
    return;
  }
  beginSettle({
    kind: state.kind,
    projectId: state.projectId,
    sourceId: state.sourceId,
    offset: 0,
    animating: true,
    settleSiblings: true,
  }, true);
}

function finishDrop(
  state: DragState,
  geometry: Geometry,
  pointerY: number,
  pointerX: number,
  onDrop: (targetId: string, after: boolean) => void,
) {
  const rows = geometry.rows;
  const fromIndex = state.fromIndex;
  const targetIndex = computeTargetIndex(fromIndex, pointerY, midpoints(rows));
  const source = rows[fromIndex]!;
  const first = rows[0]!;
  const last = rows[rows.length - 1]!;
  const insideY = pointerY >= first.top - 24 && pointerY <= last.bottom + 24;
  const insideX = state.kind !== "workspace" ||
    (pointerX >= first.left - 24 && pointerX <= last.right + 24);
  if (!insideY || !insideX || targetIndex === fromIndex) {
    return false;
  }
  const target = rows[targetIndex];
  if (!target) return false;
  const after = targetIndex > fromIndex;
  const targetTop = newSlotTop(fromIndex, targetIndex, rows);
  const offset = source.top + state.delta - targetTop;
  drag.set(null);
  if (reduceMotion()) {
    clearSettleTimers();
    settle.set(null);
    onDrop(target.id, after);
    return true;
  }
  beginSettle({
    kind: state.kind,
    projectId: state.projectId,
    sourceId: state.sourceId,
    offset,
    animating: false,
    settleSiblings: false,
  }, false);
  onDrop(target.id, after);
  animationFrameTimer = setTimeout(() => {
    animationFrameTimer = null;
    settle.set({
      kind: state.kind,
      projectId: state.projectId,
      sourceId: state.sourceId,
      offset: 0,
      animating: true,
      settleSiblings: false,
    });
    settleTimer = setTimeout(() => {
      settle.set(null);
      settleTimer = null;
    }, 340);
  }, 16);
  return true;
}

export function sidebarOrderOffset(meta: SidebarOrderRowMeta): number {
  const current = drag();
  if (current && sameGroup(current, meta)) {
    if (meta.id === current.sourceId) return current.delta;
    const index = current.rows.findIndex((row) => row.id === meta.id);
    if (index >= 0) {
      return displacement(current.fromIndex, current.targetIndex, current.movedStride, index);
    }
  }
  const currentSettle = settle();
  if (currentSettle && sameGroup(currentSettle, meta)) {
    if (meta.id === currentSettle.sourceId) return currentSettle.offset;
    return 0;
  }
  return 0;
}

export function sidebarOrderAnimating(meta: SidebarOrderRowMeta): boolean {
  const current = drag();
  if (current && sameGroup(current, meta)) {
    if (meta.id === current.sourceId) return false;
    return current.rows.some((row) => row.id === meta.id);
  }
  const currentSettle = settle();
  if (currentSettle && sameGroup(currentSettle, meta)) {
    if (meta.id === currentSettle.sourceId) return currentSettle.animating;
    return currentSettle.settleSiblings && currentSettle.animating;
  }
  return false;
}

function hasReorderableSiblings(info: SidebarOrderRowMeta): boolean {
  let count = 0;
  for (const entry of rowNodes.values()) {
    if (sameGroup(info, entry.meta())) {
      count += 1;
      if (count >= 2) return true;
    }
  }
  return false;
}

function triggerLiftHaptic() {
  try {
    Haptics.impact("medium");
  } catch {}
}

function triggerStepHaptic() {
  try {
    Haptics.selection();
  } catch {}
}

export function isSidebarOrderDragging(): boolean {
  return drag() !== null;
}

export function sidebarOrderDragging(meta: SidebarOrderRowMeta): boolean {
  const current = drag();
  return current !== null && sameGroup(current, meta) && current.sourceId === meta.id;
}

export function sidebarOrderTransformStyle(meta: SidebarOrderRowMeta): ViewStyle {
  const offset = sidebarOrderOffset(meta);
  const animating = sidebarOrderAnimating(meta);
  const dragging = sidebarOrderDragging(meta);
  return {
    transform: dragging && !reduceMotion()
      ? [{ translateY: offset }, { scale: 1.02 }]
      : [{ translateY: offset }],
    zIndex: dragging ? 10 : undefined,
    transitionProperty: animating ? "transform" : "none",
    transitionDuration: animating ? "280ms" : "0ms",
    transitionTimingFunction: "cubic-bezier(0.22, 1, 0.36, 1)",
  };
}

export function sidebarOrderDrag(
  meta: () => SidebarOrderRowMeta,
  onDrop: (targetId: string, after: boolean) => void,
  enabled?: () => boolean,
  options?: { longPress?: () => boolean },
) {
  let active = false;
  let seq = 0;
  let source: SidebarOrderRowMeta | null = null;
  let geometry: Geometry | null = null;
  let latestY = 0;
  let latestX = 0;
  let startY = 0;
  let releasePending = false;
  let holdTimer: ReturnType<typeof setTimeout> | null = null;
  let armed = false;
  let responderGranted = false;
  let pressStartX = 0;
  let pressStartY = 0;
  let suppressPressUntil = 0;
  let lastTargetIndex = -1;

  const isLongPress = () => Boolean(options?.longPress?.());

  const clearHoldTimer = () => {
    if (holdTimer !== null) {
      clearTimeout(holdTimer);
      holdTimer = null;
    }
  };

  const clear = () => {
    clearHoldTimer();
    active = false;
    armed = false;
    responderGranted = false;
    lastTargetIndex = -1;
    source = null;
    geometry = null;
    drag.set(null);
  };

  cleanup(() => {
    clearHoldTimer();
    active = false;
    armed = false;
    responderGranted = false;
    lastTargetIndex = -1;
    seq += 1;
    drag.set(null);
    settle.set(null);
    clearSettleTimers();
  });

  const update = (pageX: number, pageY: number, release: boolean) => {
    latestX = pageX;
    latestY = pageY;
    if (!active || !geometry || !source) {
      if (release) releasePending = true;
      return;
    }
    const rows = geometry.rows;
    const fromIndex = rows.findIndex((row) => row.id === source!.id);
    if (fromIndex < 0) {
      clear();
      if (release) releasePending = true;
      return;
    }
    const delta = clampDelta(pageY - startY, rows, fromIndex);
    const mids = midpoints(rows);
    const targetIndex = computeTargetIndex(fromIndex, pageY, mids);
    if (isLongPress()) {
      if (lastTargetIndex !== -1 && targetIndex !== lastTargetIndex) {
        triggerStepHaptic();
      }
      lastTargetIndex = targetIndex;
    }
    const movedStride = strides(rows)[fromIndex] ?? rows[fromIndex]!.height;
    drag.set({
      kind: source.kind,
      projectId: source.projectId,
      sourceId: source.id,
      startY,
      fromIndex,
      targetIndex,
      delta,
      movedStride,
      rows,
    });
    if (release) {
      const state = drag();
      if (!state) return;
      const dropped = finishDrop(state, geometry, pageY, pageX, onDrop);
      if (!dropped) {
        drag.set(null);
        finishReturnSettle(state);
      }
      active = false;
      armed = false;
      responderGranted = false;
      lastTargetIndex = -1;
      source = null;
      geometry = null;
    }
  };

  const begin = async (pageX: number, pageY: number) => {
    active = true;
    seq += 1;
    const ticket = seq;
    startY = pageY;
    latestX = pageX;
    latestY = pageY;
    source = meta();
    geometry = await captureGeometry(source);
    if (!active || ticket !== seq) return;
    if (!geometry) {
      clear();
      return;
    }
    update(latestX, latestY, releasePending);
  };

  return {
    target: sidebarOrderTarget(meta),
    shouldSuppressPress: () => Date.now() < suppressPressUntil || armed || active,
    handlers: {
      onTouchStartCapture: (e: { pageX: number; pageY: number }) => {
        if (!isLongPress()) return;
        clearHoldTimer();
        armed = false;
        responderGranted = false;
        lastTargetIndex = -1;
        releasePending = false;
        const info = meta();
        if ((enabled && !enabled()) || !hasReorderableSiblings(info)) return;
        pressStartX = e.pageX;
        pressStartY = e.pageY;
        latestX = e.pageX;
        latestY = e.pageY;
        holdTimer = setTimeout(() => {
          holdTimer = null;
          if ((enabled && !enabled()) || !hasReorderableSiblings(meta())) return;
          armed = true;
          suppressPressUntil = Date.now() + 1000;
          triggerLiftHaptic();
          void begin(latestX, latestY);
        }, LONG_PRESS_DELAY_MS);
      },
      onTouchMoveCapture: (e: { pageX: number; pageY: number }) => {
        if (!isLongPress()) return;
        if (!armed) {
          if (holdTimer !== null) {
            if (Math.hypot(e.pageX - pressStartX, e.pageY - pressStartY) > LONG_PRESS_MOVE_SLOP) {
              clearHoldTimer();
            } else {
              latestX = e.pageX;
              latestY = e.pageY;
            }
          }
          return;
        }
        if (!responderGranted) {
          suppressPressUntil = Date.now() + 1000;
          update(e.pageX, e.pageY, false);
        }
      },
      onTouchEndCapture: (e: { pageX: number; pageY: number }) => {
        if (!isLongPress()) return;
        clearHoldTimer();
        if (armed && !responderGranted) {
          armed = false;
          suppressPressUntil = Date.now() + PRESS_SUPPRESS_MS;
          if (!geometry) {
            releasePending = true;
            latestX = e.pageX;
            latestY = e.pageY;
          } else {
            releasePending = false;
            update(e.pageX, e.pageY, true);
          }
        }
      },
      onTouchCancelCapture: () => {
        if (!isLongPress()) return;
        clearHoldTimer();
        if (armed && !responderGranted) {
          armed = false;
          suppressPressUntil = Date.now() + PRESS_SUPPRESS_MS;
          const current = drag();
          clear();
          if (current) finishReturnSettle(current);
        }
      },
      onMoveShouldSetResponderCapture: (_: unknown, gesture: { dx: number; dy: number }) =>
        isLongPress()
          ? armed
          : (!enabled || enabled()) &&
            Math.abs(gesture.dy) >= 5 && Math.abs(gesture.dy) > Math.abs(gesture.dx),
      onResponderGrant: (e: { pageX: number; pageY: number }) => {
        if (isLongPress()) {
          if (!armed) return false;
          responderGranted = true;
          releasePending = false;
          if (active) {
            update(e.pageX, e.pageY, false);
          } else {
            void begin(e.pageX, e.pageY);
          }
          return true;
        }
        releasePending = false;
        latestX = e.pageX;
        latestY = e.pageY;
        startY = e.pageY;
        void begin(e.pageX, e.pageY);
        return true;
      },
      onResponderMove: (e: { pageX: number; pageY: number }) => {
        releasePending = false;
        if (isLongPress()) {
          suppressPressUntil = Date.now() + 1000;
        }
        update(e.pageX, e.pageY, false);
      },
      onResponderRelease: (e: { pageX: number; pageY: number }) => {
        clearHoldTimer();
        if (isLongPress() || active) {
          suppressPressUntil = Date.now() + PRESS_SUPPRESS_MS;
        }
        if (!geometry) {
          releasePending = true;
          latestX = e.pageX;
          latestY = e.pageY;
          armed = false;
          responderGranted = false;
          lastTargetIndex = -1;
          return;
        }
        releasePending = false;
        armed = false;
        responderGranted = false;
        lastTargetIndex = -1;
        update(e.pageX, e.pageY, true);
      },
      onResponderTerminationRequest: () => false,
      onResponderTerminate: () => {
        clearHoldTimer();
        if (armed || active) {
          suppressPressUntil = Date.now() + PRESS_SUPPRESS_MS;
        }
        const current = drag();
        clear();
        if (current) finishReturnSettle(current);
      },
    },
  };
}
