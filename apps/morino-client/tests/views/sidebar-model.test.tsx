import { platform } from "nsh";
import { test } from "nsh/test";
import { TYPO } from "@morino/kit";
import type { WorkspaceBridgeSnapshot, WorkspaceSummary } from "morino-client/native";
import {
  activityGroups,
  filterProjects,
  flattenSearchResults,
  isHostConnected,
  isLocalHost,
  reorderKeys,
  rollupWorkspaceStatus,
  searchSidebarResults,
} from "@/shell/sidebar/model";
import { applyPreferencesSnapshot, monoFontStack, setWorkspaceSnapshotForTest, uiFontScale, uiFontStack, uiTypeStyle } from "@/state";
import { closeArchivesDialog, closeProjectActionDialog, openArchivesDialog, openProjectActionDialog } from "@/state/dialogs";
import { confirmDialog, dismissConfirmation, resetFeedbackForTest } from "@/surface/close/feedback";
import { executeDefaultAction } from "@/host/defaults";
import { isModalActionBlocked, isSurfaceBlocked } from "@/surface/guards/gates";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

function ws(key: string, projectId: string, overrides: Partial<WorkspaceSummary> = {}): WorkspaceSummary {
  return {
    key,
    hostKey: ":primary",
    projectId,
    title: key,
    projectTitle: "Alpha",
    rootPath: `/repo/${key}`,
    activity: "idle",
    selected: false,
    hostLabel: "This Mac",
    waiting: false,
    unread: false,
    attention: false,
    archived: false,
    branch: null,
    worktree: null,
    linkedWorktree: false,
    statusLight: "",
    ...overrides,
  };
}

function snapshot(): WorkspaceBridgeSnapshot {
  const alpha = ":primary::/repo/a";
  const archived = ":primary::/repo/old";
  return {
    connected: true,
    linkPhase: "connected",
    status: "observing",
    serverHostname: "mini-texas",
    selectedWorkspaceKey: "\"done\"",
    error: null,
    hosts: [],
    projects: [
      { id: alpha, hostKey: ":primary", title: "Alpha", archived: false, archivedWorkspaceCount: 0 },
    ],
    archivedProjects: [
      { id: archived, hostKey: ":primary", title: "Old", archived: true, archivedWorkspaceCount: 1 },
    ],
    archivedWorkspaces: [],
    archiveLoading: false,
    archiveError: null,
    archiveChips: [],
    archiveEntries: [],
    routeSyncSeq: 0,
    workspaces: [
      ws("done", alpha, { title: "Done", activity: "completed", unread: true, branch: "feature/unread" }),
      ws("error", alpha, { title: "Error", activity: "error", unread: true }),
      ws("run", alpha, { title: "Waiting", activity: "active", waiting: true, branch: "main", worktree: "/repo/worktrees/mytree" }),
      ws("idle", alpha, { title: "Idle", activity: "idle" }),
      ws("old-child", archived, { title: "Old Child", archived: false }),
    ],
  };
}

test("sidebar status rollup follows Rust Error > Running > Done > Normal precedence", () => {
  const snap = snapshot();
  const rows = snap.workspaces;
  check(rollupWorkspaceStatus(rows[0]!).activity === "done", "completed becomes done");
  check(rollupWorkspaceStatus(rows[0]!).unread, "completed carries unread");
  check(rollupWorkspaceStatus(rows[1]!).rank === 3, "error is strongest");
  check(rollupWorkspaceStatus(rows[2]!).activity === "running", "waiting maps to running");
  check(rollupWorkspaceStatus(rows[2]!).tone === "running", "active running tone");
  check(rollupWorkspaceStatus(rows[3]!).activity === "normal", "idle maps to normal");
  const cleared = ws("done", ":primary::/repo/a", {
    activity: "error",
    unread: true,
    statusLight: "normal",
  } as Partial<WorkspaceSummary>);
  check(rollupWorkspaceStatus(cleared).activity === "normal", "statusLight normal clears stale error");
  const attn = ws("attn", ":primary::/repo/a", {
    activity: "attention",
    attention: true,
  });
  check(rollupWorkspaceStatus(attn).tone === "running", "attention maps to running tone");
});

test("sidebar activity groups sort error, running, done, normal and keep archived projects with active children", () => {
  const snap = snapshot();
  const groups = activityGroups(snap, null, "");
  check(groups.map((group) => group.activity).join(",") === "error,running,done,normal", "status ordering");
  check(groups.flatMap((group) => group.rows).every((row) => !row.archived && row.key !== "old-child"), "archived project workspace leaked into activity");
  const projects = filterProjects(snap, null, "");
  check(projects.some((project) => project.id === ":primary::/repo/old"), "archived project with active child hidden");
});

