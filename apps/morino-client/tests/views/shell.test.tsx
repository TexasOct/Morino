import { open, test } from "nsh/test";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("sidebar presentation switches Docked, Overlay and FullScreen without mutating docked visibility", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:session-mounts-1");
  await app.waitFor("id:sidebar");
  check(app.count("id:sidebar-overlay-panel") === 0, "docked width has no overlay");

  await app.setViewport(680, 780);
  check(app.count("id:sidebar-overlay-panel") === 0, "overlay sidebar starts hidden");
  await app.press("id:toggle-sidebar");
  await app.waitFor("id:sidebar-overlay-panel");
  await app.press("id:sidebar-overlay-scrim");
  await app.waitFor("id:sidebar-overlay-panel", { state: "gone" });

  await app.setViewport(480, 780);
  await app.waitFor("id:shell-titlebar-mobile");
  check(app.count("id:host-pill") === 0, "compact titlebar uses mobile row");
  check(app.count("id:sidebar-fullscreen-panel") === 0, "fullscreen sidebar starts hidden");
  await app.press("id:mobile-sidebar-trigger");
  await app.waitFor("id:sidebar-fullscreen-panel");
  check(app.layout("id:sidebar-fullscreen-panel")!.width >= 479, "fullscreen sidebar covers the window");
  await app.press("id:mobile-sidebar-close");
  await app.waitFor("id:sidebar-fullscreen-panel", { state: "gone" });

  await app.setViewport(1180, 780);
  await app.waitFor("id:sidebar");
  check(app.count("id:sidebar-overlay-panel") === 0, "docked sidebar remains visible with persisted state");
});

test("compact drawer fills the available viewport and exposes the sheet close action", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:session-mounts-1");
  await app.keyboard.press("mod+shift+i");
  await app.waitFor("id:right-drawer");
  await app.setViewport(680, 780);
  await app.waitFor("id:drawer-overlay-panel");
  const regularOverlay = app.layout("id:drawer-overlay-panel")!;
  check(regularOverlay.width < 560, "overlay drawer stays a desktop panel above compact width");
  await app.setViewport(480, 780);
  await app.waitFor("id:drawer-overlay-panel");
  const compactOverlay = app.layout("id:drawer-overlay-panel")!;
  check(compactOverlay.width >= 459, `compact drawer should fill viewport, got ${compactOverlay.width}`);
  await app.press("id:drawer-sheet-close");
  await app.waitFor("id:drawer-overlay-scrim", { state: "gone" });
});

test("sidebar add-project and archives controls open localized shell modals", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:session-mounts-1");
  await app.press("id:sidebar-add-project");
  await app.waitFor("id:add-project-dialog");
  await app.press("id:add-project-submit");
  await app.waitFor("id:add-project-error");
  await app.press("id:add-project-cancel");
  await app.waitFor("id:add-project-dialog", { state: "gone" });
  await app.press("id:sidebar-refresh");
  await app.waitFor("id:archive-dialog");
  await app.press("id:archive-dialog-close");
  await app.waitFor("id:archive-dialog", { state: "gone" });
});


test("shell modals block shortcuts and Escape dismisses the modal first", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:session-mounts-1");
  await app.press("id:sidebar-add-project");
  await app.waitFor("id:add-project-dialog");
  await app.keyboard.press("mod+shift+i");
  check(app.count("id:right-drawer") === 0, "inspector shortcut bypassed open add-project modal");
  await app.keyboard.press("escape");
  await app.waitFor("id:add-project-dialog", { state: "gone" });
  await app.keyboard.press("mod+shift+i");
  await app.waitFor("id:right-drawer");
  await app.press("id:toggle-drawer");
  await app.waitFor("id:right-drawer", { state: "gone" });

  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-back");
  await app.press("id:settings-back");
  await app.waitFor("id:sidebar-add-project");
  await app.press("id:sidebar-add-project");
  await app.waitFor("id:add-project-dialog");
  await app.keyboard.press("escape");
  await app.waitFor("id:add-project-dialog", { state: "gone" });

  await app.press("id:sidebar-refresh");
  await app.waitFor("id:archive-dialog");
  await app.keyboard.press("mod+shift+i");
  check(app.count("id:right-drawer") === 0, "inspector shortcut bypassed open archive modal");
  await app.keyboard.press("escape");
  await app.waitFor("id:archive-dialog", { state: "gone" });
});

test("shell modals notify RetainedLayer occlusion through the shared Dialog", async () => {
  const app = await open("./fixtures/ModalOcclusionHarness.tsx", { width: 900, height: 600 });
  await app.waitFor("clear");
  await app.press("id:modal-open-add");
  await app.waitFor("id:add-project-dialog");
  await app.waitFor("occluded");
  await app.press("id:add-project-cancel");
  await app.waitFor("clear");
  await app.press("id:modal-open-archives");
  await app.waitFor("id:archive-dialog");
  await app.waitFor("occluded");
  await app.press("id:archive-dialog-close");
  await app.waitFor("clear");
});

test("compact mobile header merges session title and opens left drawer from header icon", async () => {
  const app = await open("../../App.tsx", { width: 480, height: 780 });
  await app.waitFor("id:session-mounts-1");
  await app.waitFor("id:shell-titlebar-mobile");
  await app.waitFor("id:mobile-titlebar-title");
  check(app.count("id:pane-header") === 0, "compact session panel without subagents hides duplicate pane header");
  check(app.count("id:mobile-sidebar-trigger") === 1, "left sidebar button is visible");
  check(app.count("id:mobile-tab-count-trigger") === 1, "tab count button remains visible");
  check(app.count("id:mobile-add-tab-trigger") === 1, "add tab button remains visible");
  check(app.count("id:mobile-titlebar-tools") === 1, "tools drawer button remains visible");

  await app.press("id:mobile-sidebar-trigger");
  await app.waitFor("id:sidebar-fullscreen-panel");
  check(app.count("id:sidebar-search") === 1, "original fullscreen sidebar shows search bar");
  check(app.count("id:sidebar-view-switcher") === 1, "original fullscreen sidebar shows view switcher");
  check(app.count("id:sidebar-add-project") === 1, "original fullscreen sidebar shows add project button");

  await app.press("id:mobile-sidebar-close");
  await app.waitFor("id:sidebar-fullscreen-panel", { state: "gone" });
});
