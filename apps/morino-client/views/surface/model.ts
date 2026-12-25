export type { PanelInstance, PanelMountMode } from "@morino/sdk";

export type SplitAxis = "horizontal" | "vertical";

export interface LeafNode {
  type: "leaf";
  id: string;
  tabIds: string[];
  activeTabId: string | null;
}

export interface SplitNode {
  type: "split";
  id: string;
  axis: SplitAxis;
  ratio: number;
  first: TilingNode;
  second: TilingNode;
}

export type TilingNode = LeafNode | SplitNode;

export interface DrawerState {
  open: boolean;
  activeId: string;
  width: number;
}

export interface MainPageOverlayState {
  activePageId: string | null;
}

export interface NormalizedRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

export const MIN_SPLIT_RATIO = 0.1;
export const MAX_SPLIT_RATIO = 0.9;
export const DIVIDER_GAP = 6;
export const MIN_PANE_WIDTH = 320;
export const MIN_PANE_HEIGHT = 180;

/** Clamps a stored binary split ratio into `[0.1, 0.9]` like Rust set_ratio. */
export function clampSplitRatio(ratio: number): number {
  if (!Number.isFinite(ratio)) return 0.5;
  return Math.max(MIN_SPLIT_RATIO, Math.min(MAX_SPLIT_RATIO, ratio));
}

export function findLeaf(root: TilingNode, leafId: string): LeafNode | null {
  if (root.type === "leaf") {
    return root.id === leafId ? root : null;
  }
  return findLeaf(root.first, leafId) ?? findLeaf(root.second, leafId);
}

export function findLeafContainingPanel(root: TilingNode, panelId: string): LeafNode | null {
  if (root.type === "leaf") {
    return root.tabIds.includes(panelId) ? root : null;
  }
  return (
    findLeafContainingPanel(root.first, panelId) ??
    findLeafContainingPanel(root.second, panelId)
  );
}

export function collectLeaves(root: TilingNode): LeafNode[] {
  if (root.type === "leaf") return [root];
  return [...collectLeaves(root.first), ...collectLeaves(root.second)];
}

/** Counts split nodes in pre-order (matches `HostCommand::ResizeSplit` indexes). */
export function countSplits(root: TilingNode): number {
  if (root.type === "leaf") return 0;
  return 1 + countSplits(root.first) + countSplits(root.second);
}

export interface PaneMinSize {
  width: number;
  height: number;
}

export type LeafMinSizeResolver = (leafId: string) => PaneMinSize;

function nodeMinSize(node: TilingNode, axis: SplitAxis, minSizeForLeaf?: LeafMinSizeResolver): number {
  if (node.type === "leaf") {
    const resolved = minSizeForLeaf?.(node.id);
    const fallback = axis === "horizontal" ? MIN_PANE_WIDTH : MIN_PANE_HEIGHT;
    const minimum = axis === "horizontal" ? resolved?.width : resolved?.height;
    return typeof minimum === "number" && Number.isFinite(minimum) && minimum > 0 ? minimum : fallback;
  }
  if (node.axis === axis) {
    return nodeMinSize(node.first, axis, minSizeForLeaf) + DIVIDER_GAP +
      nodeMinSize(node.second, axis, minSizeForLeaf);
  }
  return Math.max(
    nodeMinSize(node.first, axis, minSizeForLeaf),
    nodeMinSize(node.second, axis, minSizeForLeaf),
  );
}

export interface SplitProjection {
  available: number;
  ratio: number;
  minRatio: number;
  maxRatio: number;
}