test("sidebar search matches branch/worktree/project and groups workspace + panel results", () => {
  const snap = snapshot();
  check(filterProjects(snap, null, "feature/unread").length === 1, "branch search project match");
  const workspaceHits = searchSidebarResults(snap, "mytree", []).workspaces;
  check(workspaceHits.length === 1 && workspaceHits[0]!.key === "run", "worktree basename search");
  const results = flattenSearchResults(snap, "Done", [
    { id: "p1", pluginId: "sessions", kind: "session", resourceKey: "session:1", title: "Done", workspaceKey: "\"done\"", mountMode: "retained", dirty: false, status: "idle" },
  ]);
  check(results.some((entry) => entry.kind === "workspace") && results.some((entry) => entry.kind === "panel"), "search result groups missing");
});

test("sidebar reorder moves keys before/after target without mutating input", () => {
  const keys = ["a", "b", "c", "d"];
  check(reorderKeys(keys, "a", "c", false).join(",") === "b,a,c,d", "before target order");
  check(reorderKeys(keys, "a", "c", true).join(",") === "b,c,a,d", "after target order");
  check(keys.join(",") === "a,b,c,d", "input array mutated");
  check(reorderKeys(keys, "a", "a", false).join(",") === "a,b,c,d", "same-item reorder changed order");
});

test("multi-host helpers distinguish connected and local hosts", () => {
  const snap = snapshot();
  check(isHostConnected(snap, ":primary"), "no hosts falls back to snapshot.connected");
  check(isLocalHost(snap, ":primary"), "no hosts defaults to local");

  const multi: WorkspaceBridgeSnapshot = {
    ...snap,
    connected: true,
    hosts: [
      {
        key: ":primary",
        label: "This Mac",
        primary: true,
        connected: true,
        connecting: false,
        hostname: "mac",
        error: null,
        phase: "connected",
        endpointKind: "local",
        endpointAddress: "/tmp/local.sock",
        canManageHost: true,
        canManagePairing: false,
        reconnectActive: false,
        pairedDeviceCount: 0,
        hostIndex: 0,
        isLocal: true,
        isAttached: false,
        canEditHostName: true,
      },
      {
        key: "remote-1",
        label: "fedora-texas",
        primary: false,
        connected: false,
        connecting: false,
        hostname: "fedora-texas",
        error: "offline",
        phase: "disconnected",
        endpointKind: "pairedTls",
        endpointAddress: "10.0.0.2:7777",
        canManageHost: true,
        canManagePairing: true,
        reconnectActive: false,
        pairedDeviceCount: 1,
        hostIndex: 1,
        isLocal: false,
        isAttached: false,
        canEditHostName: false,
      },
    ],
  };
  check(isHostConnected(multi, ":primary"), "primary host is connected");
  check(!isHostConnected(multi, "remote-1"), "offline remote host is disconnected");
  check(!isHostConnected(multi, "missing"), "unknown host is disconnected");
  check(isLocalHost(multi, ":primary"), "primary host is local");
  check(!isLocalHost(multi, "remote-1"), "pairedTls host is remote");
  check(!isLocalHost(multi, "missing"), "unknown host is not local");
});

