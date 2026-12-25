import { cleanup, type ViewRef } from "nsh";
import { LAYOUT } from "@morino/kit";

export interface DragRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface DragAnchor {
  width: number;
  height: number;
  handleWidth: number;
  anchorX: number;
  anchorY: number;
}

export interface StageGeometry {
  stageId: string;
  rect: DragRect;
  leaves: Map<string, DragRect>;
}

export interface DragGeometrySnapshot {
  laneOrigin: { x: number; y: number };
  laneSize: { width: number; height: number };
  panes: Map<string, DragRect>;
  stages: StageGeometry[];
  strip: DragRect | null;
  anchor: DragAnchor;
}

const laneNodes = new Map<string, ViewRef>();
let stripNode: ViewRef | null = null;
const paneNodes = new Map<string, { node: ViewRef; owner: object }>();
const stageNodes = new Map<string, { node: ViewRef; owner: object }>();
const segmentNodes = new Map<
  string,
  { stageId: string; leafId: string; node: ViewRef; owner: object }
>();

export function bindStripNode(node: ViewRef | null) {
  stripNode = node;
}

export function bindLaneNode(node: ViewRef | null) {
  if (node) laneNodes.set("lane", node);
  else laneNodes.delete("lane");
}

/** Registers a pane card for drag hit testing while mounted. */
export function paneTarget(leaf: () => string) {
  const owner = {};
  const id = leaf();
  return (node: ViewRef) => {
    paneNodes.set(id, { node, owner });
    cleanup(() => {
      if (paneNodes.get(id)?.owner === owner) paneNodes.delete(id);
    });
  };
}

export function stageTarget(stageId: () => string) {
  const owner = {};
  return (node: ViewRef) => {
    stageNodes.set(stageId(), { node, owner });
    cleanup(() => {
      const id = stageId();
      if (stageNodes.get(id)?.owner === owner) stageNodes.delete(id);
    });
  };
}

export function segmentTarget(stageId: () => string, leafId: () => string) {
  const owner = {};
  return (node: ViewRef) => {
    const key = `${stageId()}:${leafId()}`;
    segmentNodes.set(key, { stageId: stageId(), leafId: leafId(), node, owner });
    cleanup(() => {
      if (segmentNodes.get(key)?.owner === owner) segmentNodes.delete(key);
    });
  };
}

async function measurePage(node: ViewRef): Promise<DragRect | null> {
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

function relative(rect: DragRect, origin: { x: number; y: number }): DragRect {
  return { ...rect, x: rect.x - origin.x, y: rect.y - origin.y };
}

function buildAnchor(
  card: DragRect,
  tab: DragRect | null,
  pointer: { x: number; y: number },
  sourceKind: "tab" | "header",
  laneOrigin: { x: number; y: number },
): DragAnchor {
  const width = Math.max(240, Math.min(380, card.width * 0.62));
  const height = Math.max(140, Math.min(220, card.height * 0.44));
  const handleTop = Math.max(2, (LAYOUT.paneHeaderHeight - 28) * 0.5);
  const maxHandleW = Math.max(112, width - 16);
  const lanePointer = { x: pointer.x - laneOrigin.x, y: pointer.y - laneOrigin.y };
  if (sourceKind === "tab" && tab) {
    const handleWidth = Math.max(112, Math.min(maxHandleW, tab.width));
    const grabX = Math.max(10, Math.min(Math.max(10, handleWidth - 10), lanePointer.x - tab.x));
    const grabY = Math.max(6, Math.min(Math.max(6, Math.min(28, tab.height) - 6), lanePointer.y - tab.y));
    return { width, height, handleWidth, anchorX: 8 + grabX, anchorY: handleTop + grabY };
  }
  const stageX = lanePointer.x - card.x;
  const stageY = lanePointer.y - card.y;
  const handleWidth = Math.max(120, Math.min(220, width - 16));
  return {
    width,
    height,
    handleWidth,
    anchorX: Math.max(24, Math.min(Math.max(24, width - 24), stageX)),
    anchorY: Math.max(8, Math.min(LAYOUT.paneHeaderHeight - 8, stageY)),
  };
}

/** Snapshots page geometry once before a drag starts, like Rust DragCoordinator::begin. */
export async function captureDragGeometry(args: {
  sourceLeafId: string;
  sourceKind: "tab" | "header";
  pointer: { x: number; y: number };
  tabNode?: ViewRef | null;
}): Promise<DragGeometrySnapshot | null> {
  const laneNode = laneNodes.get("lane");
  if (!laneNode) return null;
  const lane = await measurePage(laneNode);
  if (!lane || lane.width <= 0 || lane.height <= 0) return null;
  const laneOrigin = { x: lane.x, y: lane.y };

  const panes = new Map<string, DragRect>();
  await Promise.all(Array.from(paneNodes, async ([leafId, { node }]) => {
    const rect = await measurePage(node);
    if (rect) panes.set(leafId, relative(rect, laneOrigin));
  }) );

  const stages: StageGeometry[] = [];
  await Promise.all(Array.from(stageNodes, async ([stageId, { node }]) => {
    const rect = await measurePage(node);
    if (rect) stages.push({ stageId, rect: relative(rect, laneOrigin), leaves: new Map() });
  }) );
  await Promise.all(Array.from(segmentNodes, async ([, { stageId, leafId, node }]) => {
    const rect = await measurePage(node);
    if (!rect) return;
    let stage = stages.find((entry) => entry.stageId === stageId);
    if (!stage) {
      stage = { stageId, rect: relative(rect, laneOrigin), leaves: new Map() };
      stages.push(stage);
    }
    stage.leaves.set(leafId, relative(rect, laneOrigin));
  }) );
  stages.sort((a, b) => a.rect.x - b.rect.x);

  const stripPage = stripNode ? await measurePage(stripNode) : null;
  const strip = stripPage ? relative(stripPage, laneOrigin) : null;
  const tabPage = args.tabNode ? await measurePage(args.tabNode) : null;
  const tab = tabPage ? relative(tabPage, laneOrigin) : null;
  let segment: DragRect | null = null;
  let stageRect: DragRect | null = null;
  for (const stage of stages) {
    if (stage.leaves.has(args.sourceLeafId)) {
      segment = stage.leaves.get(args.sourceLeafId) ?? null;
      stageRect = stage.rect;
      break;
    }
  }
  const card = panes.get(args.sourceLeafId) ?? segment ?? stageRect ?? tab;
  if (!card) return null;
  return {
    laneOrigin,
    laneSize: { width: lane.width, height: lane.height },
    panes,
    stages,
    strip,
    anchor: buildAnchor(card, tab, args.pointer, args.sourceKind, laneOrigin),
  };
}
