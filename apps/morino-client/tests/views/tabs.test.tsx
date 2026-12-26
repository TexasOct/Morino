import { definePlugin } from "@morino/sdk";
import { View } from "nsh";
import { open, test } from "nsh/test";
import { requestCloseLeaf, requestClosePanel } from "@/surface/close/custody";
import { findLeaf, collectLeaves, moveTabInTree, type TilingNode } from "@/surface/model";
import {
  activePanel,
  getFocusedLeafId,
  getOpenPanels,
  getStages,
  getTilingRoot,
  getVisibleRoot,
  moveTab,
  openPanel,
  resetFrameForTest,
  setFrameViewportMetrics,
  splitEmptyLeaf,
  splitLeaf,
  visiblePanelIds,
} from "@/surface/store";
import { getHostContext } from "@/host/context";
import { installBuiltinPlugins } from "@/plugins/catalog";
import { registerPlugin, unregisterPlugin } from "@/plugins/registry";

function assert(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

function assertEq<T>(actual: T, expected: T, message: string) {
  if (actual !== expected) {
    throw new Error(`${message}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
  }
}

function setup() {
  installBuiltinPlugins();
  resetFrameForTest();
  const plugin = definePlugin({
    id: "tabs-test",
    name: "Tabs test",
    panels: [
      { kind: "tab-a", title: "A", icon: "dots", slot: "tiling", mountMode: "inline", render: () => <View /> },
      { kind: "tab-b", title: "B", icon: "dots", slot: "tiling", mountMode: "inline", render: () => <View /> },
      { kind: "tab-c", title: "C", icon: "dots", slot: "tiling", mountMode: "inline", render: () => <View /> },
    ],
  });
  registerPlugin(plugin);
  return () => {
    setFrameViewportMetrics(null);
    unregisterPlugin("tabs-test");
    resetFrameForTest();
  };
}

test("ActivePane appends and selects tabs, and an exact resource key focuses instead of duplicating", () => {
  const stop = setup();
  try {
    const a = openPanel("tab-a", null, "leaf-1", "tab:a");
    const b = openPanel("tab-b", null, "leaf-1", "tab:b");
    let leaf = findLeaf(getTilingRoot(), "leaf-1")!;
    assertEq(leaf.tabIds.join(","), `session-1,${a.id},${b.id}`, "tabs append in open order");
    assertEq(leaf.activeTabId, b.id, "new tab becomes selected");
    const again = openPanel("tab-a", null, "leaf-1", "tab:a");
    assertEq(again.id, a.id, "exact resource reuses the same instance");
    assertEq(getOpenPanels().length, 3, "no duplicate instance created");
    assertEq(activePanel()?.id, a.id, "reused tab becomes selected");
    leaf = findLeaf(getTilingRoot(), "leaf-1")!;
    assertEq(leaf.tabIds.join(","), `session-1,${a.id},${b.id}`, "selection does not reorder tabs");
  } finally { stop(); }
});

test("same-leaf tab reorder adjusts a pre-removal drop index", () => {
  const root: TilingNode = {
    type: "leaf",
    id: "leaf-1",
    tabIds: ["a", "b", "c"],
    activeTabId: "a",
  };
  const moved = moveTabInTree(root, "a", "leaf-1", 2);
  assert(moved.type === "leaf" && moved.tabIds.join(",") === "b,a,c", "same-leaf index was not adjusted");
});

test("closing active tabs picks right neighbor else last, and moving preserves source fallback", async () => {
  const stop = setup();
  try {
    const a = openPanel("tab-a", null, "leaf-1", "tab:a");
    const b = openPanel("tab-b", null, "leaf-1", "tab:b");
    const c = openPanel("tab-c", null, "leaf-1", "tab:c");
    const { actions } = getHostContext();
    const activate = async (id: string) => {
      await actions.dispatch({ type: "FocusPanel", resource: id });
    };
    await activate(b.id);
    assertEq(await requestClosePanel(b.id), true, "close middle tab");
    assertEq(findLeaf(getTilingRoot(), "leaf-1")!.activeTabId, c.id, "right neighbor selected");
    await activate(c.id);
    assertEq(await requestClosePanel(c.id), true, "close last selected tab");
    assertEq(findLeaf(getTilingRoot(), "leaf-1")!.activeTabId, a.id, "last remaining previous tab selected");
    await activate(a.id);
    assertEq(await requestClosePanel("session-1"), true, "close inactive tab");
    assertEq(findLeaf(getTilingRoot(), "leaf-1")!.activeTabId, a.id, "inactive close preserves selection");

    const d = openPanel("tab-b", null, "leaf-1", "tab:d");
    await activate(a.id);
    assert(splitEmptyLeaf("leaf-1", "horizontal"), "split creates empty sibling");
    const sourceLeafId = "leaf-1";
    const targetLeafId = getFocusedLeafId();
    assert(targetLeafId !== sourceLeafId, "fresh leaf is focused");
    moveTab(d.id, targetLeafId);
    assertEq(findLeaf(getTilingRoot(), sourceLeafId)!.activeTabId, a.id, "unselected moved tab leaves source selection unchanged");
    await activate(d.id);
    moveTab(d.id, sourceLeafId);
    assertEq(findLeaf(getTilingRoot(), targetLeafId), null, "emptied source leaf collapses after its last tab moves");
  } finally { stop(); }
});

test("SplitLeaf leaves a fresh empty focused leaf and menu placement opens into it", async () => {
  const stop = setup();
  try {
    const { actions } = getHostContext();
    assert(await actions.dispatch({ type: "SplitLeaf", leaf: "leaf-1", axis: "horizontal" }), "split accepted");
    const root = getTilingRoot();
    assert(root.type === "split", "split tree created");
    const fresh = getFocusedLeafId();
    assertEq(findLeaf(root, fresh)!.tabIds.length, 0, "fresh leaf starts empty");
    assertEq(activePanel(), null, "empty focused leaf has no active panel");
    const opened = await actions.dispatch({ type: "OpenPanel", kind: "tab-a", placement: { leaf: fresh } });
    assert(opened, "open into placeholder leaf accepted");
    const panel = activePanel()!;
    assert(panel && findLeaf(getTilingRoot(), fresh)!.tabIds.includes(panel.id), "menu placement fills the target leaf");
    assertEq(findLeaf(root, "leaf-1")!.activeTabId, "session-1", "original leaf selection unchanged");
  } finally { stop(); }
});

test("ReuseOrActive means active placement, not kind dedupe; exact resources still reuse", async () => {
  const stop = setup();
  try {
    const { actions } = getHostContext();
    assert(await actions.dispatch({ type: "OpenPanel", kind: "tab-a", placement: "reuseOrActive" }), "first opens");
    assert(await actions.dispatch({ type: "OpenPanel", kind: "tab-a", placement: "reuseOrActive" }), "second opens");
    assertEq(getOpenPanels().filter((panel) => panel.kind === "tab-a").length, 2, "different tabs are not merged by kind");
    assert(await actions.dispatch({ type: "OpenPanel", kind: "tab-b", resource: "tab:exact", placement: "reuseOrActive" }), "exact opens");
    assert(await actions.dispatch({ type: "OpenPanel", kind: "tab-b", resource: "tab:exact", placement: "reuseOrActive" }), "exact reuses");
    assertEq(getOpenPanels().filter((panel) => panel.resourceKey === "tab:exact").length, 1, "same ResourceKey not duplicated");
  } finally { stop(); }
});

test("closing an empty leaf collapses it and returns focus to the sibling", async () => {
  const stop = setup();
  try {
    const panel = openPanel("tab-a", null, "leaf-1", "tab:a");
    assert(splitEmptyLeaf("leaf-1", "horizontal"), "empty split created");
    const emptyLeaf = getFocusedLeafId();
    assertEq(await requestCloseLeaf(emptyLeaf), true, "closing an empty leaf succeeds");
    assertEq(collectLeaves(getTilingRoot()).length, 1, "empty leaf collapses");
    assertEq(activePanel()?.id, panel.id, "focus returns to the sibling tab");
  } finally { stop(); }
});

test("placement hints follow Rust AppendToStage, NewStage and Companion rules", async () => {
  const stop = setup();
  try {
    const { actions } = getHostContext();
    assert(await actions.dispatch({ type: "OpenPanel", kind: "tab-a", placement: "appendToStage" }), "append splits non-empty active pane");
    assertEq(collectLeaves(getTilingRoot()).length, 2, "first append creates a sibling leaf");
    assert(await actions.dispatch({ type: "OpenPanel", kind: "tab-b", placement: "appendToStage" }), "append splits active leaf");
    assertEq(collectLeaves(getTilingRoot()).length, 3, "second append nests another split");
    assertEq(activePanel()?.kind, "tab-b", "newly opened tab is active");
    assert(await actions.dispatch({ type: "OpenPanel", kind: "tab-c", placement: "newStage" }), "newStage opens");
    assertEq(getStages().length, 2, "new stage is a separate stage group");
    assertEq(collectLeaves(getTilingRoot()).length, 1, "new stage contains one leaf");
  } finally { stop(); }
});

test("narrow viewport folds to the active leaf and restores all leaves when wide", async () => {
  const stop = setup();
  try {
    openPanel("tab-a", null, "leaf-1", "tab:a");
    openPanel("tab-b", null, "leaf-1", "tab:b");
    assert(splitEmptyLeaf("leaf-1", "horizontal"), "vertical split");
    assertEq(collectLeaves(getTilingRoot()).length, 2, "two leaves in model");
    assert(await getHostContext().actions.dispatch({ type: "FocusPanel", resource: "session-1" }), "focus original leaf");
    setFrameViewportMetrics(() => ({ width: 500, height: 600 }));
    const folded = getVisibleRoot();
    assert(folded.type === "leaf", "narrow viewport projects one leaf");
    assertEq(folded.id, getFocusedLeafId(), "projected leaf is the active leaf");
    assertEq(visiblePanelIds().size, 1, "only the active leaf panel is visible");
    setFrameViewportMetrics(() => ({ width: 1200, height: 600 }));
    assertEq(collectLeaves(getVisibleRoot()).length, 2, "wide viewport shows full tiling tree");
  } finally { stop(); }
});

test("inline tab editor replaces the draggable tab and exposes top-strip context menu", async () => {
  const app = await open("./fixtures/TabsHarness.tsx", {
    width: 900,
    height: 600,
    platform: "macos",
  });
  await app.waitFor("id:tab-inline-rename");
  await app.waitFor("id:inline-editor-body");
  assertEq(app.count("id:pane-tab"), 0, "static draggable tab remained while inline editor was active");
  await app.rightClick("id:top-tab-standalone");
  await app.waitFor("id:top-tab-menu-custom");
});
