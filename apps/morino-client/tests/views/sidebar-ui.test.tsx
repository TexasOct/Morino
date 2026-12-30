import { open, test } from "nsh/test";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("sidebar toggles project collapse and propagates live UI font family and scale", async () => {
  const app = await open("./fixtures/SidebarHarness.tsx", { width: 900, height: 700, platform: "macos" });
  await app.waitFor("id:sidebar");
  await app.waitFor("id:sidebar-workspace-\"ws-local\"");
  await app.waitFor("id:sidebar-workspace-\"ws-remote\"");

  // Collapse and expand local project
  await app.press("id:sidebar-project-header-:primary::/repo/local");
  await app.waitFor("id:sidebar-workspace-\"ws-local\"", { state: "gone" });
  await app.press("id:sidebar-project-header-:primary::/repo/local");
  await app.waitFor("id:sidebar-workspace-\"ws-local\"");

  // Verify live font family & scale updates
  const initialSize = Number(app.texts("id:ui-ws-size").join("").trim());
  await app.press("id:apply-custom-font");
  await app.waitFor("id:ui-font-stack");
  const stack = app.texts("id:ui-font-stack").join("").trim();
  const scaledSize = Number(app.texts("id:ui-ws-size").join("").trim());
  check(stack === "Inter, system-ui", `expected Inter, system-ui stack, got ${stack}`);
  check(scaledSize > initialSize, `expected scaled font size ${scaledSize} > ${initialSize}`);
});

test("sidebar project and workspace menus guard Open in Finder to local hosts and disable offline workspace", async () => {
  const app = await open("./fixtures/SidebarHarness.tsx", { width: 900, height: 700, platform: "macos" });
  await app.waitFor("id:sidebar-project-header-:primary::/repo/local");

  // Local project context menu shows Open in Finder
  await app.rightClick("id:sidebar-project-header-:primary::/repo/local");
  await app.waitFor("id:sidebar-project-reveal");
  await app.keyboard.press("escape");
  await app.waitFor("id:sidebar-project-reveal", { state: "gone" });

  // Remote project context menu hides Open in Finder
  await app.rightClick("id:sidebar-project-header-remote-1::/repo/remote");
  await app.waitFor("id:sidebar-project-copy-path");
  check(app.count("id:sidebar-project-reveal") === 0, "remote project menu must hide Open in Finder");
  await app.keyboard.press("escape");
  await app.waitFor("id:sidebar-project-copy-path", { state: "gone" });

  // Offline remote workspace button is disabled
  const remoteNode = app.accessibility("id:sidebar-workspace-\"ws-remote\"");
  check(remoteNode?.disabled === true, "offline remote workspace row must be disabled");
  // Local connected workspace button remains enabled
  const localNode = app.accessibility("id:sidebar-workspace-\"ws-local\"");
  check(localNode?.disabled !== true, "connected local workspace row must stay enabled");
});

