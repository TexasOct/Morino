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