test("ui font stack, mono stack, and uiTypeStyle scale reactively with preferences", () => {
  applyPreferencesSnapshot({
    appearance: "light",
    settingsShortcut: "cmd+,",
    sidebarShortcut: "cmd+b",
    inspectorShortcut: "cmd+shift+i",
    saveShortcut: "cmd+s",
    preset: "original",
    themeIntensity: 5,
    locale: "en-US",
    materialEnabled: false,
    materialIntensity: 72,
    uiFontFamily: "Inter",
    uiFontStack: "Inter, system-ui",
    uiFontScale: 16 / 14,
    uiFontSize: 16,
    terminalFontFamily: "JetBrains Mono",
    terminalFontStack: "\"JetBrains Mono\", \"Hack Nerd Font Mono\", \"Noto Sans SC\", monospace",
    terminalFontSize: 13,
    fileFontFamily: "Fira Code",
    fileFontStack: "\"Fira Code\", \"Hack Nerd Font Mono\", \"Noto Sans SC\", monospace",
    fileFontSize: 13,
    lineHeightScale: 1.2,
    syntaxLight: "",
    syntaxDark: "",
  });
  check(uiFontStack() === "Inter, system-ui", "uiFontStack uses resolved stack");
  check(
    monoFontStack() === "\"Fira Code\", \"Hack Nerd Font Mono\", \"Noto Sans SC\", monospace",
    "monoFontStack uses resolved file stack",
  );
  check(Math.abs(uiFontScale() - 16 / 14) < 1e-6, "uiFontScale reflects custom UI font size");
  const platformScale = platform.desktop ? 1 : 1.15;
  const wsStyle = uiTypeStyle("workspace", { fontWeight: 520 });
  check(wsStyle.fontFamily === "Inter, system-ui", "uiTypeStyle carries uiFontStack");
  check(
    Math.abs(Number(wsStyle.fontSize) - TYPO.workspace.size * (16 / 14) * platformScale) < 1e-4,
    "uiTypeStyle scales fontSize",
  );
  check(
    Math.abs(Number(wsStyle.lineHeight) - TYPO.workspace.lineHeight * (16 / 14) * platformScale) < 1e-4,
    "uiTypeStyle scales lineHeight",
  );
  check(wsStyle.fontWeight === 520, "uiTypeStyle preserves extra style");

  applyPreferencesSnapshot({
    appearance: "light",
    settingsShortcut: "cmd+,",
    sidebarShortcut: "cmd+b",
    inspectorShortcut: "cmd+shift+i",
    saveShortcut: "cmd+s",
    preset: "original",
    themeIntensity: 5,
    locale: "en-US",
    materialEnabled: false,
    materialIntensity: 72,
    uiFontFamily: "system-ui",
    uiFontStack: "system-ui",
    uiFontScale: 1,
    uiFontSize: 14,
    terminalFontFamily: "Hack Nerd Font Mono",
    terminalFontStack: "\"Hack Nerd Font Mono\", \"Noto Sans SC\", monospace",
    terminalFontSize: 12,
    fileFontFamily: "Hack Nerd Font Mono",
    fileFontStack: "\"Hack Nerd Font Mono\", \"Noto Sans SC\", monospace",
    fileFontSize: 12,
    lineHeightScale: 1.2,
    syntaxLight: "",
    syntaxDark: "",
  });
});

test("modal-submitted shell actions pass when project/archive modal is open but remain blocked by confirmations", async () => {
  const snap = snapshot();
  setWorkspaceSnapshotForTest(snap);
  resetFeedbackForTest();
  try {
    // Open project action dialog -> surface blocked, modal action allowed (dispatches through to MorinoRuntime)
    openProjectActionDialog({ kind: "rename-workspace", workspaceKey: "\"done\"", title: "Done" });
    check(isSurfaceBlocked(), "projectActionDialog blocks background surface");
    check(!isModalActionBlocked(), "projectActionDialog does not block its own submit");
    // Background host action must still be blocked
    check(!(await executeDefaultAction({ type: "FocusPanel", resource: "p1" })), "background focus stays blocked");

    // Blocking confirmation modal MUST block modal-confirm shell actions too
    const pending = confirmDialog("Confirm", "body");
    check(isModalActionBlocked(), "confirmation dialog blocks modal actions");
    check(!(await executeDefaultAction({ type: "RenameWorkspace", workspaceKey: "\"done\"", title: "New" })), "rename blocked by confirmation");
    check(!(await executeDefaultAction({ type: "RenameProject", projectId: ":primary::/repo/a", title: "New" })), "rename project blocked by confirmation");
    check(!(await executeDefaultAction({ type: "RemoveProject", projectId: ":primary::/repo/a" })), "remove project blocked by confirmation");
    check(!(await executeDefaultAction({ type: "CreateWorkspace", projectId: ":primary::/repo/a", title: "New" })), "create workspace blocked by confirmation");
    check(!(await executeDefaultAction({ type: "RestoreWorkspace", workspaceKey: "\"done\"" })), "restore workspace blocked by confirmation");
    dismissConfirmation();
    await pending;

    // Archive dialog open alone does not block RestoreWorkspace at the gate
    closeProjectActionDialog();
    openArchivesDialog();
    check(isSurfaceBlocked() && !isModalActionBlocked(), "archive modal only blocks background surface");
    closeArchivesDialog();
  } finally {
    closeProjectActionDialog();
    closeArchivesDialog();
    resetFeedbackForTest();
    setWorkspaceSnapshotForTest(null);
  }
});