/** Rust divide_split: clamps the displayed ratio to child minimum sizes without rewriting the stored ratio. */
export function projectSplit(
  node: SplitNode,
  extent: number,
  minSizeForLeaf?: LeafMinSizeResolver,
): SplitProjection {
  const available = Math.max(0, extent - DIVIDER_GAP);
  const firstFloor = Math.max(0, nodeMinSize(node.first, node.axis, minSizeForLeaf));
  const secondFloor = Math.max(0, nodeMinSize(node.second, node.axis, minSizeForLeaf));
  const clamped = Math.max(0.05, Math.min(0.95, Number.isFinite(node.ratio) ? node.ratio : 0.5));
  const raw = available * clamped;
  let firstSpan: number;
  let minRatio = 0.05;
  let maxRatio = 0.95;
  if (available > 0 && firstFloor + secondFloor <= available + 0.01) {
    const maxSpan = Math.max(firstFloor, available - secondFloor);
    firstSpan = Math.max(firstFloor, Math.min(raw, maxSpan));
    minRatio = Math.max(0.05, Math.min(0.95, firstFloor / available));
    maxRatio = Math.max(minRatio, Math.min(0.95, (available - secondFloor) / available));
  } else {
    firstSpan = Math.max(0, Math.min(available, raw));
  }
  const ratio = available > 0
    ? Math.max(0.05, Math.min(0.95, firstSpan / available))
    : clamped;
  return { available, ratio, minRatio, maxRatio };
}

/** Computes normalized `[0, 1]` bounds for every leaf in the tiling tree. */
export function computeLeafRects(
  root: TilingNode,
  viewport?: { width: number; height: number },
  minSizeForLeaf?: LeafMinSizeResolver,
): Map<string, NormalizedRect> {
  const result = new Map<string, NormalizedRect>();
  if (!viewport || viewport.width <= 0 || viewport.height <= 0) {
    function visit(node: TilingNode, rect: NormalizedRect) {
      if (node.type === "leaf") {
        result.set(node.id, rect);
        return;
      }
      const r = clampSplitRatio(node.ratio);
      if (node.axis === "horizontal") {
        const firstWidth = rect.width * r;
        visit(node.first, { left: rect.left, top: rect.top, width: firstWidth, height: rect.height });
        visit(node.second, { left: rect.left + firstWidth, top: rect.top, width: rect.width - firstWidth, height: rect.height });
      } else {
        const firstHeight = rect.height * r;
        visit(node.first, { left: rect.left, top: rect.top, width: rect.width, height: firstHeight });
        visit(node.second, { left: rect.left, top: rect.top + firstHeight, width: rect.width, height: rect.height - firstHeight });
      }
    }
    visit(root, { left: 0, top: 0, width: 1, height: 1 });
    return result;
  }
  function visitPixels(node: TilingNode, rect: { x: number; y: number; width: number; height: number }) {
    if (node.type === "leaf") {
      result.set(node.id, {
        left: rect.x / viewport!.width,
        top: rect.y / viewport!.height,
        width: rect.width / viewport!.width,
        height: rect.height / viewport!.height,
      });
      return;
    }
    const projection = projectSplit(node, node.axis === "horizontal" ? rect.width : rect.height, minSizeForLeaf);
    const firstSpan = projection.available * projection.ratio;
    const secondSpan = Math.max(0, projection.available - firstSpan);
    if (node.axis === "horizontal") {
      visitPixels(node.first, { x: rect.x, y: rect.y, width: firstSpan, height: rect.height });
      visitPixels(node.second, { x: rect.x + firstSpan + DIVIDER_GAP, y: rect.y, width: secondSpan, height: rect.height });
    } else {
      visitPixels(node.first, { x: rect.x, y: rect.y, width: rect.width, height: firstSpan });
      visitPixels(node.second, { x: rect.x, y: rect.y + firstSpan + DIVIDER_GAP, width: rect.width, height: secondSpan });
    }
  }
  visitPixels(root, { x: 0, y: 0, width: viewport.width, height: viewport.height });
  return result;
}

export function addTabToLeaf(
  root: TilingNode,
  leafId: string,
  panelId: string,
  activate = true,
  insertIndex?: number,
): TilingNode {
  if (root.type === "leaf") {
    if (root.id !== leafId) return root;
    const without = root.tabIds.filter((id) => id !== panelId);
    let tabIds: string[];
    if (insertIndex !== undefined && insertIndex >= 0 && insertIndex <= without.length) {
      tabIds = [...without.slice(0, insertIndex), panelId, ...without.slice(insertIndex)];
    } else {
      tabIds = [...without, panelId];
    }
    return {
      ...root,
      tabIds,
      activeTabId: activate ? panelId : (root.activeTabId ?? panelId),
    };
  }
  const first = addTabToLeaf(root.first, leafId, panelId, activate, insertIndex);
  const second = addTabToLeaf(root.second, leafId, panelId, activate, insertIndex);
  if (first === root.first && second === root.second) return root;
  return { ...root, first, second };
}

