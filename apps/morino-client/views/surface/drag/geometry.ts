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
  cardRect: DragRect;
  fromCard: boolean;
  liftScale: number;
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

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(Math.max(min, max), value));
}

function buildAnchor(
  card: DragRect,
  tab: DragRect | null,
  pointer: { x: number; y: number },
  _sourceKind: "tab" | "header",
  laneOrigin: { x: number; y: number },
  laneSize: { width: number; height: number },
  fromCard: boolean,
): DragAnchor {
  const lanePointer = { x: pointer.x - laneOrigin.x, y: pointer.y - laneOrigin.y };
  const mapTabAnchorX = (width: number) => {
    if (!tab) return Math.min(140, width * 0.35);
    const u = clamp((lanePointer.x - tab.x) / Math.max(1, tab.width), 0, 1);
    return clamp(20 + u * Math.min(220, Math.max(80, width - 40)), 32, Math.max(32, width - 32));
  };

  if (fromCard) {
    const width = Math.max(280, card.width);
    const height = Math.max(260, card.height);
    const liftScale = Math.min(0.82, Math.max(0.62, (laneSize.width * 0.58) / Math.max(1, width)));
    const handleWidth = Math.max(120, Math.min(240, width - 32));
    const grabbedOnCard =
      lanePointer.y >= card.y - 6 && lanePointer.y <= card.y + LAYOUT.paneHeaderHeight + 16;
    const anchorX = grabbedOnCard
      ? clamp(lanePointer.x - card.x, 24, Math.max(24, width - 24))
      : mapTabAnchorX(width);
    const anchorY = grabbedOnCard
      ? clamp(lanePointer.y - card.y, 10, Math.max(10, LAYOUT.paneHeaderHeight - 8))
      : Math.round(LAYOUT.paneHeaderHeight * 0.5);
    return {
      width,
      height,
      handleWidth,
      anchorX,
      anchorY,
      cardRect: card,
      fromCard: true,
      liftScale,
    };
  }

  const width = Math.max(320, Math.min(540, laneSize.width * 0.48));
  const height = Math.max(340, Math.min(680, laneSize.height * 0.86));
  const liftScale = 0.82;
  const handleWidth = Math.max(120, Math.min(240, width - 32));
  return {
    width,
    height,
    handleWidth,
    anchorX: mapTabAnchorX(width),
    anchorY: Math.round(LAYOUT.paneHeaderHeight * 0.5),
    cardRect: card,
    fromCard: false,
    liftScale,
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
  const laneSize = { width: lane.width, height: lane.height };
  const mountedCard = panes.get(args.sourceLeafId) ?? null;
  const card = mountedCard ?? segment ?? stageRect ?? tab;
  if (!card) return null;
  return {
    laneOrigin,
    laneSize,
    panes,
    stages,
    strip,
    anchor: buildAnchor(
      card,
      tab,
      args.pointer,
      args.sourceKind,
      laneOrigin,
      laneSize,
      Boolean(mountedCard),
    ),
  };
}