test("host selector menu hides workspace counts, omits checkmark column, and switches selection", async () => {
  const app = await open("./fixtures/SidebarHarness.tsx", { width: 900, height: 700, platform: "macos" });
  await app.waitFor("id:host-pill");
  check(app.count("id:host-pill") === 1, "sidebar owns the single host pill");
  const checkHostPillInsideSidebar = () => {
    const sidebarBox = app.layout("id:sidebar");
    const pillBox = app.layout("id:host-pill");
    check(Boolean(sidebarBox && pillBox), "sidebar and host-pill layouts must exist");
    check(
      pillBox!.x + pillBox!.width <= sidebarBox!.x + sidebarBox!.width + 0.5,
      `host-pill right edge (${pillBox!.x + pillBox!.width}) overflows sidebar (${sidebarBox!.x + sidebarBox!.width})`,
    );
  };
  checkHostPillInsideSidebar();
  await app.press("id:host-pill");
  await app.waitFor("id:host-menu-all");
  await app.waitFor("id:host-menu-item-:primary");
  await app.waitFor("id:host-menu-item-remote-1");
  await app.waitFor("id:host-manage-open");

  const allTexts = app.texts("id:host-menu-all").map((s) => s.trim());
  const localTexts = app.texts("id:host-menu-item-:primary").map((s) => s.trim());
  const remoteTexts = app.texts("id:host-menu-item-remote-1").map((s) => s.trim());
  for (const text of [...allTexts, ...localTexts, ...remoteTexts]) {
    check(!/^\d+$/.test(text), `host menu row must not show trailing workspace count, got ${JSON.stringify(text)}`);
  }

  check(app.accessibility("id:host-menu-all")?.checked === "true", "all hosts starts selected");
  await app.press("id:host-menu-item-remote-1");
  await app.waitFor("id:host-menu-all", { state: "gone" });
  checkHostPillInsideSidebar();

  await app.press("id:host-pill");
  await app.waitFor("id:host-menu-item-remote-1");
  check(app.accessibility("id:host-menu-item-remote-1")?.checked === "true", "remote host becomes selected");
  check(app.accessibility("id:host-menu-all")?.checked !== "true", "all hosts is deselected");
  await app.keyboard.press("escape");
  await app.waitFor("id:host-menu-item-remote-1", { state: "gone" });
});

test("sidebar rename, create, remove, and archive actions execute end-to-end and surface failures", async () => {
  const calls: string[] = [];
  let shouldSucceed = true;
  const app = await open("./fixtures/SidebarHarness.tsx", {
    width: 900,
    height: 700,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoRuntime.renameWorkspace": (key: string, title: string) => {
          calls.push(`renameWorkspace:${key}:${title}`);
          return shouldSucceed;
        },
        "MorinoRuntime.renameProject": (id: string, title: string) => {
          calls.push(`renameProject:${id}:${title}`);
          return shouldSucceed;
        },
        "MorinoRuntime.removeProject": (id: string) => {
          calls.push(`removeProject:${id}`);
          return shouldSucceed;
        },
        "MorinoRuntime.createWorkspace": (id: string, title: string) => {
          calls.push(`createWorkspace:${id}:${title}`);
          return shouldSucceed;
        },
        "MorinoRuntime.archiveWorkspace": (key: string, archived: boolean) => {
          calls.push(`archiveWorkspace:${key}:${archived}`);
          return shouldSucceed;
        },
        "MorinoRuntime.refreshArchives": () => true,
      },
    },
  });
  await app.waitFor("id:sidebar-workspace-\"ws-local\"");

  // 1. Rename workspace succeeds through ProjectActionModal
  await app.rightClick("id:sidebar-workspace-\"ws-local\"");
  await app.waitFor("id:sidebar-workspace-rename");
  await app.press("id:sidebar-workspace-rename");
  await app.waitFor("id:project-action-dialog");
  await app.clear("id:project-action-input");
  await app.type("id:project-action-input", "Renamed WS");
  await app.press("id:project-action-confirm");
  await app.waitFor("id:project-action-dialog", { state: "gone" });
  check(calls.includes(`renameWorkspace:"ws-local":Renamed WS`), `expected renameWorkspace call, got ${JSON.stringify(calls)}`);

  // 2. Rename project succeeds
  await app.rightClick("id:sidebar-project-header-:primary::/repo/local");
  await app.waitFor("id:sidebar-project-rename");
  await app.press("id:sidebar-project-rename");
  await app.waitFor("id:project-action-dialog");
  await app.clear("id:project-action-input");
  await app.type("id:project-action-input", "Renamed App");
  await app.press("id:project-action-confirm");
  await app.waitFor("id:project-action-dialog", { state: "gone" });
  check(calls.includes("renameProject::primary::/repo/local:Renamed App"), `expected renameProject call, got ${JSON.stringify(calls)}`);

  // 3. Create workspace from project menu succeeds
  await app.rightClick("id:sidebar-project-header-:primary::/repo/local");
  await app.waitFor("id:sidebar-project-new-workspace");
  await app.press("id:sidebar-project-new-workspace");
  await app.waitFor("id:project-action-dialog");
  await app.type("id:project-action-input", "Feature WS");
  await app.press("id:project-action-confirm");
  await app.waitFor("id:project-action-dialog", { state: "gone" });
  check(calls.includes("createWorkspace::primary::/repo/local:Feature WS"), `expected createWorkspace call, got ${JSON.stringify(calls)}`);

  // 4. Remove project confirmation executes
  await app.rightClick("id:sidebar-project-header-:primary::/repo/local");
  await app.waitFor("id:sidebar-project-remove");
  await app.press("id:sidebar-project-remove");
  await app.waitFor("id:project-action-dialog");
  await app.press("id:project-action-confirm");
  await app.waitFor("id:project-action-dialog", { state: "gone" });
  check(calls.includes("removeProject::primary::/repo/local"), `expected removeProject call, got ${JSON.stringify(calls)}`);

  // 5. Archive workspace from workspace menu executes
  await app.rightClick("id:sidebar-workspace-\"ws-local\"");
  await app.waitFor("id:sidebar-workspace-archive");
  await app.press("id:sidebar-workspace-archive");
  await app.waitFor("id:sidebar-workspace-archive", { state: "gone" });
  check(calls.includes(`archiveWorkspace:"ws-local":true`), `expected archiveWorkspace call, got ${JSON.stringify(calls)}`);

  // 6. Failed rename keeps dialog open and shows error
  shouldSucceed = false;
  await app.rightClick("id:sidebar-workspace-\"ws-local\"");
  await app.waitFor("id:sidebar-workspace-rename");
  await app.press("id:sidebar-workspace-rename");
  await app.waitFor("id:project-action-dialog");
  await app.clear("id:project-action-input");
  await app.type("id:project-action-input", "Will Fail");
  await app.press("id:project-action-confirm");
  await app.waitFor("id:project-action-error");
  check(app.count("id:project-action-dialog") === 1, "failed rename must keep dialog open");
});