export function activateTabInLeaf(
  root: TilingNode,
  leafId: string,
  panelId: string,
): TilingNode {
  if (root.type === "leaf") {
    if (root.id !== leafId) return root;
    if (!root.tabIds.includes(panelId) || root.activeTabId === panelId) return root;
    return { ...root, activeTabId: panelId };
  }
  const first = activateTabInLeaf(root.first, leafId, panelId);
  const second = activateTabInLeaf(root.second, leafId, panelId);
  if (first === root.first && second === root.second) return root;
  return { ...root, first, second };
}

export function splitLeafNode(
  root: TilingNode,
  leafId: string,
  axis: SplitAxis,
  newLeafId: string,
  newSplitId: string,
  newTabId?: string,
  placement: "first" | "second" = "second",
  ratio = 0.5,
): TilingNode {
  if (root.type === "leaf") {
    if (root.id !== leafId) return root;
    const sibling: LeafNode = {
      type: "leaf",
      id: newLeafId,
      tabIds: newTabId ? [newTabId] : [],
      activeTabId: newTabId ?? null,
    };
    return {
      type: "split",
      id: newSplitId,
      axis,
      ratio: clampSplitRatio(ratio),
      first: placement === "first" ? sibling : root,
      second: placement === "first" ? root : sibling,
    };
  }
  const first = splitLeafNode(
    root.first,
    leafId,
    axis,
    newLeafId,
    newSplitId,
    newTabId,
    placement,
    ratio,
  );
  const second =
    first === root.first
      ? splitLeafNode(
          root.second,
          leafId,
          axis,
          newLeafId,
          newSplitId,
          newTabId,
          placement,
          ratio,
        )
      : root.second;
  if (first === root.first && second === root.second) return root;
  return { ...root, first, second };
}

export function resizeSplitNode(
  root: TilingNode,
  splitId: string,
  nextRatio: number,
): TilingNode {
  if (root.type === "leaf") return root;
  if (root.id === splitId) {
    const clamped = clampSplitRatio(nextRatio);
    if (clamped === root.ratio) return root;
    return { ...root, ratio: clamped };
  }
  const first = resizeSplitNode(root.first, splitId, nextRatio);
  const second = resizeSplitNode(root.second, splitId, nextRatio);
  if (first === root.first && second === root.second) return root;
  return { ...root, first, second };
}

export interface RemoveTabResult {
  root: TilingNode;
  removedFromLeafId: string | null;
  fallbackActiveId: string | null;
}

function removeFromTree(
  node: TilingNode,
  panelId: string,
): { node: TilingNode | null; removedFromLeafId: string | null; fallbackActiveId: string | null } {
  if (node.type === "leaf") {
    const idx = node.tabIds.indexOf(panelId);
    if (idx === -1) {
      return { node, removedFromLeafId: null, fallbackActiveId: null };
    }
    const nextTabs = node.tabIds.filter((id) => id !== panelId);
    if (nextTabs.length === 0) {
      return { node: null, removedFromLeafId: node.id, fallbackActiveId: null };
    }
    const fallback =
      node.activeTabId === panelId
        ? (nextTabs[idx] ?? nextTabs[nextTabs.length - 1] ?? null)
        : node.activeTabId;
    return {
      node: { ...node, tabIds: nextTabs, activeTabId: fallback },
      removedFromLeafId: node.id,
      fallbackActiveId: fallback,
    };
  }

  const left = removeFromTree(node.first, panelId);
  if (left.removedFromLeafId !== null) {
    if (left.node === null) {
      const survivor = node.second;
      const firstLeaf = collectLeaves(survivor)[0] ?? null;
      return {
        node: survivor,
        removedFromLeafId: left.removedFromLeafId,
        fallbackActiveId: firstLeaf?.activeTabId ?? null,
      };
    }
    return {
      node: { ...node, first: left.node },
      removedFromLeafId: left.removedFromLeafId,
      fallbackActiveId: left.fallbackActiveId,
    };
  }

  const right = removeFromTree(node.second, panelId);
  if (right.removedFromLeafId !== null) {
    if (right.node === null) {
      const survivor = node.first;
      const firstLeaf = collectLeaves(survivor)[0] ?? null;
      return {
        node: survivor,
        removedFromLeafId: right.removedFromLeafId,
        fallbackActiveId: firstLeaf?.activeTabId ?? null,
      };
    }
    return {
      node: { ...node, second: right.node },
      removedFromLeafId: right.removedFromLeafId,
      fallbackActiveId: right.fallbackActiveId,
    };
  }

  return { node, removedFromLeafId: null, fallbackActiveId: null };
}

