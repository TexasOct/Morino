import {
  type LeafNode,
  type SplitAxis,
  type TilingNode,
  addTabToLeaf,
  activateTabInLeaf,
  collectLeaves,
  findLeaf,
  findLeafContainingPanel,
  removeTabAndCollapse,
  reorderLeaves,
  resizeSplitNode,
  splitLeafNode,
  swapLeaves,
  withoutLeaf,
} from "@/surface/model";

export type StageSplitEdge = "left" | "right" | "top" | "bottom";

export interface StageSummary {
  id: string;
  root: TilingNode;
}

export interface StageState extends StageSummary {
  activeLeafId: string;
  maximizedLeafId: string | null;
}

export interface StageLookup {
  stage: StageState;
  index: number;
}

export interface LeafStageLookup extends StageLookup {
  leaf: LeafNode;
}

export interface StageFocusResult {
  stages: StageState[];
  stageId: string;
  leafId: string;
}

export interface RemovePanelResult {
  stages: StageState[];
  removedFromLeafId: string | null;
  fallbackActiveId: string | null;
  stageRemovedId: string | null;
  removedStageIndex: number | null;
}

export interface CombineOptions {
  sourcePanelId: string;
  targetPanelId: string;
  edge: StageSplitEdge;
  newLeafId: string;
  newSplitId: string;
}

export interface StageOrderResult {
  stages: StageState[];
  moved: boolean;
}

export function createStage(
  id: string,
  root: TilingNode,
  activeLeafId?: string,
  maximizedLeafId: string | null = null,
): StageState {
  const leaves = collectLeaves(root);
  const active =
    activeLeafId && leaves.some((leaf) => leaf.id === activeLeafId)
      ? activeLeafId
      : (leaves[0]?.id ?? "leaf-1");
  return { id, root, activeLeafId: active, maximizedLeafId };
}

export function getStageVisibleRoot(stage: StageState): TilingNode {
  if (stage.maximizedLeafId) {
    const leaf = findLeaf(stage.root, stage.maximizedLeafId);
    if (leaf) return leaf;
  }
  return stage.root;
}

export function getStageLeafCount(stage: StageState): number {
  return collectLeaves(stage.root).length;
}

export function findStageById(stages: StageState[], stageId: string): StageLookup | null {
  const index = stages.findIndex((stage) => stage.id === stageId);
  if (index === -1) return null;
  return { stage: stages[index]!, index };
}

export function findStageForLeaf(stages: StageState[], leafId: string): LeafStageLookup | null {
  for (let index = 0; index < stages.length; index += 1) {
    const stage = stages[index]!;
    const leaf = findLeaf(stage.root, leafId);
    if (leaf) return { stage, index, leaf };
  }
  return null;
}

export function findStageForPanel(stages: StageState[], panelId: string): LeafStageLookup | null {
  for (let index = 0; index < stages.length; index += 1) {
    const stage = stages[index]!;
    const leaf = findLeafContainingPanel(stage.root, panelId);
    if (leaf) return { stage, index, leaf };
  }
  return null;
}

function replaceStageAt(stages: StageState[], index: number, stage: StageState): StageState[] {
  return stages.map((entry, entryIndex) => (entryIndex === index ? stage : entry));
}

function clearInvalidMaximize(stage: StageState): string | null {
  const max = stage.maximizedLeafId;
  if (!max) return null;
  const leaves = collectLeaves(stage.root);
  if (leaves.length <= 1) return null;
  return leaves.some((leaf) => leaf.id === max) ? max : null;
}

export function toggleMaximizeLeaf(
  stages: StageState[],
  leafId: string,
): StageFocusResult | null {
  const found = findStageForLeaf(stages, leafId);
  if (!found) return null;
  const { stage, index } = found;
  if (stage.maximizedLeafId === leafId) {
    const nextStage: StageState = { ...stage, maximizedLeafId: null };
    return {
      stages: replaceStageAt(stages, index, nextStage),
      stageId: stage.id,
      leafId: stage.activeLeafId,
    };
  }
  if (getStageLeafCount(stage) <= 1) return null;
  const nextStage: StageState = {
    ...stage,
    activeLeafId: leafId,
    maximizedLeafId: leafId,
  };
  return {
    stages: replaceStageAt(stages, index, nextStage),
    stageId: stage.id,
    leafId,
  };
}

