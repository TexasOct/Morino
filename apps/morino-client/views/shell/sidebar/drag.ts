import type { HostAction } from "@morino/sdk";
import { cleanup, signal, type ViewRef } from "nsh";
import { dispatch } from "@/host/actions";

export interface SidebarRowMeta {
  panelId: string;
  title: string;
  stageId: string;
  stageIndex: number;
  leafId: string;
  grouped: boolean;
}

interface RowGeo extends SidebarRowMeta {
  rect: { x: number; y: number; width: number; height: number };
}

interface GroupGeo {
  stageId: string;
  stageIndex: number;
  firstResource: string | null;
  rect: { x: number; y: number; width: number; height: number };
}

interface Geometry {
  root: { x: number; y: number; width: number; height: number };
  rows: RowGeo[];
  groups: GroupGeo[];
}

export interface SidebarDropPreview {
  highlightGroup: string | null;
  highlightRow: string | null;
  line: { x: number; y: number; width: number; height: number } | null;
}

export interface SidebarDragVisual {
  panelId: string;
  title: string;
  ghost: { x: number; y: number; width: number; height: number };
  preview: SidebarDropPreview | null;
}

const rowNodes = new Map<string, { node: ViewRef; owner: object; meta: () => SidebarRowMeta }>();
const groupNodes = new Map<string, { node: ViewRef; owner: object; meta: () => Omit<GroupGeo, "rect"> }>();
let rootNode: ViewRef | null = null;
const dragVisual = signal<SidebarDragVisual | null>(null);

export const getSidebarDragVisual = () => dragVisual();

export function bindSidebarDragRoot(node: ViewRef | null) {
  rootNode = node;
}

export function sidebarRowTarget(meta: () => SidebarRowMeta) {
  const owner = {};
  return (node: ViewRef) => {
    const key = meta().panelId;
    rowNodes.set(key, { node, owner, meta });
    cleanup(() => {
      if (rowNodes.get(key)?.owner === owner) rowNodes.delete(key);
    });
  };
}

export function sidebarGroupTarget(meta: () => Omit<GroupGeo, "rect">) {
  const owner = {};
  return (node: ViewRef) => {
    const key = meta().stageId;
    groupNodes.set(key, { node, owner, meta });
    cleanup(() => {
      if (groupNodes.get(key)?.owner === owner) groupNodes.delete(key);
    });
  };
}

async function measure(node: ViewRef) {
  try {
    const measured = await node.measure();
    if (!measured) return null;
    return {
      x: measured.pagePosition.x,
      y: measured.pagePosition.y,
      width: measured.bounds.size.width,
      height: measured.bounds.size.height,
    };
  } catch {
    return null;
  }
}

async function captureGeometry(current: SidebarRowMeta): Promise<Geometry | null> {
  if (!rootNode) return null;
  const root = await measure(rootNode);
  if (!root || root.width <= 0 || root.height <= 0) return null;
  const rows: RowGeo[] = [];
  await Promise.all(Array.from(rowNodes, async ([panelId, { node, meta }]) => {
    const rect = await measure(node);
    if (!rect) return;
    rows.push({ ...meta(), rect });
  }));
  const groups: GroupGeo[] = [];
  await Promise.all(Array.from(groupNodes, async ([stageId, { node, meta }]) => {
    const rect = await measure(node);
    if (rect) groups.push({ ...meta(), stageId, rect });
  }));
  return { root, rows, groups };
}

function within(rect: { x: number; y: number; width: number; height: number }, x: number, y: number) {
  return x >= rect.x && x <= rect.x + rect.width && y >= rect.y && y <= rect.y + rect.height;
}

function lineAt(root: Geometry["root"], rect: RowGeo["rect"], top: boolean): SidebarDropPreview["line"] {
  return {
    x: rect.x + 4 - root.x,
    y: (top ? rect.y - 1 : rect.y + rect.height - 1) - root.y,
    width: Math.max(0, rect.width - 8),
    height: 2,
  };
}

function topLevelLine(root: Geometry["root"], y: number): SidebarDropPreview["line"] {
  return { x: 8, y: y - root.y, width: Math.max(0, root.width - 16), height: 2 };
}