/**
 * Removes `panelId` from its owning leaf. If that leaf becomes empty inside a
 * `SplitNode`, collapses the parent split into the surviving sibling.
 * If the sole root leaf becomes empty, preserves the empty root leaf.
 */
export function removeTabAndCollapse(root: TilingNode, panelId: string): RemoveTabResult {
  const result = removeFromTree(root, panelId);
  if (result.node === null) {
    return {
      root: {
        type: "leaf",
        id: result.removedFromLeafId ?? (root.type === "leaf" ? root.id : "leaf-1"),
        tabIds: [],
        activeTabId: null,
      },
      removedFromLeafId: result.removedFromLeafId,
      fallbackActiveId: null,
    };
  }
  return {
    root: result.node,
    removedFromLeafId: result.removedFromLeafId,
    fallbackActiveId: result.fallbackActiveId,
  };
}

/**
 * Reorders `panelId` within the same leaf, or moves it to `targetLeafId` and
 * collapses the source leaf if it becomes empty.
 */
export function moveTabInTree(
  root: TilingNode,
  panelId: string,
  targetLeafId: string,
  targetIndex?: number,
): TilingNode {
  const sourceLeaf = findLeafContainingPanel(root, panelId);
  if (!sourceLeaf) return root;
  const targetLeaf = findLeaf(root, targetLeafId);
  if (!targetLeaf) return root;

  if (sourceLeaf.id === targetLeafId) {
    const fromIndex = sourceLeaf.tabIds.indexOf(panelId);
    const without = sourceLeaf.tabIds.filter((id) => id !== panelId);
    let insertIndex = targetIndex;
    if (insertIndex !== undefined && fromIndex >= 0 && fromIndex < insertIndex) {
      insertIndex -= 1;
    }
    const boundedIdx =
      insertIndex === undefined
        ? without.length
        : Math.max(0, Math.min(without.length, insertIndex));
    const reordered = [...without.slice(0, boundedIdx), panelId, ...without.slice(boundedIdx)];
    return replaceLeaf(root, targetLeafId, {
      ...sourceLeaf,
      tabIds: reordered,
      activeTabId: panelId,
    });
  }

  const removed = removeTabAndCollapse(root, panelId);
  if (!findLeaf(removed.root, targetLeafId)) return root;
  return addTabToLeaf(removed.root, targetLeafId, panelId, true, targetIndex);
}

function replaceLeaf(root: TilingNode, leafId: string, nextLeaf: LeafNode): TilingNode {
  if (root.type === "leaf") {
    return root.id === leafId ? nextLeaf : root;
  }
  const first = replaceLeaf(root.first, leafId, nextLeaf);
  const second = replaceLeaf(root.second, leafId, nextLeaf);
  if (first === root.first && second === root.second) return root;
  return { ...root, first, second };
}

