import { definePlugin, type HostAction, type ShellAction } from "@morino/sdk";
import { View } from "nsh";
import { open, test } from "nsh/test";
import { installBuiltinPlugins } from "@/plugins/catalog";
import { restoreWorkspaceLayout, saveWorkspaceLayout, switchWorkspaceLayout, type LayoutStorageAdapter } from "./fixtures/layoutPersistence";
import { activePanel, getActiveDrawerId, getFocusedLeafId, getOpenPanels, openPanel, resetFrameForTest, resetFrameForWorkspace } from "@/surface/store";
import { getHostContext } from "@/host/context";
import { getNavigatorMode, getSidebarSearch, isSidebarOpen } from "@/state";
import { registerPlugin, unregisterPlugin } from "@/plugins/registry";

function check(value: unknown, message: string): asserts value {
  if (!value) throw new Error(message);
}

async function addSessionToFocusedPane(app: Awaited<ReturnType<typeof open>>) {
  await app.waitFor("id:pane-placeholder-add-menu");
  await app.press("id:pane-placeholder-add-menu");
  await app.press("Pure TSX Notes");
}

test("TSX action registration, delegation, command and menu routing, self actions and teardown", async () => {
  resetFrameForTest();
  const host = getHostContext();
  const seen: string[] = [];
  const plugin = definePlugin({
    id: "actions-test", name: "Actions",
    onActivate() { seen.push("activated"); },
    onDeactivate() { seen.push("deactivated"); },
    panels: [{
      kind: "actions-test", title: "Test", icon: "dots", slot: "tiling", mountMode: "inline",
      render: () => <View />,
      handleAction(ctx, action, payload) {
        seen.push(`${ctx.instance().id}/${action}/${payload}`);
        return ctx.dispatch({ type: "CloseSelf" });
      },
    }],
    addMenu: [{
      id: "test.open", panelKind: "actions-test", label: "Test", icon: "dots", order: 10, section: "primary",
      invoke(ctx, placement) {
        return ctx.actions.dispatch({ type: "OpenPanel", kind: "actions-test", placement, resource: "test:one" });
      },
    }],
    commands: [{ id: "test.command", title: "Test", shortcut: "mod+shift+9", async run(ctx) {
      await ctx.actions.dispatch({ type: "InvokeAddMenu", kind: "actions-test", id: "test.open" });
    } }],
    actions: {
      async OpenPanel(action, { next }) {
        seen.push(action.kind);
        await next();
        return next();
      },
      CloseSelf(_, { source, next }) { seen.push(`self/${source}`); return next(); },
    },
  });
  registerPlugin(plugin);
  registerPlugin(plugin);
  try {
    check(host.commands.list().some(c => c.shortcut === "mod+shift+9"), "shortcut missing");
    await host.commands.execute("test.command");
    const panel = activePanel();
    check(panel && panel.resourceKey === "test:one", "menu lost the requested resource");
    check(getOpenPanels().length === 2, "next ran twice");
    const off = host.actions.register("FocusPanel", () => false);
    const focus: HostAction = { type: "FocusPanel", resource: "session-1" };
    check(!await host.actions.dispatch(focus) && activePanel()?.id === panel.id, "override ignored");
    off();
    check(await host.actions.dispatch(focus), "unregister did not restore default");
    check(await host.actions.dispatch({ type: "SendToPanel", resource: panel.resourceKey, action: "save", payload: 42 }), "dispatch failed");
    check(getOpenPanels().length === 1 && activePanel()?.id === "session-1", "closed the active panel instead of the source");
    check(seen.join(",") === `activated,actions-test,${panel.id}/save/42,self/${panel.id}`, "unexpected action order " + seen);
    check(!await host.actions.dispatch({ type: "InvokeAddMenu", kind: "actions-test", id: "bad" }), "unknown menu accepted");
  } finally {
    unregisterPlugin(plugin.id);
  }
  check(seen.at(-1) === "deactivated", "deactivate missing");
  check(!host.commands.list().some(c => c.id === "test.command"), "stale command");
  check(!await host.actions.dispatch({ type: "OpenPanel", kind: "actions-test" }), "stale panel");
  check(seen.at(-1) === "deactivated", "stale action");
});