test("add-project modal host picker lists hosts, disables offline hosts, and forwards hostKey", async () => {
  const addCalls: Array<{ path: string; hostKey: string | null | undefined }> = [];
  const app = await open("./fixtures/SidebarHarness.tsx", {
    width: 900,
    height: 700,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoRuntime.addProject": (path: string, hostKey?: string | null) => {
          addCalls.push({ path, hostKey });
          return true;
        },
        "MorinoRuntime.browseHostDirectories": async () =>
          JSON.stringify({ ok: false, error: "Not connected", entries: [] }),
      },
    },
  });
  await app.waitFor("id:sidebar-add-project");
  await app.press("id:sidebar-add-project");
  await app.waitFor("id:add-project-dialog");
  await app.waitFor("id:add-project-host-picker");

  await app.press("id:add-project-host-picker");
  await app.waitFor("id:add-project-host-item-:primary");
  await app.waitFor("id:add-project-host-item-remote-1");
  check(app.accessibility("id:add-project-host-item-:primary")?.disabled !== true, "connected host is enabled");
  check(app.accessibility("id:add-project-host-item-remote-1")?.disabled === true, "offline host is disabled");
  await app.press("id:add-project-host-item-:primary");
  await app.waitFor("id:add-project-host-item-:primary", { state: "gone" });

  await app.type("id:add-project-path", "/repo/new");
  await app.press("id:add-project-submit");
  await app.waitFor("id:add-project-dialog", { state: "gone" });
  check(addCalls.length === 1, `expected 1 addProject call, got ${JSON.stringify(addCalls)}`);
  check(addCalls[0]!.path === "/repo/new", `expected /repo/new, got ${addCalls[0]!.path}`);
  check(addCalls[0]!.hostKey === ":primary", `expected hostKey :primary, got ${String(addCalls[0]!.hostKey)}`);
});