/** Returns the tree without `leafId`; a split collapses into its surviving sibling. */
export function withoutLeaf(root: TilingNode, leafId: string): TilingNode | null {
  if (root.type === "leaf") return root.id === leafId ? null : root;
  const first = withoutLeaf(root.first, leafId);
  const second = withoutLeaf(root.second, leafId);
  if (first === root.first && second === root.second) return root;
  if (first === null && second === null) return null;
  if (first === null) return second;
  if (second === null) return first;
  return { ...root, first, second };
}

/** Reassigns the leaf slots in pre-order according to `orderedIds`. */
export function reorderLeaves(root: TilingNode, orderedIds: string[]): TilingNode | null {
  const leaves = collectLeaves(root);
  if (orderedIds.length !== leaves.length) return null;
  const byId = new Map<string, LeafNode>();
  for (const leaf of leaves) byId.set(leaf.id, leaf);
  const seen = new Set<string>();
  const ordered: LeafNode[] = [];
  for (const id of orderedIds) {
    if (seen.has(id)) return null;
    const leaf = byId.get(id);
    if (!leaf) return null;
    seen.add(id);
    ordered.push(leaf);
  }
  let cursor = 0;
  function assign(node: TilingNode): TilingNode {
    if (node.type === "leaf") return ordered[cursor++] ?? node;
    return { ...node, first: assign(node.first), second: assign(node.second) };
  }
  return assign(root);
}

/** Swaps two leaf positions, preserving leaf identity and tabs; sibling swaps invert the ratio. */
export function swapLeaves(
  root: TilingNode,
  firstLeafId: string,
  secondLeafId: string,
): TilingNode | null {
  if (firstLeafId === secondLeafId) return null;
  const firstLeaf = findLeaf(root, firstLeafId);
  const secondLeaf = findLeaf(root, secondLeafId);
  if (!firstLeaf || !secondLeaf) return null;
  function swap(node: TilingNode): TilingNode {
    if (node.type === "leaf") {
      if (node.id === firstLeafId) return secondLeaf!;
      if (node.id === secondLeafId) return firstLeaf!;
      return node;
    }
    const siblingSwap =
      node.first.type === "leaf" &&
      node.second.type === "leaf" &&
      ((node.first.id === firstLeafId && node.second.id === secondLeafId) ||
        (node.first.id === secondLeafId && node.second.id === firstLeafId));
    const first = swap(node.first);
    const second = swap(node.second);
    const ratio = siblingSwap ? clampSplitRatio(1 - node.ratio) : node.ratio;
    if (first === node.first && second === node.second && ratio === node.ratio) return node;
    return { ...node, ratio, first, second };
  }
  return swap(root);
}

/** Resizes the `index`-th split in pre-order; returns `null` when no split has that index. */
export function resizeSplitAt(
  root: TilingNode,
  index: number,
  nextRatio: number,
): TilingNode | null {
  let seen = 0;
  function visit(node: TilingNode): TilingNode | null {
    if (node.type === "leaf") return null;
    if (seen === index) {
      const ratio = clampSplitRatio(nextRatio);
      return ratio === node.ratio ? node : { ...node, ratio };
    }
    seen += 1;
    const first = visit(node.first);
    if (first !== null) return { ...node, first };
    const second = visit(node.second);
    if (second !== null) return { ...node, second };
    return null;
  }
  return visit(root);
}

/** Toggles the axis of the `index`-th split in pre-order. */
export function flipSplitAxisAt(root: TilingNode, index: number): TilingNode | null {
  let seen = 0;
  function visit(node: TilingNode): TilingNode | null {
    if (node.type === "leaf") return null;
    if (seen === index) {
      return {
        ...node,
        axis: node.axis === "horizontal" ? "vertical" : "horizontal",
      };
    }
    seen += 1;
    const first = visit(node.first);
    if (first !== null) return { ...node, first };
    const second = visit(node.second);
    if (second !== null) return { ...node, second };
    return null;
  }
  return visit(root);
}

