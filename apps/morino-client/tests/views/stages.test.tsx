import type { HostAction } from "@morino/sdk";
import { test } from "nsh/test";
import {
  type TilingNode,
  collectLeaves,
  findLeaf,
  findLeafContainingPanel,
} from "@/surface/model";
import {
  activatePanel,
  activePanel,
  applyFrameSnapshot,
  executeLayoutAction,
  finalizeClosePanel,
  getActiveStageId,
  getFocusedLeafId,
  getMaximizedLeafId,
  getOpenPanels,
  getStages,
  getTilingRoot,
  getVisibleRoot,
  leafRects,
  openPanel,
  openStagePanel,
  resetFrameForTest,
  retirePanel,
  splitLeaf,
  visiblePanelIds,
} from "@/surface/store";

function assert(cond: boolean, message: string) {
  if (!cond) throw new Error(`Assertion failed: ${message}`);
}

function assertEq<T>(actual: T, expected: T, message: string) {
  if (actual !== expected) {
    throw new Error(`${message}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
  }
}

function act(action: HostAction, message: string) {
  assert(executeLayoutAction(action), message);
}

function leafOrder(root: TilingNode): string[] {
  return collectLeaves(root).map((leaf) => leaf.id);
}

test("maximize leaf tucks siblings and RestoreTucked reveals the tucked pane", () => {
  resetFrameForTest();
  const first = openPanel("test");
  const splitPanel = splitLeaf("leaf-1", "horizontal", "test");
  assert(splitPanel !== null, "split panel created");
  assertEq(getFocusedLeafId(), "leaf-2", "split focuses new leaf");

  act({ type: "ToggleMaximizeLeaf", leaf: "leaf-1" }, "maximize leaf-1");
  assertEq(getMaximizedLeafId(), "leaf-1", "maximized leaf tracked");
  assertEq(getVisibleRoot().type, "leaf", "visible root projects maximized leaf");
  assertEq(getVisibleRoot().type === "leaf" ? getVisibleRoot().id : "", "leaf-1", "visible leaf id");
  assert(collectLeaves(getTilingRoot()).length === 2, "full stage tree keeps tucked leaf");
  const maxRects = leafRects();
  assertEq(maxRects.size, 1, "only maximized leaf has a rect");
  const maxRect = maxRects.get("leaf-1");
  assert(maxRect !== undefined, "maximized rect present");
  assert(maxRect!.width === 1 && maxRect!.height === 1, "maximized leaf fills viewport");
  const visibleMax = visiblePanelIds();
  assert(visibleMax.has(first.id), "maximized leaf active tab visible");
  assert(!visibleMax.has(splitPanel!.id), "tucked leaf panel hidden");
  assertEq(activePanel()?.id, first.id, "maximized leaf becomes active");

  assert(executeLayoutAction({ type: "ToggleMaximizeLeaf", leaf: "leaf-1" }), "toggle restores maximize");
  assertEq(getMaximizedLeafId(), null, "maximize cleared");
  assertEq(collectLeaves(getVisibleRoot()).length, 2, "both leaves visible again");

  act({ type: "ToggleMaximizeLeaf", leaf: "leaf-2" }, "maximize leaf-2");
  assertEq(activePanel()?.id, splitPanel!.id, "maximized sibling active");
  act({ type: "RestoreTucked", resource: first.id }, "restore tucked panel");
  assertEq(getMaximizedLeafId(), null, "RestoreTucked clears maximize");
  assertEq(getFocusedLeafId(), "leaf-1", "RestoreTucked focuses owning leaf");
  assertEq(activePanel()?.id, first.id, "RestoreTucked selects panel tab");
  assert(!executeLayoutAction({ type: "RestoreTucked", resource: "missing" }), "unknown panel rejected");

  resetFrameForTest();
  assert(
    !executeLayoutAction({ type: "ToggleMaximizeLeaf", leaf: "leaf-1" }),
    "single leaf cannot maximize",
  );
  assertEq(getMaximizedLeafId(), null, "single leaf has no maximize");
});

test("split commands operate on active stage tree order and leaf ordering", () => {
  resetFrameForTest();
  openPanel("test");
  splitLeaf("leaf-1", "horizontal", "test");
  splitLeaf("leaf-2", "vertical", "test");
  const root = getTilingRoot();
  assert(root.type === "split", "root is split");
  assertEq(root.id, "split-2", "root split id");
  assert(collectLeaves(root).every((leaf) => leaf.id !== ""), "leaves present");

  act({ type: "ResizeSplit", index: 0, ratio: 0.7 }, "resize root split");
  const resizedRoot = getTilingRoot();
  assert(resizedRoot.type === "split", "root still split after resize");
  assertEq(resizedRoot.type === "split" ? resizedRoot.ratio : 0, 0.7, "root ratio");
  act({ type: "ResizeSplit", index: 1, ratio: 0.2 }, "resize nested split");
  const nested = findLeaf(getTilingRoot(), "leaf-2") !== null;
  assert(nested, "nested leaves intact");
  const rootNode = getTilingRoot();
  assert(rootNode.type === "split" && rootNode.second.type === "split", "nested split shape");
  assertEq(rootNode.type === "split" && rootNode.second.type === "split" ? rootNode.second.ratio : 0, 0.2, "nested ratio");
  assert(!executeLayoutAction({ type: "ResizeSplit", index: 9, ratio: 0.5 }), "unknown index rejected");
  assert(!executeLayoutAction({ type: "FlipSplitAxis", index: 9 }), "unknown flip rejected");
  assert(!executeLayoutAction({ type: "SwapSplitChildren", index: 9 }), "unknown swap rejected");

  act({ type: "ResetSplit", index: 0 }, "reset root split");
  act({ type: "FlipSplitAxis", index: 1 }, "flip nested split");
  const afterFlip = getTilingRoot();
  assert(afterFlip.type === "split" && afterFlip.second.type === "split", "nested split still present");
  assertEq(afterFlip.type === "split" ? afterFlip.ratio : 0, 0.5, "reset kept root at half");
  assertEq(
    afterFlip.type === "split" && afterFlip.second.type === "split" ? afterFlip.second.axis : "",
    "horizontal",
    "vertical flipped to horizontal",
  );

  act({ type: "SwapSplitChildren", index: 1 }, "swap nested children");
  const afterSwap = getTilingRoot();
  assert(afterSwap.type === "split" && afterSwap.second.type === "split", "nested split after swap");
  assertEq(
    afterSwap.type === "split" && afterSwap.second.type === "split" ? afterSwap.second.ratio : 0,
    0.8,
    "swap inverts nested ratio",
  );
  assertEq(
    leafOrder(afterSwap).join(","),
    "leaf-1,leaf-3,leaf-2",
    "swapped nested children order",
  );

  act({ type: "EqualizeSplits" }, "equalize all splits");
  const equalized = getTilingRoot();
  assert(equalized.type === "split" && equalized.second.type === "split", "tree preserved");
  assertEq(equalized.type === "split" ? equalized.ratio : 0, 0.5, "root equalized");
  assertEq(
    equalized.type === "split" && equalized.second.type === "split" ? equalized.second.ratio : 0,
    0.5,
    "nested equalized",
  );

  const stageId = getActiveStageId();
  act(
    { type: "SwapStageLeaves", stage: stageId, first: "leaf-1", second: "leaf-2" },
    "swap stage leaves",
  );
  assertEq(leafOrder(getTilingRoot()).join(","), "leaf-2,leaf-3,leaf-1", "leaf positions swapped");
  assertEq(getFocusedLeafId(), "leaf-1", "swap activates first leaf");
  assert(
    !executeLayoutAction({
      type: "SwapStageLeaves",
      stage: stageId,
      first: "leaf-1",
      second: "missing",
    }),
    "unknown swap leaf rejected",
  );

  act(
    { type: "ReorderSplitLeaf", stage: stageId, source: "leaf-1", target: "leaf-2", after: true },
    "reorder split leaf",
  );
  assertEq(leafOrder(getTilingRoot()).join(","), "leaf-2,leaf-1,leaf-3", "leaf reordered after target");
  assertEq(getFocusedLeafId(), "leaf-1", "reorder focuses source leaf");
  assert(
    !executeLayoutAction({
      type: "ReorderSplitLeaf",
      stage: stageId,
      source: "leaf-1",
      target: "leaf-1",
      after: false,
    }),
    "same leaf reorder rejected",
  );
});

test("stages detach, combine, reorder, and activate across stage roots", () => {
  resetFrameForTest();
  const second = openStagePanel("test");
  assert(second !== null, "stage panel created");
  assertEq(getStages().length, 2, "new stage inserted");
  assertEq(getActiveStageId(), "stage-2", "new stage active");
  assertEq(getFocusedLeafId(), "leaf-2", "new stage leaf focused");
  assertEq(getVisibleRoot().type === "leaf" ? getVisibleRoot().id : "", "leaf-2", "visible root is new stage");
  assertEq(activePanel()?.id, second!.id, "new stage panel active");

  const third = openPanel("test");
  assertEq(getOpenPanels().length, 3, "panel added to active stage");
  assertEq(getStages()[1]!.root.type, "leaf", "stage-2 still single leaf");
  assertEq(findLeaf(getStages()[1]!.root, "leaf-2")?.tabIds.length, 2, "both panels share stage-2 leaf");

  act({ type: "ActivateStage", stage: "stage-1" }, "activate first stage");
  assertEq(getActiveStageId(), "stage-1", "active stage switched");
  assertEq(getFocusedLeafId(), "leaf-1", "first stage focus restored");
  assertEq(activePanel()?.id, "session-1", "first stage active panel");
  assert(visiblePanelIds().has("session-1") && !visiblePanelIds().has(third.id), "only active stage visible");
  assert(!executeLayoutAction({ type: "ActivateStage", stage: "missing" }), "unknown stage rejected");

  act({ type: "FocusStageLeaf", stage: "stage-2", leaf: "leaf-2" }, "focus stage leaf");
  assertEq(getActiveStageId(), "stage-2", "FocusStageLeaf activates stage");
  assertEq(getFocusedLeafId(), "leaf-2", "FocusStageLeaf focuses leaf");
  assert(!executeLayoutAction({ type: "FocusStageLeaf", stage: "stage-2", leaf: "leaf-1" }), "foreign leaf rejected");

  act(
    { type: "CombineIntoSplit", source: third.id, target: second!.id, edge: "right" },
    "combine same-leaf panels into split",
  );
  assertEq(getStages()[1]!.root.type, "split", "combine splits stage-2");
  const combinedLeaves = collectLeaves(getStages()[1]!.root);
  assertEq(combinedLeaves.length, 2, "two leaves after combine");
  assertEq(getFocusedLeafId(), combinedLeaves[1]!.id, "fresh leaf focused");
  assertEq(activePanel()?.id, third.id, "moved panel active");
  const freshLeafId = combinedLeaves[1]!.id;

  act({ type: "DetachLeafToStage", leaf: freshLeafId }, "detach leaf to stage");
  assertEq(getStages().length, 3, "detached leaf becomes stage");
  assertEq(getActiveStageId(), "stage-3", "detached stage active");
  assertEq(getStages()[2]!.root.type === "leaf" ? getStages()[2]!.root.id : "", freshLeafId, "detached root is leaf");
  assertEq(getFocusedLeafId(), freshLeafId, "detached leaf focused");

  act(
    { type: "DetachLeafToStageNear", leaf: "leaf-1", targetStage: "stage-3", after: false },
    "detach standalone stage near target",
  );
  assertEq(
    getStages().map((stage) => stage.id).join(","),
    "stage-2,stage-1,stage-3",
    "standalone stage reordered before target",
  );

  act({ type: "ReorderStages", stage: "stage-3", toIndex: 0 }, "reorder stages");
  assertEq(
    getStages().map((stage) => stage.id).join(","),
    "stage-3,stage-2,stage-1",
    "stage reordered to front",
  );
  assert(!executeLayoutAction({ type: "ReorderStages", stage: "missing", toIndex: 0 }), "unknown reorder rejected");
});

test("CombineIntoSplit moves a panel across stages and collapses the source stage", () => {
  resetFrameForTest();
  const stage2Panel = openStagePanel("test");
  assert(stage2Panel !== null, "stage-2 panel created");
  const movePanel = openStagePanel("test");
  assert(movePanel !== null, "stage-3 panel created");
  assertEq(getStages().length, 3, "three stages open");
  assertEq(getOpenPanels().length, 3, "three panels open");

  act(
    { type: "CombineIntoSplit", source: movePanel!.id, target: "session-1", edge: "right" },
    "cross-stage combine",
  );
  assertEq(getStages().length, 2, "emptied stage collapsed after move");
  assertEq(getActiveStageId(), "stage-1", "target stage active");
  const root = getTilingRoot();
  assert(root.type === "split", "target stage split");
  assertEq(root.type === "split" ? root.axis : "", "horizontal", "edge right splits horizontally");
  assertEq(root.type === "split" ? root.ratio : 0, 0.5, "single-stage horizontal combine divides evenly 50/50");
  const combinedLeaves = collectLeaves(root);
  assertEq(combinedLeaves[0]!.id, "leaf-1", "target leaf stays first");
  assertEq(combinedLeaves[0]!.tabIds.join(","), "session-1", "target leaf keeps only target panel");
  assertEq(combinedLeaves[1]!.tabIds.join(","), movePanel!.id, "source moved into fresh leaf");
  assertEq(activePanel()?.id, movePanel!.id, "moved panel becomes active");
  assertEq(getFocusedLeafId(), combinedLeaves[1]!.id, "fresh leaf focused");
  const movedLeaf = findLeafContainingPanel(root, movePanel!.id);
  assert(movedLeaf !== null && movedLeaf.id !== "leaf-1", "moved panel has its own leaf");
  assert(getOpenPanels().some((p) => p.id === stage2Panel!.id), "other stage panel survives");

  // Combining a 3rd panel horizontally onto the right leaf rebalances to equal thirds.
  act(
    { type: "CombineIntoSplit", source: stage2Panel!.id, target: movePanel!.id, edge: "right" },
    "three-column horizontal combine",
  );
  const root3 = getTilingRoot();
  assert(root3.type === "split", "target stage still split");
  if (root3.type === "split") {
    assert(Math.abs(root3.ratio - 1 / 3) < 1e-3, "outer split rebalanced to 1/3");
    assert(
      root3.second.type === "split" && Math.abs(root3.second.ratio - 0.5) < 1e-5,
      "inner right split balanced 50/50",
    );
  }
});

test("activatePanel, close, snapshot reset, and retirePanel work across stages", () => {
  resetFrameForTest();
  const stagePanel = openStagePanel("test");
  assert(stagePanel !== null, "stage panel created");
  act({ type: "ActivateStage", stage: "stage-1" }, "switch to stage-1");
  activatePanel(stagePanel!.id);
  assertEq(getActiveStageId(), "stage-2", "activatePanel switches stage");
  assertEq(activePanel()?.id, stagePanel!.id, "activatePanel focuses panel");
  assertEq(getFocusedLeafId(), "leaf-2", "activatePanel focuses leaf");

  assert(finalizeClosePanel(stagePanel!.id), "close panel in stage-2");
  assertEq(getOpenPanels().length, 1, "panel removed");
  assertEq(getStages().length, 1, "empty stage removed on close");
  assertEq(getActiveStageId(), "stage-1", "fallback stage active");
  assertEq(activePanel()?.id, "session-1", "fallback panel active");
  assertEq(getFocusedLeafId(), "leaf-1", "fallback leaf focused");
  assert(!finalizeClosePanel("session-1"), "finalizeClosePanel still refuses last panel");

  // Build a multi-stage, maximized state, then snapshot-restore back to one stage.
  openPanel("test");
  splitLeaf("leaf-1", "vertical", "test");
  act({ type: "ToggleMaximizeLeaf", leaf: "leaf-1" }, "maximize before snapshot");
  const snapshot: { root: TilingNode; panels: ReturnType<typeof getOpenPanels>; focusedLeafId: string; activeDrawerId: string } = {
    root: getTilingRoot(),
    panels: getOpenPanels(),
    focusedLeafId: getFocusedLeafId(),
    activeDrawerId: "files-drawer",
  };
  openStagePanel("test");
  applyFrameSnapshot(snapshot);
  assertEq(getStages().length, 1, "snapshot resets stages");
  assertEq(getActiveStageId(), "stage-1", "snapshot resets active stage");
  assertEq(getMaximizedLeafId(), null, "snapshot resets maximize");
  assertEq(JSON.stringify(getTilingRoot()), JSON.stringify(snapshot.root), "snapshot restores tree");
  assertEq(getOpenPanels().length, snapshot.panels.length, "snapshot restores panels");
  const nextAfterSnapshot = openPanel("test");
  assert(!snapshot.panels.some((panel) => panel.id === nextAfterSnapshot.id), "panel sequence reset after snapshot");
  const splitAfterSnapshot = splitLeaf("leaf-1", "horizontal", "test");
  assert(splitAfterSnapshot !== null, "split after snapshot works");
  assertEq(
    new Set(collectLeaves(getTilingRoot()).map((leaf) => leaf.id)).size,
    collectLeaves(getTilingRoot()).length,
    "split after snapshot keeps unique leaf ids",
  );

  // retirePanel force-removes panels including the last one.
  resetFrameForTest();
  const extra = openPanel("test");
  assert(retirePanel(extra.id), "retire removes ordinary panel");
  assert(!getOpenPanels().some((panel) => panel.id === extra.id), "retired panel gone");
  assert(retirePanel("session-1"), "retire removes last panel");
  assertEq(getOpenPanels().length, 0, "last panel retired");
  assertEq(activePanel(), null, "no active panel after last retire");
  assertEq(visiblePanelIds().size, 0, "no visible panels after last retire");
  assertEq(getStages().length, 1, "sole empty stage remains");
  const emptyRoot = getTilingRoot();
  assertEq(emptyRoot.type === "leaf" ? emptyRoot.tabIds.length : -1, 0, "empty stage leaf remains");
  assert(!retirePanel("session-1"), "retire is idempotent");
  const reopened = openPanel("test");
  assert(getOpenPanels().length === 1, "panel can open into empty stage");
  const visibleReopened = getVisibleRoot();
  assert(visibleReopened.type === "leaf" && visibleReopened.activeTabId === reopened.id, "reopened panel visible");
});