test("add-project modal browses host directories, seeds default parent, and opens clicked row", async () => {
  const addCalls: Array<{ path: string; hostKey: string | null | undefined }> = [];
  const browseCalls: Array<{ query: string; hostKey: string | null | undefined }> = [];
  const app = await open("./fixtures/SidebarHarness.tsx", {
    width: 900,
    height: 700,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoRuntime.addProject": (path: string, hostKey?: string | null) => {
          addCalls.push({ path, hostKey });
          return true;
        },
        "MorinoRuntime.browseHostDirectories": async (query: string, _limit?: number | null, hostKey?: string | null) => {
          browseCalls.push({ query, hostKey });
          return JSON.stringify({
            ok: true,
            homeDir: "/Users/dev",
            defaultParentDir: "/Users/dev/Workspace",
            entries: [
              {
                path: "/Users/dev/Workspace/Octarium",
                displayPath: "~/Workspace/Octarium",
                name: "Octarium",
                isGitRepo: true,
              },
              {
                path: "/Users/dev/Workspace/Notes",
                displayPath: "~/Workspace/Notes",
                name: "Notes",
                isGitRepo: false,
              },
            ],
          });
        },
      },
    },
  });
  await app.waitFor("id:sidebar-add-project");
  await app.press("id:sidebar-add-project");
  await app.waitFor("id:add-project-dialog");
  await app.waitFor("id:add-project-dir-0");
  await app.waitFor("id:add-project-dir-1");
  check(browseCalls.length >= 1, "expected browseHostDirectories call on open");
  check(browseCalls[0]!.hostKey === ":primary", `expected browse hostKey :primary, got ${String(browseCalls[0]!.hostKey)}`);

  await app.press("id:add-project-dir-0");
  await app.waitFor("id:add-project-dialog", { state: "gone" });
  check(addCalls.length === 1, `expected 1 addProject call from row click, got ${JSON.stringify(addCalls)}`);
  check(addCalls[0]!.path === "/Users/dev/Workspace/Octarium", `unexpected path: ${addCalls[0]!.path}`);
  check(addCalls[0]!.hostKey === ":primary", `unexpected hostKey: ${String(addCalls[0]!.hostKey)}`);
});