test("registered placement, restore and source-relative maximize preserve the other stage", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  const { actions, surface } = getHostContext();
  const original = surface.snapshot();
  check(await actions.dispatch({ type: "OpenPanel", kind: "session", placement: "newStage", resource: "second" }), "stage open");
  const second = surface.snapshot();
  check(second.stages.length === 2 && second.activeStageId !== original.activeStageId, "stage identity");
  check(await actions.dispatch({ type: "OpenPanel", kind: "session", placement: "splitDown", resource: "third" }), "split down");
  check(await actions.dispatch({ type: "ToggleMaximizeSelf" }, "second"), "source maximize");
  check(surface.snapshot().maximizedLeafId === second.focusedLeafId, "wrong maximized pane");
  saveWorkspaceLayout("test-actions");
  resetFrameForTest();
  check(restoreWorkspaceLayout("test-actions"), "stage restore");
  const restored = surface.snapshot();
  check(restored.stages.length === 2 && restored.panels.length === 3, "lost background stage");
  check(restored.activeStageId === second.activeStageId && restored.maximizedLeafId === second.focusedLeafId, "lost stage selection");
  check(await actions.dispatch({ type: "RestoreTucked", resource: "third" }), "restore tucked");
  check(await actions.dispatch({ type: "FocusPanel", resource: original.activePanelId }), "focus background stage");
  check(surface.snapshot().activeStageId === original.activeStageId, "select original stage");
  resetFrameForTest();
});

test("workspace layout switches isolate workspaces and restore their own panels and drawer", () => {
  installBuiltinPlugins();
  resetFrameForWorkspace("ws-a");
  const saved = new Map<string, string>();
  const adapter: LayoutStorageAdapter = {
    get: (key) => saved.get(key) ?? null,
    set: (key, value) => { saved.set(key, value); },
  };
  openPanel("git", "ws-a");
  saveWorkspaceLayout("ws-a", adapter);
  switchWorkspaceLayout("ws-a", "ws-b", adapter);
  check(getOpenPanels().length === 1 && getOpenPanels()[0]!.workspaceKey === "ws-b", "new workspace inherited old panels");
  const terminal = openPanel("terminal", "ws-b");
  switchWorkspaceLayout("ws-b", "ws-a", adapter);
  check(getOpenPanels().some(panel => panel.kind === "git") && !getOpenPanels().some(panel => panel.id === terminal.id), "workspace A did not restore its layout");
  switchWorkspaceLayout("ws-a", "ws-b", adapter);
  check(!getOpenPanels().some(panel => panel.kind === "git") && getOpenPanels().some(panel => panel.resourceKey === terminal.resourceKey), "workspace B did not restore its layout");
  const layoutKey = Array.from(saved.keys()).find(key => key.endsWith("ws-b"))!;
  const corrupted = JSON.parse(saved.get(layoutKey)!) as Record<string, unknown>;
  (corrupted.drawer as Record<string, unknown>).active_id = "removed-drawer";
  saved.set(layoutKey, JSON.stringify(corrupted));
  switchWorkspaceLayout("ws-b", "ws-b", adapter);
  check(getActiveDrawerId() !== "removed-drawer", "unregistered drawer restored");
  corrupted.schema_version = 99;
  saved.set(layoutKey, JSON.stringify(corrupted));
  resetFrameForWorkspace("ws-b");
  check(!restoreWorkspaceLayout("ws-b", adapter), "unknown version accepted");
  resetFrameForTest();
});