function resolveDrop(
  source: SidebarRowMeta,
  pointer: { x: number; y: number },
  geometry: Geometry,
): { action: HostAction; preview: SidebarDropPreview } | null {
  const root = geometry.root;
  if (
    pointer.x < root.x - 8 || pointer.x > root.x + root.width + 8
    || pointer.y < root.y - 8 || pointer.y > root.y + root.height + 8
  ) return null;

  const row = geometry.rows.find((entry) => within(entry.rect, pointer.x, pointer.y));
  if (row) {
    if (row.panelId === source.panelId) return null;
    const rel = Math.max(0, Math.min(1, (pointer.y - row.rect.y) / Math.max(1, row.rect.height)));
    const before = rel < 0.25;
    const after = rel > 0.75;
    const line = (top: boolean) => lineAt(root, row.rect, top);
    if (row.stageId === source.stageId) {
      if (!row.grouped) return null;
      if (before || after) {
        return {
          action: { type: "ReorderSplitLeaf", stage: row.stageId, source: source.leafId, target: row.leafId, after },
          preview: { highlightGroup: null, highlightRow: null, line: line(before) },
        };
      }
      return {
        action: { type: "SwapStageLeaves", stage: row.stageId, first: source.leafId, second: row.leafId },
        preview: { highlightGroup: row.stageId, highlightRow: row.panelId, line: null },
      };
    }
    if (before || after) {
      if (row.grouped) {
        return {
          action: {
            type: "CombineIntoSplit",
            source: source.panelId,
            target: row.panelId,
            edge: before ? "left" : "right",
          },
          preview: { highlightGroup: row.stageId, highlightRow: null, line: line(before) },
        };
      }
      if (source.grouped) {
        return {
          action: {
            type: "DetachLeafToStageNear",
            leaf: source.leafId,
            targetStage: row.stageId,
            after,
          },
          preview: { highlightGroup: null, highlightRow: null, line: line(before) },
        };
      }
      return {
        action: {
          type: "ReorderStages",
          stage: source.stageId,
          toIndex: row.stageIndex + (after ? 1 : 0),
        },
        preview: { highlightGroup: null, highlightRow: null, line: line(before) },
      };
    }
    return {
      action: {
        type: "CombineIntoSplit",
        source: source.panelId,
        target: row.panelId,
        edge: "right",
      },
      preview: {
        highlightGroup: row.grouped ? row.stageId : null,
        highlightRow: row.grouped ? null : row.panelId,
        line: null,
      },
    };
  }

  const group = geometry.groups.find((entry) => within(entry.rect, pointer.x, pointer.y));
  if (group) {
    if (group.stageId === source.stageId) return null;
    const edge = 6;
    if (!source.grouped && pointer.y - group.rect.y < edge) {
      return {
        action: { type: "ReorderStages", stage: source.stageId, toIndex: group.stageIndex },
        preview: { highlightGroup: null, highlightRow: null, line: topLevelLine(root, group.rect.y - 1) },
      };
    }
    if (!source.grouped && group.rect.y + group.rect.height - pointer.y < edge) {
      return {
        action: { type: "ReorderStages", stage: source.stageId, toIndex: group.stageIndex + 1 },
        preview: {
          highlightGroup: null,
          highlightRow: null,
          line: topLevelLine(root, group.rect.y + group.rect.height + 1),
        },
      };
    }
    if (!group.firstResource) return null;
    return {
      action: {
        type: "CombineIntoSplit",
        source: source.panelId,
        target: group.firstResource,
        edge: "right",
      },
      preview: { highlightGroup: group.stageId, highlightRow: null, line: null },
    };
  }

  const stages = [
    ...geometry.groups.map((entry) => ({
      stageId: entry.stageId,
      stageIndex: entry.stageIndex,
      rect: entry.rect,
    })),
    ...geometry.rows.filter((entry) => !entry.grouped).map((entry) => ({
      stageId: entry.stageId,
      stageIndex: entry.stageIndex,
      rect: entry.rect,
    })),
  ].sort((a, b) => a.rect.y - b.rect.y).filter((entry, index, all) => (
    index === 0 || all[index - 1]!.stageId !== entry.stageId
  ));
  if (stages.length === 0) return null;
  const first = stages[0]!;
  const last = stages[stages.length - 1]!;
  let neighbor: (typeof stages)[number];
  let after: boolean;
  let lineY: number;
  if (pointer.y < first.rect.y) {
    neighbor = first;
    after = false;
    lineY = first.rect.y - 2;
  } else if (pointer.y > last.rect.y + last.rect.height) {
    neighbor = last;
    after = true;
    lineY = last.rect.y + last.rect.height + 2;
  } else {
    let pair: [(typeof stages)[number], (typeof stages)[number]] | null = null;
    for (let index = 0; index + 1 < stages.length; index += 1) {
      if (pointer.y <= stages[index + 1]!.rect.y) {
        pair = [stages[index]!, stages[index + 1]!];
        break;
      }
    }
    if (!pair) return null;
    const [current, next] = pair;
    const midway = (current.rect.y + current.rect.height + next.rect.y) / 2;
    if (pointer.y - (current.rect.y + current.rect.height) < next.rect.y - pointer.y) {
      neighbor = current;
      after = true;
      lineY = midway;
    } else {
      neighbor = next;
      after = false;
      lineY = midway;
    }
  }
  if (!source.grouped && neighbor.stageId === source.stageId) return null;
  const action: HostAction = source.grouped
    ? {
        type: "DetachLeafToStageNear",
        leaf: source.leafId,
        targetStage: neighbor.stageId,
        after,
      }
    : {
        type: "ReorderStages",
        stage: source.stageId,
        toIndex: neighbor.stageIndex + (after ? 1 : 0),
      };
  return {
    action,
    preview: { highlightGroup: null, highlightRow: null, line: topLevelLine(root, lineY) },
  };
}

