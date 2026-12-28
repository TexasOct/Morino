import { open, test } from "nsh/test";
import type { WorkspaceBridgeSnapshot } from "morino-client/native";
import { archiveProjection } from "@/projects/lifecycle";
import { asIconName } from "@morino/kit";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("asIconName keeps valid Rust semantic icon names instead of falling back to stack", () => {
  for (const name of [
    "message-square",
    "bot",
    "info-circle",
    "archive",
    "link",
    "unlink",
    "loader-circle",
    "ellipsis",
    "refresh-cw",
    "circle-check-big",
  ]) {
    check(asIconName(name) === name, `${name} fell back to ${asIconName(name)}`);
  }
});

test("archiveProjection uses Rust archiveEntries, chips, loading and error fields when present", () => {
  const snap = {
    connected: true,
    linkPhase: "connected",
    status: "observing",
    serverHostname: "mac",
    selectedWorkspaceKey: null,
    error: null,
    hosts: [],
    projects: [],
    workspaces: [],
    archivedProjects: [],
    archivedWorkspaces: [],
    archiveLoading: false,
    archiveError: null,
    archiveChips: [
      { idx: 0, key: ":local", name: "Mac", online: true },
      { idx: 1, key: "remote-1", name: "Box", online: false },
    ],
    archiveEntries: [
      { key: "k1", name: "Alpha Task", project: "Alpha", hostIdx: 0, hostKey: ":local", hostName: "Mac", hostOnline: true },
      { key: "k2", name: "Beta Task", project: "Beta", hostIdx: 1, hostKey: "remote-1", hostName: "Box", hostOnline: false },
    ],
    routeSyncSeq: 0,
  } as WorkspaceBridgeSnapshot;
  const all = archiveProjection(snap);
  check(all.entries.length === 2 && all.chips.length === 2 && !all.loading, "all entries");
  const filtered = archiveProjection(snap, "beta", "remote-1");
  check(filtered.entries.length === 1 && !filtered.entries[0]!.online, "filtered offline entry");
});

test("archive projection groups hosts and searches workspace/project/host", () => {
  const snapshot = {
    connected: true,
    linkPhase: "connected",
    status: "observing",
    serverHostname: "mac",
    selectedWorkspaceKey: null,
    error: null,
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
    projects: [],
    archivedProjects: [],
    archiveLoading: false,
    archiveError: null,
    archiveChips: [],
    archiveEntries: [],
    routeSyncSeq: 0,
    archivedWorkspaces: [
      {
        key: "\"old\"",
        hostKey: ":primary",
        projectId: ":primary::/repo/a",
        title: "Old Feature",
        projectTitle: "Alpha",
        rootPath: "/repo/a",
        activity: "idle",
        statusLight: "normal",
        selected: false,
        hostLabel: "This Mac",
        waiting: false,
        unread: false,
        attention: false,
        archived: true,
        branch: null,
        worktree: null,
        linkedWorktree: false,
      },
    ],
    workspaces: [],
  } satisfies WorkspaceBridgeSnapshot;
  const all = archiveProjection(snapshot, "");
  check(
    all.entries.length === 1 && all.chips.length === 1 && all.chips[0]!.count === 1,
    "archive projection missing entries/chips",
  );
  check(archiveProjection(snapshot, "alpha").entries.length === 1, "project search failed");
  check(archiveProjection(snapshot, "nomatch").entries.length === 0, "archive search ignored query");
  check(archiveProjection(snapshot, "mac").entries.length === 1, "host search failed");
});

test("archive modal filters by host, disables offline restore and resets on Escape", async () => {
  const app = await open("./fixtures/ArchiveHarness.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("id:archive-dialog");
  await app.waitFor("id:archive-host-chip-all");
  await app.waitFor("id:archive-host-chip-remote");
  await app.waitFor("id:archive-restore-ws-online");
  await app.press("id:archive-host-chip-remote");
  await app.waitFor("id:archive-restore-ws-offline");
  const offline = app.accessibility("id:archive-restore-ws-offline");
  if (!offline?.disabled) throw new Error("offline restore must be disabled");
  await app.press("id:archive-host-chip-all");
  await app.type("id:archive-dialog-search", "missing-title");
  await app.waitFor("id:archive-dialog-empty");
  await app.keyboard.press("escape");
  await app.waitFor("id:archive-dialog", { state: "gone" });
});