test("a registered keyboard shortcut reaches the mounted feedback layer and returns both answers", async () => {
  const app = await open("./fixtures/ActionHarness.tsx", { width: 900, height: 660 });
  await app.waitFor("Ready");
  await app.keyboard.press("mod+shift+9");
  await app.waitFor("First prompt");
  await app.waitFor("Proceed");
  await app.press("id:feedback-modal-confirm");
  await app.waitFor("Second prompt");
  await app.press("id:feedback-modal-cancel");
  await app.waitFor("Answers true false");
  await app.waitFor("Saved");
  await app.press("id:unregister");
  await app.keyboard.press("mod+shift+9");
  await app.waitFor("Removed");
});

test("dragging a tab onto its sibling moves the tab and collapses the empty split", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:pane-split-menu");
  await app.press("id:pane-split-menu");
  await app.press("id:pane-menu-split-horizontal");
  await app.waitFor("id:top-tab-split-segment");
  const source = app.layout("id:top-tab-split-segment >> nth=0")!;
  const target = app.layout("id:pane-leaf-leaf-2")!;
  await app.drag("id:top-tab-split-segment >> nth=0", {
    x: target.x + 12 - (source.x + source.width / 2),
    y: target.y + target.height / 2 - (source.y + source.height / 2),
  });
  await app.waitFor("id:pane-close-session-1");
  await app.waitUntil(() => app.count("id:split-handle-split-2") === 0, { timeout: 5000 });
  check(app.count("id:split-handle-split-2") === 0, "source leaf should collapse");
});

test("top strip drag detaches a split segment to a standalone stage and merges standalone stages back", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:pane-split-menu");
  await app.press("id:pane-split-menu");
  await app.press("id:pane-menu-split-horizontal");
  await addSessionToFocusedPane(app);
  await app.waitFor("id:top-tab-split-group");
  const segment = app.layout("id:top-tab-split-segment >> nth=0")!;
  await app.drag("id:top-tab-split-segment >> nth=0", {
    x: 900 - (segment.x + segment.width / 2),
    y: 24 - (segment.y + segment.height / 2),
  });
  await app.waitFor("id:top-tab-standalone");
  check(app.count("id:top-tab-standalone") === 2, "segment should detach into its own stage");
  check(app.count("id:top-tab-split-group") === 0, "detached stage leaves no split group");
  await app.drag("id:top-tab-standalone >> nth=1", "id:top-tab-standalone >> nth=0");
  await app.waitFor("id:top-tab-split-group");
  check(app.count("id:top-tab-split-group") === 1, "dropping standalone stage onto sibling should regroup");
});

test("held tab drag renders the spring ghost and live tiling preview, then swaps panes", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:pane-split-menu");
  await app.press("id:pane-split-menu");
  await app.press("id:pane-menu-split-horizontal");
  await app.waitFor("id:pane-leaf-leaf-2");
  const before = app.layout("id:pane-leaf-leaf-1")!;
  const targetBefore = app.layout("id:pane-leaf-leaf-2")!;
  await app.dragAndHold("id:top-tab-split-segment >> nth=0", "id:pane-leaf-leaf-2");
  await app.waitFor("id:dock-drag-ghost");
  check(app.count("id:dock-drag-ghost") === 1, "exactly one lifted card ghost should render");
  const ghost = app.layout("id:dock-drag-ghost")!;
  check(ghost.height > before.height * 0.6 && ghost.width > before.width * 0.6, "lifted card should preserve Dia full-card proportions");
  const ghostStyle = app.viewStyle("id:dock-drag-ghost")!;
  check(ghostStyle.opacity === 1 && Boolean(ghostStyle.backgroundColor), "lifted card should stay opaque with solid pane fill");
  await app.waitFor("id:dock-drop-preview-layer");
  check(app.count("id:dock-drop-well") === 1, "live preview should draw the drop well");
  const targetDuring = app.layout("id:pane-leaf-leaf-2")!;
  check(targetDuring.x < targetBefore.x - 100, "panes should reflow during swap preview");
  await app.drop();
  const after = app.layout("id:pane-leaf-leaf-1")!;
  check(after.x > before.x + 100, "dropping onto sibling should swap the leaves");
});