export function restoreTucked(stages: StageState[], panelId: string): StageFocusResult | null {
  const found = findStageForPanel(stages, panelId);
  if (!found) return null;
  const { stage, index, leaf } = found;
  const nextStage: StageState = {
    ...stage,
    root: activateTabInLeaf(stage.root, leaf!.id, panelId),
    activeLeafId: leaf!.id,
    maximizedLeafId: null,
  };
  return {
    stages: replaceStageAt(stages, index, nextStage),
    stageId: stage.id,
    leafId: leaf!.id,
  };
}

export function focusStageLeaf(
  stages: StageState[],
  stageId: string,
  leafId: string,
): StageFocusResult | null {
  const found = findStageById(stages, stageId);
  if (!found) return null;
  const { stage, index } = found;
  if (!findLeaf(stage.root, leafId)) return null;
  const nextStage: StageState = {
    ...stage,
    activeLeafId: leafId,
    maximizedLeafId:
      stage.maximizedLeafId && stage.maximizedLeafId !== leafId
        ? null
        : stage.maximizedLeafId,
  };
  return {
    stages: replaceStageAt(stages, index, nextStage),
    stageId: stage.id,
    leafId,
  };
}

export function combineIntoSplit(
  stages: StageState[],
  options: CombineOptions,
): StageFocusResult | null {
  const { sourcePanelId, targetPanelId, edge, newLeafId, newSplitId } = options;
  const source = findStageForPanel(stages, sourcePanelId);
  const target = findStageForPanel(stages, targetPanelId);
  if (!source || !target) return null;
  if (sourcePanelId === targetPanelId) {
    return {
      stages,
      stageId: target.stage.id,
      leafId: target.leaf!.id,
    };
  }

  const sameLeaf = source.stage.id === target.stage.id && source.leaf!.id === target.leaf!.id;
  const horizontal = edge === "left" || edge === "right";
  const axis: SplitAxis = horizontal ? "horizontal" : "vertical";
  const placement = edge === "left" || edge === "top" ? "first" : "second";
  const ratio = horizontal && !sameLeaf && getStageLeafCount(target.stage) === 1 ? 0.44 : 0.5;

  const targetStageIndex = target.index;
  const splitRoot = splitLeafNode(
    target.stage.root,
    target.leaf!.id,
    axis,
    newLeafId,
    newSplitId,
    undefined,
    placement,
    ratio,
  );
  const splitStage: StageState = {
    ...target.stage,
    root: splitRoot,
    activeLeafId: newLeafId,
    maximizedLeafId: null,
  };
  let nextStages = replaceStageAt(stages, targetStageIndex, splitStage);

  const currentSource = findStageForPanel(nextStages, sourcePanelId);
  if (!currentSource) return null;
  const removed = removeTabAndCollapse(currentSource.stage.root, sourcePanelId);
  const sourceRoot = removed.root;
  if (sourceRoot.type === "leaf" && sourceRoot.tabIds.length === 0) {
    if (nextStages.length > 1) {
      nextStages = nextStages.filter((stage) => stage.id !== currentSource.stage.id);
    } else {
      const emptyStage: StageState = {
        ...currentSource.stage,
        root: sourceRoot,
        activeLeafId: sourceRoot.id,
        maximizedLeafId: null,
      };
      nextStages = replaceStageAt(nextStages, currentSource.index, emptyStage);
    }
  } else {
    const remainingLeaves = collectLeaves(sourceRoot);
    const activeLeafId = remainingLeaves.some(
      (leaf) => leaf.id === currentSource.stage.activeLeafId,
    )
      ? currentSource.stage.activeLeafId
      : (remainingLeaves[0]?.id ?? currentSource.stage.activeLeafId);
    const maximizedLeafId = clearInvalidMaximize({
      ...currentSource.stage,
      root: sourceRoot,
    });
    const sourceStage: StageState = {
      ...currentSource.stage,
      root: sourceRoot,
      activeLeafId,
      maximizedLeafId,
    };
    nextStages = replaceStageAt(nextStages, currentSource.index, sourceStage);
  }

  const finalTargetIndex = nextStages.findIndex((stage) => stage.id === target.stage.id);
  if (finalTargetIndex === -1) return null;
  const finalTarget = nextStages[finalTargetIndex]!;
  if (!findLeaf(finalTarget.root, newLeafId)) return null;
  const finalStage: StageState = {
    ...finalTarget,
    root: addTabToLeaf(finalTarget.root, newLeafId, sourcePanelId, true),
    activeLeafId: newLeafId,
    maximizedLeafId: null,
  };
  nextStages = replaceStageAt(nextStages, finalTargetIndex, finalStage);
  return { stages: nextStages, stageId: finalStage.id, leafId: newLeafId };
}

