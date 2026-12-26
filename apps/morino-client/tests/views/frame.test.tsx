import { Text, View } from "nsh";
import { open, test } from "nsh/test";
import {
  cancelClosePanel,
  confirmClosePanel,
  getPendingClose,
  requestClosePanel,
} from "@/surface/close/custody";
import {
  cancelTabDrag,
  commitTabDrop,
  computeDropZone,
  startTabDrag,
  updateTabDragTarget,
} from "@/surface/drag/coordinator";
import {
  type LayoutStorageAdapter,
  deserializeWorkspaceLayout,
  restoreWorkspaceLayout,
  saveWorkspaceLayout,
  serializeWorkspaceLayout,
} from "./fixtures/layoutPersistence";
import {
  type TilingNode,
  clampSplitRatio,
  collectLeaves,
  computeLeafRects,
  findLeaf,
  findLeafContainingPanel,
  moveTabInTree,
  removeTabAndCollapse,
  resizeSplitNode,
  splitLeafNode,
} from "@/surface/model";
import {
  getLastOcclusionState,
  resetOcclusionStateForTest,
} from "@/surface/views/RetainedLayer";
import {
  closeMainPage,
  finalizeClosePanel,
  getFocusedLeafId,
  getOpenPanels,
  getTilingRoot,
  isSurfaceOccluded,
  openMainPage,
  openPanel,
  resetFrameForTest,
  resizeSplit,
  retirePanel,
} from "@/surface/store";
import { installBuiltinPlugins } from "@/plugins/catalog";
import { registerPlugin } from "@/plugins/registry";

function assert(cond: boolean, message: string) {
  if (!cond) throw new Error(`Assertion failed: ${message}`);
}

function check(value: unknown, message: string): asserts value {
  if (!value) throw new Error(message);
}