test("releasing a dragged tab settles directly into final bounds without re-entering", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780, clock: {} });
  await app.waitFor("id:pane-split-menu");
  await app.press("id:pane-split-menu");
  await app.press("id:pane-menu-split-horizontal");
  await app.waitFor("id:pane-leaf-leaf-2");
  const before = app.layout("id:pane-leaf-leaf-1")!;
  const targetBefore = app.layout("id:pane-leaf-leaf-2")!;
  await app.dragAndHold("id:top-tab-split-segment >> nth=0", "id:pane-leaf-leaf-2");
  await app.waitFor("id:dock-drag-ghost");
  app.clock!.pause();
  await app.drop();
  check(app.count("id:dock-drag-ghost") === 0, "drag ghost clears immediately on drop");
  check(app.count("id:dock-drag-settle") === 1, "settle card mounts immediately on drop");
  const settleBox = app.layout("id:dock-drag-settle")!;
  check(
    Math.abs(settleBox.x - targetBefore.x) <= 2 && Math.abs(settleBox.width - targetBefore.width) <= 2,
    `settle card should already lay out at final target rect (got ${settleBox.x}..${settleBox.width}, expected ${targetBefore.x}..${targetBefore.width})`,
  );
  await app.clock!.runFor(500);
  check(app.count("id:dock-drag-settle") === 0, "settle card clears after settle spring completes");
  const after = app.layout("id:pane-leaf-leaf-1")!;
  check(after.x > before.x + 100, "dropped leaf remains swapped at final bounds after settle");
});

test("tucked split segment can start a drag without a mounted source pane", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:pane-split-menu");
  await app.press("id:pane-split-menu");
  await app.press("id:pane-menu-split-horizontal");
  await addSessionToFocusedPane(app);
  await app.waitFor("id:top-tab-split-group");
  await app.press("id:pane-split-menu >> nth=1");
  await app.press("id:pane-menu-toggle-maximize");
  await app.waitFor("id:titlebar-tucked-strip");
  const segment = app.layout("id:top-tab-split-segment >> nth=0")!;
  await app.dragAndHold("id:top-tab-split-segment >> nth=0", {
    x: 900 - (segment.x + segment.width / 2),
    y: 24 - (segment.y + segment.height / 2),
  });
  await app.waitFor("id:dock-drag-ghost");
  await app.drop();
});

test("stage strip separates split groups, tucked chips, and detached standalone stages", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:pane-split-menu");
  await app.press("id:pane-split-menu");
  await app.press("id:pane-menu-split-horizontal");
  await addSessionToFocusedPane(app);
  await app.waitFor("id:top-tab-split-group");
  check(app.count("id:top-tab-standalone") === 0, "split stage rendered as flattened tabs");
  check(app.count("id:top-tab-split-segment") === 2, "split group should contain two segments");
  await app.press("id:pane-split-menu >> nth=0");
  await app.press("id:pane-menu-toggle-maximize");
  await app.waitFor("id:titlebar-tucked-strip");
  check(app.count("id:titlebar-tucked-item") === 1, "tucked sibling should be visible in tucked strip");
  await app.press("id:titlebar-tucked-item");
  await app.waitFor("id:titlebar-tucked-strip", { state: "gone" });
  check(app.count("id:top-tab-split-segment") === 2, "restoring tucked leaf should keep the split group");
  await app.press("id:top-tab-split-menu");
  await app.press("id:group-menu-detach");
  await app.waitFor("id:top-tab-standalone");
  check(app.count("id:top-tab-standalone") === 2, "detached leaf should become its own standalone stage");
  check(app.count("id:top-tab-split-group") === 0, "detaching last split leaf should remove split group");
});

test("shell keyboard commands open settings and close the main page first", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:session-mounts-1");
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-back");
  await app.keyboard.press("mod+w");
  await app.waitFor("id:session-mounts-1");
});

