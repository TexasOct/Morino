import { open, test } from "nsh/test";
import type { WorkspaceBridgeSnapshot } from "morino-client/native";
import {
  archiveProjection,
  deriveRepoFolder,
  expandPreviewPath,
  filterBranches,
  resolveTypedPath,
  validateRegistryName,
  validateWorkspaceName,
} from "@/projects/lifecycle";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("project and workspace naming validation matches Rust rules", () => {
  check(validateRegistryName("Alpha") === "ok", "valid name rejected");
  check(validateRegistryName("") === "empty", "empty name classification");
  check(validateRegistryName(" Alpha ") === "invalid", "untrimmed name accepted");
  check(validateRegistryName("a".repeat(257)) === "invalid", "too-long name accepted");
  check(validateRegistryName("bad\u0007name") === "invalid", "control character accepted");
  check(validateRegistryName("😀".repeat(64)) === "ok", "256-byte unicode name rejected");
  const snapshot = {
    connected: true, linkPhase: "connected", status: "observing", serverHostname: null,
    selectedWorkspaceKey: "\"a\"", error: null, hosts: [], projects: [], archivedProjects: [],
    archivedWorkspaces: [], archiveLoading: false, archiveError: null, archiveChips: [], archiveEntries: [],
    workspaces: [
      { key: "\"a\"", hostKey: ":primary", projectId: "p", title: "A", projectTitle: "P", rootPath: "/a", activity: "idle", statusLight: "normal", selected: true, hostLabel: null, waiting: false, unread: false, attention: false, archived: false, branch: null, worktree: null, linkedWorktree: false },
      { key: "\"b\"", hostKey: ":primary", projectId: "p", title: "B", projectTitle: "P", rootPath: "/b", activity: "idle", statusLight: "normal", selected: false, hostLabel: null, waiting: false, unread: false, attention: false, archived: false, branch: null, worktree: null, linkedWorktree: false },
    ],
  } satisfies WorkspaceBridgeSnapshot;
  check(validateWorkspaceName(snapshot, "\"a\"", "B") === "duplicate", "duplicate workspace name accepted");
  check(validateWorkspaceName(snapshot, "\"missing\"", "C") === "unavailable", "missing workspace accepted");
  check(validateWorkspaceName(snapshot, "\"a\"", "C") === "ok", "valid rename rejected");
});

test("add-project path and clone helpers mirror Rust input handling", () => {
  check(resolveTypedPath("~/repo", "/Users/me") === "/Users/me/repo", "tilde path not expanded");
  check(resolveTypedPath("relative/path", "/Users/me") === null, "relative path accepted");
  check(deriveRepoFolder("git@host:org/morino.git") === "morino", "ssh repo folder derivation");
  check(deriveRepoFolder("https://example.com/team/app/") === "app", "https repo folder derivation");
  check(expandPreviewPath("/tmp/projects/", "demo") === "/tmp/projects/demo", "path preview join");
  const branches = filterBranches(["refs/heads/main", "origin/main", "refs/tags/v1", "main", "feature/x", "HEAD"], "main");
  check(branches.map((entry) => entry.name).join(",") === "main,feature/x", "branch filtering/current order");
  check(branches[0]!.current === true, "current branch not flagged");
});

test("archive projection groups hosts and searches workspace/project/host", () => {
  const snapshot = {
    connected: true, linkPhase: "connected", status: "observing", serverHostname: "mac",
    selectedWorkspaceKey: null, error: null,
    hosts: [
      { key: ":primary", label: "This Mac", primary: true, connected: true, connecting: false, hostname: "mac", error: null, phase: "connected", endpointKind: "local", endpointAddress: "/tmp/daemon.sock", canManageHost: true, canManagePairing: true, reconnectActive: false, pairedDeviceCount: 0, hostIndex: 0, isLocal: true, isAttached: false, canEditHostName: true },
    ],
    projects: [], archivedProjects: [],
    archiveLoading: false, archiveError: null, archiveChips: [], archiveEntries: [],
    archivedWorkspaces: [
      { key: "\"old\"", hostKey: ":primary", projectId: ":primary::/repo/a", title: "Old Feature", projectTitle: "Alpha", rootPath: "/repo/a", activity: "idle", statusLight: "normal", selected: false, hostLabel: "This Mac", waiting: false, unread: false, attention: false, archived: true, branch: null, worktree: null, linkedWorktree: false },
    ],
    workspaces: [],
  } satisfies WorkspaceBridgeSnapshot;
  const all = archiveProjection(snapshot, "");
  check(all.entries.length === 1 && all.chips.length === 1 && all.chips[0]!.count === 1, "archive projection missing entries/chips");
  check(archiveProjection(snapshot, "alpha").entries.length === 1, "project search failed");
  check(archiveProjection(snapshot, "nomatch").entries.length === 0, "archive search ignored query");
  check(archiveProjection(snapshot, "mac").entries.length === 1, "host search failed");
});

test("add-project tabs expose Existing, Clone and New folder flows", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:session-mounts-1");
  await app.press("id:sidebar-add-project");
  await app.waitFor("id:add-project-tab-existing");
  await app.waitFor("id:add-project-path");
  await app.press("id:add-project-tab-clone");
  await app.waitFor("id:add-project-clone-url");
  await app.waitFor("id:add-project-parent");
  await app.waitFor("id:add-project-folder-name");
  await app.press("id:add-project-tab-new-folder");
  await app.waitFor("id:add-project-parent");
  await app.waitFor("id:add-project-folder-name");
  await app.press("id:add-project-cancel");
  await app.waitFor("id:add-project-dialog", { state: "gone" });
});