export function detachLeafToStage(
  stages: StageState[],
  leafId: string,
  newStageId: string,
): StageFocusResult | null {
  const found = findStageForLeaf(stages, leafId);
  if (!found) return null;
  const { stage, index, leaf } = found;
  if (getStageLeafCount(stage) <= 1) {
    return { stages, stageId: stage.id, leafId };
  }
  const remainingRoot = withoutLeaf(stage.root, leafId);
  if (!remainingRoot) return null;
  const remainingLeaves = collectLeaves(remainingRoot);
  const activeLeafId = remainingLeaves.some((entry) => entry.id === stage.activeLeafId)
    ? stage.activeLeafId
    : (remainingLeaves[0]?.id ?? stage.activeLeafId);
  const maximizedLeafId =
    stage.maximizedLeafId && stage.maximizedLeafId !== leafId
      ? clearInvalidMaximize({ ...stage, root: remainingRoot })
      : null;
  const nextStage: StageState = {
    ...stage,
    root: remainingRoot,
    activeLeafId,
    maximizedLeafId,
  };
  const detached: StageState = {
    id: newStageId,
    root: leaf!,
    activeLeafId: leafId,
    maximizedLeafId: null,
  };
  const nextStages = [
    ...stages.slice(0, index),
    nextStage,
    detached,
    ...stages.slice(index + 1),
  ];
  return { stages: nextStages, stageId: newStageId, leafId };
}

export function detachLeafToStageNear(
  stages: StageState[],
  leafId: string,
  targetStageId: string,
  after: boolean,
  newStageId: string,
): StageFocusResult | null {
  const detached = detachLeafToStage(stages, leafId, newStageId);
  if (!detached) return null;
  const newIndex = detached.stages.findIndex((stage) => stage.id === detached.stageId);
  if (newIndex === -1) return detached;
  const entry = detached.stages[newIndex]!;
  let rest = [
    ...detached.stages.slice(0, newIndex),
    ...detached.stages.slice(newIndex + 1),
  ];
  const targetIndex = rest.findIndex((stage) => stage.id === targetStageId);
  const insert =
    targetIndex === -1
      ? Math.min(newIndex, rest.length)
      : Math.min(targetIndex + (after ? 1 : 0), rest.length);
  rest = [...rest.slice(0, insert), entry, ...rest.slice(insert)];
  return { ...detached, stages: rest };
}

export function reorderStages(
  stages: StageState[],
  stageId: string,
  toIndex: number,
): StageOrderResult | null {
  const index = stages.findIndex((stage) => stage.id === stageId);
  if (index === -1) return null;
  const length = stages.length;
  const target = Number.isFinite(toIndex)
    ? Math.min(Math.max(0, Math.trunc(toIndex)), length)
    : index;
  const adjusted = Math.min(index < target ? target - 1 : target, length - 1);
  if (adjusted === index) return { stages, moved: false };
  const entry = stages[index]!;
  const rest = [...stages.slice(0, index), ...stages.slice(index + 1)];
  return {
    stages: [...rest.slice(0, adjusted), entry, ...rest.slice(adjusted)],
    moved: true,
  };
}