test("every framework action can be intercepted before its default", async () => {
  const { actions } = getHostContext();
  const examples: { [K in HostAction["type"]]: Omit<Extract<HostAction, { type: K }>, "type"> } = {
    OpenPanel: { kind: "example" }, SendToPanel: { resource: "a", action: "save" },
    FocusPanel: { resource: "a" }, ContentFocus: { resource: "a" }, ClosePanel: { resource: "a" },
    RetirePanel: { resource: "a" }, RetirePanels: { resources: ["a"] },
    SplitLeaf: { leaf: "a", axis: "vertical" }, ToggleMaximizeLeaf: { leaf: "a" },
    RestoreTucked: { resource: "a" }, ActivateStage: { stage: "s" }, FocusStageLeaf: { stage: "s", leaf: "a" },
    CombineIntoSplit: { source: "a", target: "b", edge: "right" }, DetachLeafToStage: { leaf: "a" },
    DetachLeafToStageNear: { leaf: "a", targetStage: "s", after: true }, ReorderStages: { stage: "s", toIndex: 0 },
    SwapStageLeaves: { stage: "s", first: "a", second: "b" }, ReorderSplitLeaf: { stage: "s", source: "a", target: "b", after: true },
    CloseOtherPanels: { resource: "a" }, CloseLeaf: { leaf: "a" }, FocusLeaf: { leaf: "a" },
    InvokeAddMenu: { kind: "a", id: "create" }, ResizeSplit: { index: 0, ratio: 0.3 }, ResetSplit: { index: 0 },
    FlipSplitAxis: { index: 0 }, SwapSplitChildren: { index: 0 }, EqualizeSplits: {},
    BeginTabDrag: { resource: "a" }, UpdateTabDrag: { point: { x: 1, y: 2 } }, FinishTabDrag: {}, CancelTabDrag: {},
    ShowDrawer: { drawerId: "a" }, CloseDrawer: {}, FinishCloseDrawer: {}, ResizeDrawer: { width: 350 },
    ToggleMaximizeSelf: {}, CloseSelf: {}, SwitchWorkspace: { workspaceKey: "a" },
    ShowToast: { message: "Saved", level: "success" }, RequestModal: { title: "Delete", message: "Confirm?" }, RequestReconnect: {},
  };
  for (const type of Object.keys(examples) as HostAction["type"][]) {
    const action = { type, ...examples[type] } as HostAction;
    let called = false;
    const remove = actions.register(type, (received, ctx) => {
      called = received === action && ctx.source === "source";
      return false;
    });
    try {
      check(!await actions.dispatch(action, "source") && called, `missed ${type}`);
    } finally { remove(); }
  }
  const shellExamples: { [K in ShellAction["type"]]: Omit<Extract<ShellAction, { type: K }>, "type"> } = {
    ToggleSidebar: {}, SetSidebarOpen: { open: true }, SetNavigatorMode: { mode: "projects" },
    SetSidebarSearch: { query: "x" }, SetHostFilter: { hostKey: null }, ToggleProject: { projectId: "p" },
    SetSettingsCategory: { category: "fonts" }, SetAppearance: { appearance: "system" },
    SetThemePreset: { preset: "blue" }, SetLocale: { locale: "en" }, SetMaterial: { enabled: true, intensity: 50 },
    SetFonts: { uiFamily: "", uiSize: 13, monoFamily: "", monoSize: 12 }, SetSyntaxThemes: { light: "a", dark: "b" },
    ToggleQuickAppearance: {}, RequestAddProject: {}, RequestArchives: {}, RequestManageHosts: {},
    CreateWorkspace: { projectId: "p", title: "New workspace" }, RenameProject: { projectId: "p", title: "Renamed" },
    RenameWorkspace: { workspaceKey: "w", title: "Renamed" }, ArchiveWorkspace: { workspaceKey: "w" },
    RestoreWorkspace: { workspaceKey: "w" }, RemoveProject: { projectId: "p" }, RequestWindowClose: { kind: "closeWindow" },
    ConfirmWindowClose: { choice: "save" }, CancelWindowClose: {}, FinishWindowClose: { kind: "closeWindow" },
  };
  for (const type of Object.keys(shellExamples) as ShellAction["type"][]) {
    const action = { type, ...shellExamples[type] } as ShellAction;
    let called = false;
    const remove = actions.register(type, (received, ctx) => {
      called = received === action && ctx.source === "source";
      return false;
    });
    try {
      check(!await actions.dispatch(action, "source") && called, "missed " + type);
    } finally { remove(); }
  }
});