/** Pointer drag for sidebar session rows: reorder stages or aggregate two tabs into a split group. */
export function sidebarRowDrag(meta: () => SidebarRowMeta) {
  let active = false;
  let geom: Geometry | null = null;
  let source: SidebarRowMeta | null = null;
  let startPoint = { x: 0, y: 0 };
  let grabOffset = { x: 0, y: 0 };
  let latest = { x: 0, y: 0 };
  let releasePending = false;
  let seq = 0;

  cleanup(() => {
    active = false;
    seq += 1;
    dragVisual.set(null);
  });

  const clear = () => {
    active = false;
    geom = null;
    source = null;
    releasePending = false;
    seq += 1;
    dragVisual.set(null);
  };

  const update = (x: number, y: number, release: boolean) => {
    latest = { x, y };
    if (!active || !geom || !source) {
      if (release) releasePending = true;
      return;
    }
    const decision = resolveDrop(source, latest, geom);
    const rowGeom = geom.rows.find((entry) => entry.panelId === source!.panelId);
    if (rowGeom) {
      dragVisual.set({
        panelId: source.panelId,
        title: source.title,
        ghost: {
          x: latest.x - geom.root.x - grabOffset.x,
          y: latest.y - geom.root.y - grabOffset.y,
          width: rowGeom.rect.width,
          height: rowGeom.rect.height,
        },
        preview: decision?.preview ?? null,
      });
    }
    if (release) {
      const action = decision?.action;
      clear();
      if (action) void dispatch(action);
    }
  };

  const begin = async (pageX: number, pageY: number) => {
    active = true;
    seq += 1;
    const ticket = seq;
    startPoint = { x: pageX, y: pageY };
    latest = startPoint;
    source = meta();
    geom = await captureGeometry(source);
    if (!active || ticket !== seq || !geom || !source) return;
    const row = geom.rows.find((entry) => entry.panelId === source!.panelId);
    if (!row) {
      clear();
      return;
    }
    grabOffset = { x: startPoint.x - row.rect.x, y: startPoint.y - row.rect.y };
    update(latest.x, latest.y, releasePending);
  };

  return {
    handlers: {
      onMoveShouldSetResponderCapture: (_: unknown, gesture: { dx: number; dy: number }) =>
        Math.hypot(gesture.dx, gesture.dy) >= 5,
      onResponderGrant: (e: { pageX: number; pageY: number }) => {
        releasePending = false;
        void begin(e.pageX, e.pageY);
        return true;
      },
      onResponderMove: (e: { pageX: number; pageY: number }) => {
        releasePending = false;
        update(e.pageX, e.pageY, false);
      },
      onResponderRelease: (e: { pageX: number; pageY: number }) => {
        releasePending = true;
        update(e.pageX, e.pageY, true);
      },
      onResponderTerminationRequest: () => false,
      onResponderTerminate: clear,
    },
  };
}
