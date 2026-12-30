import { open, test } from "nsh/test";
import type { WorkspaceBridgeSnapshot } from "morino-client/native";
import {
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
    connected: true,
    linkPhase: "connected",
    status: "observing",
    serverHostname: null,
    selectedWorkspaceKey: "\"a\"",
    error: null,
    hosts: [],
    projects: [],
    archivedProjects: [],
    archivedWorkspaces: [],
    archiveLoading: false,
    archiveError: null,
    archiveChips: [],
    archiveEntries: [],
    routeSyncSeq: 0,
    workspaces: [
      {
        key: "\"a\"",
        hostKey: ":primary",
        projectId: "p",
        title: "A",
        projectTitle: "P",
        rootPath: "/a",
        activity: "idle",
        statusLight: "normal",
        selected: true,
        hostLabel: null,
        waiting: false,
        unread: false,
        attention: false,
        archived: false,
        branch: null,
        worktree: null,
        linkedWorktree: false,
      },
      {
        key: "\"b\"",
        hostKey: ":primary",
        projectId: "p",
        title: "B",
        projectTitle: "P",
        rootPath: "/b",
        activity: "idle",
        statusLight: "normal",
        selected: false,
        hostLabel: null,
        waiting: false,
        unread: false,
        attention: false,
        archived: false,
        branch: null,
        worktree: null,
        linkedWorktree: false,
      },
    ],
  } satisfies WorkspaceBridgeSnapshot;
  check(validateWorkspaceName(snapshot, "\"a\"", "B") === "ok", "duplicate workspace name must match Rust rules");
  check(validateWorkspaceName(snapshot, "\"missing\"", "C") === "unavailable", "missing workspace accepted");
  check(validateWorkspaceName(snapshot, "\"a\"", "C") === "ok", "valid rename rejected");
});

test("add-project path and clone helpers mirror Rust input handling", () => {
  check(resolveTypedPath("~/repo", "/Users/me") === "/Users/me/repo", "tilde path not expanded");
  check(resolveTypedPath("relative/path", "/Users/me") === null, "relative path accepted");
  check(deriveRepoFolder("git@host:org/morino.git") === "morino", "ssh repo folder derivation");
  check(deriveRepoFolder("https://example.com/team/app/") === "app", "https repo folder derivation");
  check(expandPreviewPath("/tmp/projects/", "demo") === "/tmp/projects/demo", "path preview join");
  const branches = filterBranches(
    ["refs/heads/main", "origin/main", "refs/tags/v1", "main", "feature/x", "HEAD"],
    "main",
  );
  check(branches.map((entry) => entry.name).join(",") === "main,feature/x", "branch filtering/current order");
  check(branches[0]!.current === true, "current branch not flagged");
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

test("closing add-project dialog during git clone keeps UI unblocked and ignores stale failure", async () => {
  const resolvers: Array<(value: string | null) => void> = [];
  const app = await open("./fixtures/SidebarHarness.tsx", {
    width: 900,
    height: 700,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoRuntime.browseHostDirectories": async () =>
          JSON.stringify({ ok: false, error: "Not connected", entries: [] }),
        "MorinoRuntime.cloneProjectRepository": () =>
          new Promise<string | null>((resolve) => {
            resolvers.push(resolve);
          }),
      },
    },
  });

  await app.waitFor("id:sidebar-add-project");
  await app.press("id:sidebar-add-project");
  await app.waitFor("id:add-project-dialog");
  await app.press("id:add-project-tab-clone");
  await app.type("id:add-project-clone-url", "https://github.com/example/repo.git");
  await app.type("id:add-project-parent", "/tmp/work");
  await app.press("id:add-project-submit");
  await app.waitUntil(() => resolvers.length === 1);
  check(
    app.accessibility("id:add-project-submit")?.disabled === true,
    "submit should be disabled while clone is in flight",
  );

  // Closing while cloning must dismiss cleanly and release occlusion.
  await app.press("id:add-project-cancel");
  await app.waitFor("id:add-project-dialog", { state: "gone" });

  // Main UI stays responsive: reopening works immediately and submit is not stuck busy.
  await app.press("id:sidebar-add-project");
  await app.waitFor("id:add-project-dialog");
  check(
    app.accessibility("id:add-project-submit")?.disabled !== true,
    "reopened dialog must not stay stuck busy",
  );

  // Stale failure from the backgrounded clone must not poison the reopened dialog.
  resolvers[0]!(null);
  await app.wait(60);
  check(app.count("id:add-project-error") === 0, "stale clone failure leaked into reopened dialog");
  check(app.count("id:add-project-dialog") === 1, "reopened dialog must remain open");

  // Active clone completing successfully closes the dialog with no error.
  await app.press("id:add-project-tab-clone");
  await app.type("id:add-project-clone-url", "https://github.com/example/repo.git");
  await app.type("id:add-project-parent", "/tmp/work");
  await app.press("id:add-project-submit");
  await app.waitUntil(() => resolvers.length === 2);
  resolvers[1]!("~/work/repo");
  await app.waitFor("id:add-project-dialog", { state: "gone" });
});

test("add-project modal submits via Input onSubmit in existing and new-folder modes", async () => {
  const addCalls: Array<{ path: string; hostKey: string | null | undefined }> = [];
  const createCalls: Array<{ parent: string; name: string; hostKey: string | null | undefined }> = [];
  const app = await open("./fixtures/SidebarHarness.tsx", {
    width: 900,
    height: 700,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoRuntime.browseHostDirectories": async () =>
          JSON.stringify({ ok: false, error: "Not connected", entries: [] }),
        "MorinoRuntime.addProject": (path: string, hostKey?: string | null) => {
          addCalls.push({ path, hostKey });
          return true;
        },
        "MorinoRuntime.createProjectFolder": async (
          parent: string,
          name: string,
          hostKey?: string | null,
        ) => {
          createCalls.push({ parent, name, hostKey });
          return `${parent}/${name}`;
        },
      },
    },
  });

  await app.waitFor("id:sidebar-add-project");
  await app.press("id:sidebar-add-project");
  await app.waitFor("id:add-project-dialog");
  await app.type("id:add-project-path", "/Users/dev/Workspace/Demo");
  await app.submit("id:add-project-path");
  await app.waitFor("id:add-project-dialog", { state: "gone" });
  check(
    addCalls.length === 1 && addCalls[0]!.path === "/Users/dev/Workspace/Demo",
    `expected addProject submit, got ${JSON.stringify(addCalls)}`,
  );

  await app.press("id:sidebar-add-project");
  await app.waitFor("id:add-project-dialog");
  await app.press("id:add-project-tab-new-folder");
  await app.type("id:add-project-parent", "/tmp/work");
  await app.type("id:add-project-folder-name", "fresh-app");
  await app.submit("id:add-project-folder-name");
  await app.waitFor("id:add-project-dialog", { state: "gone" });
  check(
    createCalls.length === 1 &&
      createCalls[0]!.parent === "/tmp/work" &&
      createCalls[0]!.name === "fresh-app",
    `expected createProjectFolder submit, got ${JSON.stringify(createCalls)}`,
  );
});
