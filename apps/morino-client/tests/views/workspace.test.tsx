import { definePlugin } from "@morino/sdk";
import type { WorkspaceBridgeSnapshot } from "morino-client/native";
import { signal, View } from "nsh";
import { test } from "nsh/test";
import type { LayoutStorageAdapter } from "./fixtures/layoutPersistence";
import { restoreWorkspaceLayout, saveWorkspaceLayout, switchWorkspaceLayout } from "./fixtures/layoutPersistence";
import {
  activePanel,
  executeLayoutAction,
  getActiveDrawerId,
  getMainPageId,
  getOpenPanels,
  openMainPage,
  resetFrameForTest,
  resetFrameForWorkspace,
  splitLeaf,
} from "@/surface/store";
import { getHostContext } from "@/host/context";
import { installBuiltinPlugins } from "@/plugins/catalog";
import { registerPlugin, unregisterPlugin } from "@/plugins/registry";
import {
  activeWorkspace,
  attachLiveWorkspace,
  getDrawerWidthRequest,
  hideDrawerImmediately,
  isDrawerOpen,
  isSidebarOpen,
  resetDrawerForTest,
  setDrawerWidthRequest,
  setSidebarOpen,
  setWorkspaceSnapshotForTest,
  showDrawerState,
  workspace,
  workspaceReady,
} from "@/state";
import { workspaceContentGroups } from "@/shell/workspaceContent";

