import { definePlugin } from "@morino/sdk";
import { open, test } from "nsh/test";
import { MorinoLayout } from "morino-client/native";
import { getPanelContribution, registerPlugin, unregisterPlugin } from "@/plugins/registry";
import { installBuiltinPlugins } from "@/plugins/catalog";
import {
  getPendingClose,
  isCloseCustodyBusy,
  resetCloseCustodyForFrameReset,
  requestClosePanel,
} from "@/surface/close/custody";
import {
  deserializeWorkspaceLayout,
  serializeWorkspaceLayout,
} from "./fixtures/layoutPersistence";
import { moveTabInTree, projectSplit, type TilingNode } from "@/surface/model";
import {
  getOpenPanels,
  openPanel,
  resetFrameForTest,
  resetFrameForWorkspace,
} from "@/surface/store";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("same-leaf tab reorder adjusts a pre-removal drop index", () => {
  const root: TilingNode = {
    type: "leaf",
    id: "leaf-1",
    tabIds: ["a", "b", "c"],
    activeTabId: "a",
  };
  const moved = moveTabInTree(root, "a", "leaf-1", 2);
  check(moved.type === "leaf" && moved.tabIds.join(",") === "b,a,c", "same-leaf index was not adjusted");
});

test("per-panel min sizes constrain split projection", () => {
  const root: TilingNode = {
    type: "split",
    id: "split-1",
    axis: "horizontal",
    ratio: 0.5,
    first: { type: "leaf", id: "leaf-1", tabIds: ["a"], activeTabId: "a" },
    second: { type: "leaf", id: "leaf-2", tabIds: ["b"], activeTabId: "b" },
  };
  const projection = projectSplit(root, 806, (leafId) =>
    leafId === "leaf-1" ? { width: 200, height: 180 } : { width: 400, height: 180 },
  );
  check(projection.minRatio >= 200 / 800 - 1e-6, "left minimum not respected");
  check(projection.maxRatio <= 400 / 800 + 1e-6, "right minimum not respected");
  check(projection.ratio <= projection.maxRatio, "ratio escaped max bound");
});

test("fixed panels reject drag and move policies", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  registerPlugin(definePlugin({
    id: "phase2-fixed",
    name: "Fixed",
    panels: [{
      kind: "phase2-fixed-panel",
      title: "Fixed",
      icon: "dots",
      slot: "tiling",
      mountMode: "inline",
      dragPolicy: "fixed",
      render: () => null,
    }],
  }));
  try {
    const fixed = openPanel("phase2-fixed-panel", null, "leaf-1", "fixed:1");
    check(fixed !== null, "fixed panel opened");
    const { getHostContext } = await import("@/host/context");
    const accepted = await getHostContext().actions.dispatch({ type: "BeginTabDrag", resource: fixed.id });
    check(!accepted, "fixed panel accepted a tab drag");
    check(getPanelContribution("phase2-fixed-panel") !== null, "fixed contribution registered");
  } finally {
    unregisterPlugin("phase2-fixed");
    resetFrameForTest();
  }
});

test("layout persistence filters non-persisted panels, validates resources and rejects extra panes", () => {
  installBuiltinPlugins();
  resetFrameForTest();
  registerPlugin(definePlugin({
    id: "phase2-nopersist",
    name: "No persist",
    panels: [{
      kind: "phase2-nopersist-panel",
      title: "Ephemeral",
      icon: "dots",
      slot: "tiling",
      mountMode: "inline",
      persisted: false,
      render: () => null,
    }],
  }));
  try {
    const root: TilingNode = {
      type: "leaf",
      id: "leaf-1",
      tabIds: ["s1", "e1"],
      activeTabId: "s1",
    };
    const label = "😀".repeat(600);
    const serialized = serializeWorkspaceLayout({
      root,
      panels: [
        { id: "s1", kind: "session", title: label, resourceKey: "session:1", workspaceKey: "ws-v2" },
        { id: "e1", kind: "phase2-nopersist-panel", title: "Ephemeral", resourceKey: "eph:1", workspaceKey: "ws-v2" },
      ],
      focusedLeafId: "leaf-1",
      activeDrawerId: "files-drawer",
      drawerVisible: false,
      workspaceKey: "ws-v2",
    });
    const doc = JSON.parse(serialized) as Record<string, any>;
    const items = doc.stages[0].panes[0].items as { kind: string; label?: string }[];
    check(items.length === 1 && items[0]!.kind === "session", "non-persisted resource was serialized");
    let labelBytes = 0;
    for (const ch of items[0]!.label ?? "") {
      const cp = ch.codePointAt(0) ?? 0;
      labelBytes += cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4;
    }
    check(labelBytes <= 2048, `label exceeds 2048 bytes: ${labelBytes}`);
    check(MorinoLayout.saveAll("ws-v2", JSON.stringify({ "ws-v2": doc })), "Rust store rejected label-safe document");
    MorinoLayout.saveAll(null, "{}");

    const rejected = deserializeWorkspaceLayout(
      serialized,
      (kind) => kind === "session",
      (kind) => kind !== "session",
    );
    check(rejected === null, "acceptsPersisted false was ignored");
    const restored = deserializeWorkspaceLayout(serialized, (kind) => kind === "session");
    check(restored !== null && restored.panels.length === 1, "valid doc did not restore");

    const extra = JSON.parse(serialized) as Record<string, any>;
    extra.stages[0].panes.push({ leaf_id: 99, items: [], selected: null });
    check(deserializeWorkspaceLayout(JSON.stringify(extra), (kind) => kind === "session") === null, "extra pane snapshot accepted");
  } finally {
    unregisterPlugin("phase2-nopersist");
    resetFrameForTest();
  }
});

test("close custody gates while a guard is running and aggregates close summaries", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  const releaseRef: { fn: (() => void) | null } = { fn: null };
  registerPlugin(definePlugin({
    id: "phase2-close",
    name: "Close",
    panels: [{
      kind: "phase2-close-panel",
      title: "Summary Panel",
      icon: "dots",
      slot: "tiling",
      mountMode: "inline",
      closeSummary: () => "one summary row",
      canClose: async () => {
        await new Promise<void>((resolve) => { releaseRef.fn = resolve; });
        return { kind: "confirm", prompt: "Confirm summary close" };
      },
      render: () => null,
    }],
  }));
  try {
    const first = openPanel("phase2-close-panel", null, "leaf-1", "close:1");
    const pending = requestClosePanel(first.id);
    check(isCloseCustodyBusy(), "running close guard did not gate surface");
    releaseRef.fn?.();
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    const pendingClose = getPendingClose();
    check(pendingClose !== null, "close confirmation did not open");
    check(pendingClose.items.length === 1 && pendingClose.items[0]!.prompt === "one summary row", "close summary row missing");
    resetCloseCustodyForFrameReset();
    await pending.catch(() => {});
  } finally {
    resetCloseCustodyForFrameReset();
    unregisterPlugin("phase2-close");
    resetFrameForTest();
  }
});

test("inline tab editor replaces the draggable tab and exposes top-strip context menu", async () => {
  const app = await open("./fixtures/Phase2Harness.tsx", { width: 900, height: 600, platform: "macos" });
  await app.waitFor("id:tab-inline-rename");
  await app.waitFor("id:inline-editor-body");
  check(app.count("id:pane-tab") === 0, "static draggable tab remained while inline editor was active");
  await app.rightClick("id:top-tab-standalone");
  await app.waitFor("id:top-tab-menu-custom");
});