export function swapStageLeaves(
  stages: StageState[],
  stageId: string,
  firstLeafId: string,
  secondLeafId: string,
): StageFocusResult | null {
  const found = findStageById(stages, stageId);
  if (!found) return null;
  const { stage, index } = found;
  if (firstLeafId === secondLeafId) return null;
  const root = swapLeaves(stage.root, firstLeafId, secondLeafId);
  if (!root) return null;
  const nextStage: StageState = {
    ...stage,
    root,
    activeLeafId: firstLeafId,
    maximizedLeafId: null,
  };
  return {
    stages: replaceStageAt(stages, index, nextStage),
    stageId: stage.id,
    leafId: firstLeafId,
  };
}

export function reorderSplitLeaf(
  stages: StageState[],
  stageId: string,
  sourceLeafId: string,
  targetLeafId: string,
  after: boolean,
): StageFocusResult | null {
  const found = findStageById(stages, stageId);
  if (!found) return null;
  const { stage, index } = found;
  if (sourceLeafId === targetLeafId) return null;
  if (!findLeaf(stage.root, sourceLeafId) || !findLeaf(stage.root, targetLeafId)) {
    return null;
  }
  const order = collectLeaves(stage.root)
    .map((leaf) => leaf.id)
    .filter((id) => id !== sourceLeafId);
  const targetIndex = order.indexOf(targetLeafId);
  if (targetIndex === -1) return null;
  order.splice(targetIndex + (after ? 1 : 0), 0, sourceLeafId);
  const root = reorderLeaves(stage.root, order);
  if (!root) return null;
  const nextStage: StageState = {
    ...stage,
    root,
    activeLeafId: sourceLeafId,
    maximizedLeafId: null,
  };
  return {
    stages: replaceStageAt(stages, index, nextStage),
    stageId: stage.id,
    leafId: sourceLeafId,
  };
}

export function removePanelFromStages(
  stages: StageState[],
  panelId: string,
): RemovePanelResult {
  const found = findStageForPanel(stages, panelId);
  if (!found) {
    return {
      stages,
      removedFromLeafId: null,
      fallbackActiveId: null,
      stageRemovedId: null,
      removedStageIndex: null,
    };
  }
  const { stage, index, leaf } = found;
  const removed = removeTabAndCollapse(stage.root, panelId);
  const root = removed.root;
  if (root.type === "leaf" && root.tabIds.length === 0) {
    if (stages.length > 1) {
      return {
        stages: stages.filter((_, stageIndex) => stageIndex !== index),
        removedFromLeafId: removed.removedFromLeafId,
        fallbackActiveId: null,
        stageRemovedId: stage.id,
        removedStageIndex: index,
      };
    }
    const emptyStage: StageState = {
      ...stage,
      root,
      activeLeafId: root.id,
      maximizedLeafId: null,
    };
    return {
      stages: replaceStageAt(stages, index, emptyStage),
      removedFromLeafId: removed.removedFromLeafId ?? leaf!.id,
      fallbackActiveId: null,
      stageRemovedId: null,
      removedStageIndex: null,
    };
  }
  const remainingLeaves = collectLeaves(root);
  const activeLeafId = remainingLeaves.some((entry) => entry.id === stage.activeLeafId)
    ? stage.activeLeafId
    : (remainingLeaves[0]?.id ?? stage.activeLeafId);
  const maximizedLeafId = clearInvalidMaximize({ ...stage, root });
  const nextStage: StageState = {
    ...stage,
    root,
    activeLeafId,
    maximizedLeafId,
  };
  return {
    stages: replaceStageAt(stages, index, nextStage),
    removedFromLeafId: removed.removedFromLeafId,
    fallbackActiveId: removed.fallbackActiveId,
    stageRemovedId: null,
    removedStageIndex: null,
  };
}

export function resizeStageSplitNode(
  stage: StageState,
  splitId: string,
  ratio: number,
): StageState {
  return { ...stage, root: resizeSplitNode(stage.root, splitId, ratio) };
}