test("workspace rename submits on Enter, closes desktop ellipsis menu cleanly, and awaits async outcome", async () => {
  const calls: string[] = [];
  let resolvePending: ((ok: boolean) => void) | null = null;
  let nextResult: boolean | "pending" = true;
  const app = await open("./fixtures/SidebarHarness.tsx", {
    width: 900,
    height: 700,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoRuntime.renameWorkspace": (key: string, title: string) => {
          calls.push(`renameWorkspace:${key}:${title}`);
          if (nextResult === "pending") {
            return new Promise<boolean>((resolve) => {
              resolvePending = resolve;
            });
          }
          return Promise.resolve(nextResult);
        },
        "MorinoRuntime.renameProject": (id: string, title: string) => {
          calls.push(`renameProject:${id}:${title}`);
          return Promise.resolve(true);
        },
      },
    },
  });
  await app.waitFor("id:sidebar-workspace-\"ws-local\"");

  // 1. Opening from desktop workspace `...` menu, submitting via Enter, and ensuring menu does not pop back open
  await app.hover("id:sidebar-workspace-row-\"ws-local\"");
  await app.waitFor("id:sidebar-workspace-options-\"ws-local\"");
  await app.press("id:sidebar-workspace-options-\"ws-local\"");
  await app.waitFor("id:sidebar-workspace-rename");
  await app.press("id:sidebar-workspace-rename");
  await app.waitFor("id:project-action-dialog");
  await app.clear("id:project-action-input");
  await app.type("id:project-action-input", "Enter Renamed");
  await app.submit("id:project-action-input");
  await app.waitFor("id:project-action-dialog", { state: "gone" });
  await app.wait(60);
  check(calls.includes(`renameWorkspace:"ws-local":Enter Renamed`), `expected Enter renameWorkspace call, got ${JSON.stringify(calls)}`);
  check(app.count("id:sidebar-workspace-rename") === 0, "workspace ellipsis menu reopened after dialog closed");

  // 2. Desktop project `...` menu also stays closed after canceling rename dialog
  await app.hover("id:sidebar-project-:primary::/repo/local");
  await app.waitFor("id:sidebar-project-options-:primary::/repo/local");
  await app.press("id:sidebar-project-options-:primary::/repo/local");
  await app.waitFor("id:sidebar-project-rename");
  await app.press("id:sidebar-project-rename");
  await app.waitFor("id:project-action-dialog");
  await app.press("id:project-action-cancel");
  await app.waitFor("id:project-action-dialog", { state: "gone" });
  await app.wait(60);
  check(app.count("id:sidebar-project-rename") === 0, "project ellipsis menu reopened after dialog closed");

  // 3. Async pending rename keeps dialog busy, displays error on false, closes on true
  nextResult = "pending";
  await app.rightClick("id:sidebar-workspace-\"ws-local\"");
  await app.waitFor("id:sidebar-workspace-rename");
  await app.press("id:sidebar-workspace-rename");
  await app.waitFor("id:project-action-dialog");
  await app.clear("id:project-action-input");
  await app.type("id:project-action-input", "Async Fail");
  await app.submit("id:project-action-input");
  await app.waitUntil(() => resolvePending !== null);
  check(app.accessibility("id:project-action-confirm")?.disabled === true, "confirm must be disabled while async rename is pending");
  check(app.count("id:project-action-dialog") === 1, "dialog must stay open while async rename is pending");
  resolvePending!(false);
  resolvePending = null;
  await app.waitFor("id:project-action-error");
  check(app.count("id:project-action-dialog") === 1, "failed async rename must keep dialog open");

  await app.clear("id:project-action-input");
  await app.type("id:project-action-input", "Async OK");
  await app.submit("id:project-action-input");
  await app.waitUntil(() => resolvePending !== null);
  resolvePending!(true);
  resolvePending = null;
  await app.waitFor("id:project-action-dialog", { state: "gone" });
  check(calls.includes(`renameWorkspace:"ws-local":Async OK`), `expected Async OK call, got ${JSON.stringify(calls)}`);
});

test("mobile workspace ActionSheet dismisses before presenting rename dialog and submits on Enter", async () => {
  const calls: string[] = [];
  const app = await open("./fixtures/SidebarHarness.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
    modules: {
      "morino-client/native": {
        "MorinoRuntime.renameWorkspace": async (key: string, title: string) => {
          calls.push(`renameWorkspace:${key}:${title}`);
          return true;
        },
      },
    },
  });
  await app.waitFor("id:sidebar-workspace-options-\"ws-local\"");
  await app.press("id:sidebar-workspace-options-\"ws-local\"");
  await app.waitFor("id:sidebar-workspace-rename");
  await app.press("id:sidebar-workspace-rename");
  await app.waitFor("id:sidebar-workspace-rename", { state: "gone" });
  await app.waitFor("id:project-action-dialog");
  await app.clear("id:project-action-input");
  await app.type("id:project-action-input", "Mobile WS");
  await app.submit("id:project-action-input");
  await app.waitFor("id:project-action-dialog", { state: "gone" });
  check(calls.includes(`renameWorkspace:"ws-local":Mobile WS`), `expected Mobile WS rename call, got ${JSON.stringify(calls)}`);
});

test("sidebar search activates selected result on Input onSubmit", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("id:session-mounts-1");
  await app.press("id:toggle-sidebar-search");
  await app.waitFor("id:sidebar-search");
  await app.type("id:sidebar-search", "session");
  await app.waitFor("id:sidebar-search-results");
  await app.submit("id:sidebar-search");
  await app.waitFor("id:sidebar-search-results", { state: "gone" });
});