function assertEq<T>(actual: T, expected: T, message: string) {
  if (actual !== expected) {
    throw new Error(`${message}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
  }
}

test("tiling tree split, resize clamping, reorder, cross-leaf move, and collapse", () => {
  let root: TilingNode = {
    type: "leaf",
    id: "leaf-1",
    tabIds: ["a", "b"],
    activeTabId: "a",
  };

  // Horizontal split creates two leaves and normalized rects
  root = splitLeafNode(root, "leaf-1", "horizontal", "leaf-2", "split-2", "c", "second");
  assertEq(collectLeaves(root).length, 2, "leaf count after split");
  assertEq(root.type, "split", "root becomes split");

  // Resize clamps into [0.1, 0.9] like Rust set_ratio
  assertEq(clampSplitRatio(0.02), 0.1, "min clamp");
  assertEq(clampSplitRatio(0.99), 0.9, "max clamp");
  root = resizeSplitNode(root, "split-2", 0.92);
  const rects = computeLeafRects(root);
  const r1 = rects.get("leaf-1")!;
  const r2 = rects.get("leaf-2")!;
  assert(Math.abs(r1.width - 0.9) < 1e-6, "leaf-1 width clamped to 0.9");
  assert(Math.abs(r2.width - 0.1) < 1e-6, "leaf-2 width clamped to 0.1");

  // Same-leaf reorder
  root = moveTabInTree(root, "b", "leaf-1", 0);
  const leaf1AfterReorder = findLeaf(root, "leaf-1")!;
  assertEq(leaf1AfterReorder.tabIds.join(","), "b,a", "same-leaf reorder");

  // Cross-leaf move empties leaf-2 and collapses split-2 back to leaf-1
  root = moveTabInTree(root, "c", "leaf-1", 2);
  assertEq(collectLeaves(root).length, 1, "split collapses when source leaf empties");
  assertEq(findLeaf(root, "leaf-1")!.tabIds.join(","), "b,a,c", "moved tab lands in leaf-1");

  // 4-way split geometry
  assertEq(computeDropZone(0.1, 0.5), "left", "left zone");
  assertEq(computeDropZone(0.9, 0.5), "right", "right zone");
  assertEq(computeDropZone(0.5, 0.1), "top", "top zone");
  assertEq(computeDropZone(0.5, 0.9), "bottom", "bottom zone");
  assertEq(computeDropZone(0.5, 0.5), "center", "center zone");

  // Removing last tab of a split sibling collapses the split
  root = splitLeafNode(root, "leaf-1", "vertical", "leaf-3", "split-3", "d", "second");
  const collapsed = removeTabAndCollapse(root, "d");
  assertEq(collectLeaves(collapsed.root).length, 1, "removeTabAndCollapse restores single leaf");
  assertEq(findLeafContainingPanel(collapsed.root, "d"), null, "closed tab removed");
});

test("layout persistence round-trip prunes unknown plugin kinds gracefully", () => {
  installBuiltinPlugins();
  const root: TilingNode = {
    type: "split",
    id: "split-2",
    axis: "horizontal",
    ratio: 0.4,
    first: { type: "leaf", id: "leaf-1", tabIds: ["session-1"], activeTabId: "session-1" },
    second: { type: "leaf", id: "leaf-2", tabIds: ["ghost-2"], activeTabId: "ghost-2" },
  };
  const serialized = serializeWorkspaceLayout({
    root,
    panels: [
      { id: "session-1", kind: "session", title: "Session", resourceKey: "session:1", workspaceKey: "ws-1" },
      { id: "ghost-2", kind: "removed-plugin", title: "Ghost", resourceKey: "ghost:2", workspaceKey: "ws-1" },
    ],
    focusedLeafId: "leaf-2",
    activeDrawerId: "files-drawer",
  });

  const restored = deserializeWorkspaceLayout(serialized, (kind) => kind === "session");
  assert(restored !== null, "restored layout is non-null");
  assertEq(restored!.panels.length, 1, "unknown plugin pruned");
  assertEq(restored!.panels[0]!.id, "session-1", "known panel survives");
  assertEq(collectLeaves(restored!.root).length, 1, "emptied split leaf collapsed");
  assertEq(restored!.focusedLeafId, "leaf-1", "focusedLeafId falls back to surviving leaf");
  assertEq(restored!.activeDrawerId, "files-drawer", "activeDrawerId preserved");

  // Round-trip through adapter with store integration
  const mem = new Map<string, string>();
  const adapter: LayoutStorageAdapter = {
    get: (k) => mem.get(k) ?? null,
    set: (k, v) => {
      mem.set(k, v);
    },
  };
  resetFrameForTest();
  // The placeholder primary panel is not a persisted session resource.
  retirePanel("session-1");
  const first = openPanel("git", "ws-store");
  const second = openPanel("git", "ws-store");
  assert(first.id.startsWith("git-") && second.id.startsWith("git-"), "opened git panels");
  saveWorkspaceLayout("ws-store", adapter);
  resetFrameForTest();
  retirePanel("session-1");
  const ok = restoreWorkspaceLayout("ws-store", adapter);
  assert(ok, "restoreWorkspaceLayout succeeded");
  assertEq(getOpenPanels().length, 2, "both panels restored");
  resetFrameForTest();
});

test("dual-end closeCustody handles TSX confirm/cancel, Rust confirm, and direct close", async () => {
  installBuiltinPlugins();
  resetFrameForTest();

  let tsxConfirmCalls = 0;
  registerPlugin({
    id: "test-tsx-guard",
    name: "TSX Guard Plugin",
    panels: [
      {
        kind: "test-guarded",
        slot: "tiling",
        mountMode: "inline",
        title: "Guarded",
        icon: "stack",
        render: () => (
          <View>
            <Text>Guarded Panel</Text>
          </View>
        ),
        canClose: () => {
          tsxConfirmCalls += 1;
          return { kind: "confirm", prompt: "Discard unsaved TSX edits?" };
        },
      },
      {
        kind: "test-direct",
        slot: "tiling",
        mountMode: "inline",
        title: "Direct",
        icon: "stack",
        render: () => (
          <View>
            <Text>Direct Panel</Text>
          </View>
        ),
      },
    ],
  });

  // 1. Direct pure-TSX close completes immediately without dialog
  const direct = openPanel("test-direct", null);
  const directClosed = await requestClosePanel(direct.id);
  assert(directClosed, "direct close returns true");
  assertEq(getPendingClose(), null, "no pending close for direct panel");
  assert(!getOpenPanels().some((p) => p.id === direct.id), "direct panel removed");

  // 2. TSX-only confirm -> cancel leaves panel open -> confirm closes it
  const guarded = openPanel("test-guarded", null);
  const cancelPromise = requestClosePanel(guarded.id);
  await Promise.resolve();
  await Promise.resolve();
  assertEq(getPendingClose()?.source, "tsx", "TSX close source flagged");
  assertEq(tsxConfirmCalls, 1, "TSX canClose invoked once");
  cancelClosePanel();
  const wasCancelled = await cancelPromise;
  assert(!wasCancelled, "cancel returns false");
  assert(getOpenPanels().some((p) => p.id === guarded.id), "panel remains open after cancel");

  const confirmPromise = requestClosePanel(guarded.id);
  await Promise.resolve();
  await Promise.resolve();
  assertEq(getPendingClose()?.source, "tsx", "TSX close prompt shown again");
  confirmClosePanel();
  const wasConfirmed = await confirmPromise;
  assert(wasConfirmed, "confirm returns true");
  assert(!getOpenPanels().some((p) => p.id === guarded.id), "panel closed after confirm");

  // 3. Rust-backed direct close (idle Terminal closes without a prompt)
  const term = openPanel("terminal", null);
  const rustClosed = await requestClosePanel(term.id);
  assert(rustClosed, "Rust direct close resolves true");
  assertEq(getPendingClose(), null, "Rust direct close shows no prompt");
  assert(!getOpenPanels().some((p) => p.id === term.id), "terminal removed");

  // 4. Drag coordinator smoke test (drag tab into split then collapse)
  const extra = openPanel("test-direct", null);
  startTabDrag(extra.id, getFocusedLeafId());
  updateTabDragTarget(getFocusedLeafId(), "right");
  assert(commitTabDrop(), "drag drop splits leaf");
  assertEq(collectLeaves(getTilingRoot()).length, 2, "two leaves after drag split");
  cancelTabDrag();
  assert(finalizeClosePanel(extra.id), "close extra split panel");
  assertEq(collectLeaves(getTilingRoot()).length, 1, "collapses back to single leaf");
  resizeSplit("nonexistent", 0.5);
  resetFrameForTest();
});

test("RetainedLayer preserves mount count across split reflow & Settings and tracks occlusion", async () => {
  resetFrameForTest();
  resetOcclusionStateForTest();

  // Direct reactive occlusion check for mainPage overlay
  assertEq(isSurfaceOccluded(), false, "surface initially unoccluded");
  openMainPage("settings");
  assertEq(isSurfaceOccluded(), true, "surface occluded when Settings mainPage is open");
  closeMainPage();
  assertEq(isSurfaceOccluded(), false, "surface unoccluded when Settings mainPage closes");
  assertEq(getLastOcclusionState(), null, "unmounted observer cache remains clean");

  // End-to-end UI check inside live mounted App.tsx
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("Ask anything to start a session in this workspace.");
  await app.waitFor("id:session-mounts-1");

  // Split horizontally via PaneHeader button and verify retained Session stays at mounts: 1
  await app.press("id:pane-split-menu");
  await app.press("id:pane-menu-split-horizontal");
  await app.waitFor("id:session-mounts-1");

  // Open Settings mainPage overlay and return: retained mount count stays at 1
  await app.press("id:open-settings");
  await app.waitFor("id:settings-cat-about");
  await app.press("id:settings-back");
  await app.waitFor("id:session-mounts-1");
});

test("responsive compact layout uses single-pane projection and floating overlays", async () => {
  const app = await open("../../App.tsx", { width: 680, height: 780 });
  await app.waitFor("id:compact-single-pane");
  check(app.count("id:sidebar-overlay-panel") === 0, "overlay sidebar starts hidden");
  await app.press("id:toggle-sidebar");
  await app.waitFor("id:sidebar-overlay-panel");
  await app.press("id:sidebar-overlay-scrim");
  await app.waitFor("id:session-mounts-1");

  await app.press("id:toggle-drawer");
  await app.waitFor("id:drawer-overlay-panel");
  await app.waitFor("id:files-drawer-host");
  await app.press("id:toggle-drawer");
  await app.waitFor("id:drawer-overlay-scrim", { state: "gone" });
  await app.waitFor("id:session-mounts-1");
});

test("RetainedLayer does not remount retained panel on repeated title updates", async () => {
  const app = await open("./fixtures/RetainedTitleHarness.tsx", { width: 800, height: 600 });
  await app.waitFor("id:retained-probe-mounts-1");

  for (let i = 1; i <= 5; i += 1) {
    await app.press("id:bump-retained-title");
    await app.waitFor(`Spinner ${i}`);
  }
  assertEq(app.count("id:retained-probe-mounts-1"), 1, "retained panel stays at mount 1");
  assertEq(app.count("id:retained-probe-mounts-2"), 0, "repeated title updates must not remount a retained panel");
});
