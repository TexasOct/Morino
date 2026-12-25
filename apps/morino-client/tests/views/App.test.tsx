import { open, test } from "nsh/test";

test("unified hybrid and Tier 1 pure TSX plugins drive + menu, RetainedLayer, drawer, and Settings", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });

  await app.waitFor("Ask anything to start a session in this workspace.");
  await app.waitFor("id:session-mounts-1");

  // Open Tier 1 pure TS/TSX plugin (zero Rust backend) via `+` menu
  await app.press("id:add-tab-trigger");
  await app.press("Pure TSX Notes");
  await app.waitFor("Pure TSX (Zero Rust)");
  await app.waitFor("Tier 1");

  // Verify live Rust `+` entries are projected (disabled until a workspace is selected)
  await app.press("id:add-tab-trigger");
  await app.waitFor("id:add-tab-open-git");
  await app.waitFor("id:add-tab-open-terminal");
  await app.waitFor("id:add-tab-open-browser");
  await app.press("Rust Demo");
  await app.waitFor("id:rust-plugin-output-rust-demo");

  // Switch back to Session: verify RetainedLayer kept mount count at 1
  await app.press("id:sidebar-panel-session-1");
  await app.waitFor("Ask anything to start a session in this workspace.");
  await app.waitFor("id:session-mounts-1");

  // Open Right Drawer and verify default Files tab -> Git -> Inspector
  await app.press("id:toggle-drawer");
  await app.waitFor("id:files-drawer-host");
  await app.press("id:drawer-tab-git-drawer");
  await app.waitFor("id:git-drawer-host");
  await app.press("id:drawer-tab-inspector");
  await app.waitFor("id:inspector-body");
  await app.waitFor("id:inspector-plugin-count");

  // Open Settings and back: verify Session retained mount stays at 1
  await app.press("id:open-settings");
  await app.waitFor("id:main-page-settings");
  await app.waitFor("id:settings-cat-about");
  await app.press("id:settings-cat-about");
  await app.waitFor("id:settings-about-hero");
  await app.press("id:settings-back");
  await app.press("id:sidebar-panel-session-1");
  await app.waitFor("id:session-mounts-1");
});
