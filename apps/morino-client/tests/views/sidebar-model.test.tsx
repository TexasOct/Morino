import { test } from "nsh/test";
import type { WorkspaceBridgeSnapshot, WorkspaceSummary } from "morino-client/native";
import {
  activityGroups,
  filterProjects,
  flattenSearchResults,
  reorderKeys,
  rollupWorkspaceStatus,
  searchSidebarResults,
} from "@/shell/sidebar/model";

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