function assert(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

function assertEq<T>(actual: T, expected: T, message: string) {
  if (actual !== expected) {
    throw new Error(`${message}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
  }
}

function snapshot(selected: string | null): WorkspaceBridgeSnapshot {
  return {
    connected: true,
    linkPhase: "connected",
    status: "observing",
    serverHostname: "mini-texas",
    selectedWorkspaceKey: selected,
    error: null,
    hosts: [
      {
        key: ":primary",
        label: "This Mac",
        primary: true,
        connected: true,
        connecting: false,
        hostname: "mini-texas",
        error: null,
        phase: "connected",
        endpointKind: "local",
        endpointAddress: "/tmp/daemon.sock",
        canManageHost: true,
        canManagePairing: true,
        reconnectActive: false,
        pairedDeviceCount: 0,
        hostIndex: 0,
        isLocal: true,
        isAttached: false,
        canEditHostName: true,
      },
    ],
    projects: [
      { id: ":primary::/repo/a", hostKey: ":primary", title: "Alpha", archived: false, archivedWorkspaceCount: 0 },
      { id: ":primary::/repo/b", hostKey: ":primary", title: "Beta", archived: false, archivedWorkspaceCount: 0 },
    ],
    archivedProjects: [],
    archivedWorkspaces: [],
    archiveLoading: false,
    archiveError: null,
    archiveChips: [],
    archiveEntries: [],
    routeSyncSeq: 0,
    workspaces: [
      {
        key: "\"ws-a\"",
        hostKey: ":primary",
        projectId: ":primary::/repo/a",
        title: "Main",
        projectTitle: "Alpha",
        rootPath: "/repo/a",
        activity: "active",
        statusLight: "running",
        selected: selected === "\"ws-a\"",
        hostLabel: "This Mac",
        waiting: false,
        unread: false,
        attention: false,
        archived: false,
        branch: "main",
        worktree: null,
        linkedWorktree: false,
      },
      {
        key: "\"ws-b\"",
        hostKey: ":primary",
        projectId: ":primary::/repo/b",
        title: "Other",
        projectTitle: "Beta",
        rootPath: "/repo/b",
        activity: "idle",
        statusLight: "normal",
        selected: selected === "\"ws-b\"",
        hostLabel: "This Mac",
        waiting: false,
        unread: false,
        attention: false,
        archived: false,
        branch: null,
        worktree: null,
        linkedWorktree: false,
      },
    ],
  };
}

function setup() {
  installBuiltinPlugins();
  resetFrameForTest();
  setWorkspaceSnapshotForTest(snapshot("\"ws-a\""));
  const plugin = definePlugin({
    id: "workspace-test",
    name: "Workspace test",
    panels: [
      { kind: "ws-a", title: "A", icon: "dots", slot: "tiling", mountMode: "inline", render: () => <View /> },
      { kind: "ws-b", title: "B", icon: "dots", slot: "tiling", mountMode: "inline", render: () => <View /> },
    ],
  });
  registerPlugin(plugin);
  return () => {
    unregisterPlugin("workspace-test");
    setWorkspaceSnapshotForTest(null);
    setSidebarOpen(true);
    resetFrameForTest();
  };
}

test("workspace snapshot, selection and host projection stay consistent across left and right state", async () => {
  const stop = setup();
  try {
    const host = getHostContext();
    const snap = host.workspace.snapshot();
    assertEq(snap.hosts.length, 1, "hosts are exposed to plugins");
    assertEq(snap.projects.length, 2, "projects are exposed to plugins");
    assertEq(snap.serverHostname, "mini-texas", "server hostname preserved");

    setWorkspaceSnapshotForTest(snapshot(null));
    assertEq(activeWorkspace(), null, "no workspace selected must not fall back to the first workspace");
    assertEq(host.workspace.active(), null, "service active workspace matches selection");

    setWorkspaceSnapshotForTest(snapshot("\"ws-a\""));
    assertEq(activeWorkspace()?.key, "\"ws-a\"", "selected workspace resolves");

    const { actions } = host;
    assert(await actions.dispatch({ type: "SwitchWorkspace", workspaceKey: "\"ws-a\"" }), "reselection accepted");
    assertEq(getMainPageId(), null, "workspace selection closes the main page");
    assert(await actions.dispatch({ type: "SetSidebarOpen", open: true }), "open sidebar");
    assert(await actions.dispatch({ type: "SwitchWorkspace", workspaceKey: "\"ws-a\"" }), "overlay reselection");
    assertEq(isSidebarOpen(), false, "workspace selection dismisses the overlay sidebar");
  } finally { stop(); }
});

test("sidebar workspace panels follow stage, leaf, tab order, tucked state and selected workspace", async () => {
  const stop = setup();
  try {
    resetFrameForWorkspace("\"ws-a\"");
    const { actions } = getHostContext();
    assert(await actions.dispatch({ type: "OpenPanel", kind: "ws-a", resource: "ws:a", placement: "activePane" }), "open A");
    const split = splitLeaf("leaf-1", "horizontal", "ws-b", "\"ws-a\"", "second", "ws:b");
    assert(split, "split opens B beside the active leaf");
    assert(executeLayoutAction({ type: "ToggleMaximizeLeaf", leaf: "leaf-1" }), "maximize first leaf");
    let groups = workspaceContentGroups();
    assertEq(groups.length, 1, "one stage group");
    assertEq(groups[0]!.split, true, "split group flagged");
    assertEq(groups[0]!.items.map((item) => item.panel.resourceKey).join(","), "session:primary,ws:a,ws:b", "stage/leaf/tab order");
    assertEq(groups[0]!.items.filter((item) => item.tucked).length, 1, "sibling leaf tabs are tucked");
    assertEq(groups[0]!.items.find((item) => item.tucked)?.panel.resourceKey, "ws:b", "B is tucked");
    assertEq(groups[0]!.items.filter((item) => item.active).map((item) => item.panel.resourceKey).join(","), "ws:a", "active panel matches right canvas");

    const b = getOpenPanels().find((panel) => panel.resourceKey === "ws:b")!;
    assert(await actions.dispatch({ type: "FocusPanel", resource: b.id }), "focus B from sidebar");
    groups = workspaceContentGroups();
    assertEq(activePanel()?.id, b.id, "sidebar focus reveals the tucked panel in the right canvas");
    assertEq(groups[0]!.items.filter((item) => item.tucked).length, 0, "focusing a tucked leaf clears folded state");

    const saved = new Map<string, string>();
    const adapter: LayoutStorageAdapter = {
      get: (key) => saved.get(key) ?? null,
      set: (key, value) => { saved.set(key, value); },
    };
    saveWorkspaceLayout("\"ws-a\"", adapter);
    setWorkspaceSnapshotForTest(snapshot("\"ws-b\""));
    switchWorkspaceLayout("\"ws-a\"", "\"ws-b\"", adapter);
    groups = workspaceContentGroups();
    assertEq(groups.length, 1, "new workspace has one stage");
    assertEq(groups[0]!.items.map((item) => item.panel.workspaceKey).join(","), "\"ws-b\"", "left panel list only shows current workspace");
    assertEq(groups[0]!.items.some((item) => item.panel.resourceKey === "ws:a" || item.panel.resourceKey === "ws:b"), false, "old workspace tabs do not leak");

    setWorkspaceSnapshotForTest(snapshot("\"ws-a\""));
    switchWorkspaceLayout("\"ws-b\"", "\"ws-a\"", adapter);
    groups = workspaceContentGroups();
    assertEq(groups[0]!.items.map((item) => item.panel.resourceKey).join(","), "session:primary,ws:a,ws:b", "workspace A tabs restore with right layout");
    assert(getOpenPanels().every((panel) => panel.workspaceKey === "\"ws-a\""), "restored panels keep workspace ownership");
  } finally { stop(); }
});

test("active workspace panel filtering handles empty selection", () => {
  const stop = setup();
  try {
    setWorkspaceSnapshotForTest(snapshot(null));
    resetFrameForTest();
    const groups = workspaceContentGroups();
    assertEq(groups.length, 1, "unscoped initial workspace layout remains visible");
    assertEq(groups[0]!.items.length, 1, "only unscoped panel is listed");
    assertEq(groups[0]!.items[0]!.panel.workspaceKey, null, "workspace ownership preserved");
  } finally { stop(); }
});


test("workspace layout persists drawer visibility, active id and width", () => {
  installBuiltinPlugins();
  resetFrameForWorkspace("ws-drawer-a");
  resetDrawerForTest();
  const saved = new Map<string, string>();
  const adapter: LayoutStorageAdapter = {
    get: (key) => saved.get(key) ?? null,
    set: (key, value) => { saved.set(key, value); },
  };
  setDrawerWidthRequest(420);
  assert(showDrawerState("git-drawer"), "git drawer shown");
  saveWorkspaceLayout("ws-drawer-a", adapter);
  resetDrawerForTest();
  assert(!isDrawerOpen(), "drawer reset closed");
  switchWorkspaceLayout("ws-drawer-other", "ws-drawer-a", adapter);
  assert(isDrawerOpen(), "restored workspace reopens drawer");
  assertEq(getActiveDrawerId(), "git-drawer", "drawer id restored");
  assertEq(getDrawerWidthRequest(), 420, "drawer width restored");

  hideDrawerImmediately();
  saveWorkspaceLayout("ws-drawer-a", adapter);
  resetDrawerForTest();
  setDrawerWidthRequest(333);
  showDrawerState("files-drawer");
  switchWorkspaceLayout("ws-drawer-other", "ws-drawer-a", adapter);
  assert(!isDrawerOpen(), "hidden drawer stays hidden on restore");
  assertEq(getDrawerWidthRequest(), 420, "hidden drawer still restores width");
});

test("attachLiveWorkspace reactively switches accessors without detaching in between", () => {
  setWorkspaceSnapshotForTest(null);
  try {
    const snapA = signal(snapshot("\"ws-a\""));
    const snapB = signal(snapshot("\"ws-b\""));
    attachLiveWorkspace(() => snapA());
    assert(workspaceReady(), "workspaceReady true after first attach");
    assertEq(workspace().selectedWorkspaceKey, "\"ws-a\"", "workspace reflects accessor A");

    // Re-attaching directly (as happens during HMR when a kept ready flag stays true)
    // must still re-evaluate `workspace()` with the new accessor.
    attachLiveWorkspace(() => snapB());
    assert(workspaceReady(), "workspaceReady stays true after second attach");
    assertEq(workspace().selectedWorkspaceKey, "\"ws-b\"", "workspace reflects accessor B");

    snapB.set(snapshot("\"ws-a\""));
    assertEq(workspace().selectedWorkspaceKey, "\"ws-a\"", "workspace reacts to accessor B updates");
  } finally {
    attachLiveWorkspace(null);
  }
  assert(!workspaceReady(), "workspaceReady false after detach");
  assertEq(workspace().linkPhase, "connecting", "workspace falls back to default when detached");
});