test("shell actions register through plugins, delegate, and execute defaults", async () => {
  const host = getHostContext();
  const previousNavigator = getNavigatorMode();
  const previousSearch = getSidebarSearch();
  const seen: string[] = [];
  const plugin = definePlugin({
    id: "shell-actions-test", name: "Shell actions",
    actions: {
      async SetNavigatorMode(action, { next }) {
        seen.push(action.mode);
        return action.mode === "activity" && next();
      },
    },
  });
  registerPlugin(plugin);
  try {
    check(await host.actions.dispatch({ type: "SetNavigatorMode", mode: "activity" }), "default navigator");
    check(getNavigatorMode() === "activity" && seen.join(",") === "activity", "navigator default did not run");
    check(await host.actions.dispatch({ type: "SetSidebarSearch", query: "morino" }), "search default");
    check(getSidebarSearch() === "morino", "search did not update");
    check(!await host.actions.dispatch({ type: "SetNavigatorMode", mode: "projects" }), "override");
    check(getNavigatorMode() === "activity" && seen.join(",") === "activity,projects", "override was not respected");
    const open = isSidebarOpen();
    check(await host.actions.dispatch({ type: "SetSidebarOpen", open: !open }), "sidebar default");
    check(isSidebarOpen() === !open, "sidebar state unchanged");
    check(await host.actions.dispatch({ type: "SetSidebarOpen", open }), "restore sidebar");
    check(!await host.actions.dispatch({ type: "SetMaterial", enabled: true, intensity: Number.NaN }), "invalid intensity accepted");
  } finally {
    unregisterPlugin(plugin.id);
    await host.actions.dispatch({ type: "SetNavigatorMode", mode: previousNavigator });
    await host.actions.dispatch({ type: "SetSidebarSearch", query: previousSearch });
  }
});

test("window close keeps a guarded window open on cancel and closes without removing its panels on approval", async () => {
  const app = await open("./fixtures/WindowHarness.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("Edited");
  check(app.windowIds().includes("main"), "missing main window: " + app.windowIds().join(","));
  await app.window("main").pressClose();
  await app.waitFor("Unsaved edits");
  check(app.window("main").state() !== null, "window closed before confirmation");
  await app.press("id:cancel-close-panel");
  check(app.window("main").state() !== null, "cancel closed the window");
  await app.waitFor("Edited");
  await app.window("main").pressClose();
  await app.waitFor("Unsaved edits");
  await app.press("id:confirm-close-panel");
  check(app.window("main").state() === null, "approved close did not hide the window");
});

test("blocked and conflicting registrations cannot take over the shell", async () => {
  const host = getHostContext();
  let ran = false;
  registerPlugin({ id: "blocked", name: "Blocked", rustBackend: { id: "unknown-backend" },
    onActivate() { ran = true; },
    actions: { FocusLeaf() { ran = true; return false; } },
    commands: [{ id: "blocked.cmd", title: "Blocked", run() { ran = true; } }],
  });
  try {
    await host.commands.execute("blocked.cmd");
    check(await host.actions.dispatch({ type: "FocusLeaf", leaf: getFocusedLeafId() }), "lost default action");
    check(!ran, "blocked plugin ran");
    let rejected = false;
    try {
      registerPlugin({ id: "duplicate", name: "Duplicate", commands: [{ id: "shell.close", title: "Close", run() {} }] });
    } catch { rejected = true; }
    check(rejected && !unregisterPlugin("duplicate"), "duplicate command mutated catalog");
  } finally { unregisterPlugin("blocked"); }
});