/** Swaps both children of the `index`-th split and inverts its ratio. */
export function swapSplitChildrenAt(root: TilingNode, index: number): TilingNode | null {
  let seen = 0;
  function visit(node: TilingNode): TilingNode | null {
    if (node.type === "leaf") return null;
    if (seen === index) {
      return {
        ...node,
        ratio: clampSplitRatio(1 - node.ratio),
        first: node.second,
        second: node.first,
      };
    }
    seen += 1;
    const first = visit(node.first);
    if (first !== null) return { ...node, first };
    const second = visit(node.second);
    if (second !== null) return { ...node, second };
    return null;
  }
  return visit(root);
}

/** Resets every split ratio in the tree to `0.5`. */
export function equalizeSplitRatios(root: TilingNode): TilingNode {
  if (root.type === "leaf") return root;
  const first = equalizeSplitRatios(root.first);
  const second = equalizeSplitRatios(root.second);
  if (root.ratio === 0.5 && first === root.first && second === root.second) return root;
  return { ...root, ratio: 0.5, first, second };
}

function axisSpanWeight(node: TilingNode, axis: SplitAxis): number {
  if (node.type === "leaf") return 1;
  if (node.axis === axis) {
    return axisSpanWeight(node.first, axis) + axisSpanWeight(node.second, axis);
  }
  return Math.max(axisSpanWeight(node.first, axis), axisSpanWeight(node.second, axis));
}

/** Rebalances split ratios proportionally to subtree leaf span along each split axis. */
export function rebalanceTilingRatios(root: TilingNode): TilingNode {
  if (root.type === "leaf") return root;
  const first = rebalanceTilingRatios(root.first);
  const second = rebalanceTilingRatios(root.second);
  const w1 = axisSpanWeight(first, root.axis);
  const w2 = axisSpanWeight(second, root.axis);
  const ratio = Math.max(0.1, Math.min(0.9, w1 / (w1 + w2)));
  if (Math.abs(root.ratio - ratio) < 1e-6 && first === root.first && second === root.second) return root;
  return { ...root, ratio, first, second };
}

/**
 * Picks the best leaf and rotated axis for appending a pane into a split group:
 * largest splittable leaf (preferring active leaf on ties, then last leaf),
 * splitting horizontally when `width >= height * 1.15` and vertically otherwise.
 */
export function chooseAutoTileSplit(
  root: TilingNode,
  activeLeafId: string,
  laneSize: { width: number; height: number },
  minSizeForLeaf?: LeafMinSizeResolver,
): { leafId: string; axis: SplitAxis } {
  const leaves = collectLeaves(root);
  const width = laneSize.width > 0 ? laneSize.width : 1200;
  const height = laneSize.height > 0 ? laneSize.height : 800;
  const rects = computeLeafRects(root, { width, height }, minSizeForLeaf);
  const candidates = leaves.map((leaf) => {
    const r = rects.get(leaf.id);
    const w = Math.max(0, (r?.width ?? 1) * width);
    const h = Math.max(0, (r?.height ?? 1) * height);
    const min = minSizeForLeaf?.(leaf.id);
    const minW = min?.width ?? MIN_PANE_WIDTH;
    const minH = min?.height ?? MIN_PANE_HEIGHT;
    const canH = w >= 2 * minW + DIVIDER_GAP - 0.5;
    const canV = h >= 2 * minH + DIVIDER_GAP - 0.5;
    return { leafId: leaf.id, w, h, area: w * h, canH, canV, splittable: canH || canV };
  });
  const hasSplittable = candidates.some((c) => c.splittable);
  const pool = candidates.filter((c) => !hasSplittable || c.splittable);
  const maxArea = pool.reduce((acc, c) => Math.max(acc, c.area), 0);
  const tied = pool.filter((c) => c.area >= maxArea * 0.98);
  const chosen = tied.find((c) => c.leafId === activeLeafId) ?? tied[tied.length - 1] ?? candidates[0]!;
  const axis: SplitAxis =
    chosen.canH && !chosen.canV
      ? "horizontal"
      : chosen.canV && !chosen.canH
        ? "vertical"
        : chosen.w >= chosen.h * 1.15
          ? "horizontal"
          : "vertical";
  return { leafId: chosen.leafId, axis };
}
