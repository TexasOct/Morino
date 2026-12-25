import { open, test } from "nsh/test";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

const selected = (app: Awaited<ReturnType<typeof open>>, id: string) =>
  app.accessibility(`id:sidebar-panel-${id}`)?.selected === true;

test("content focus, pane tab identity, sidebar selection and tab context menu stay aligned", async () => {
  const app = await open("./fixtures/ContentHarness.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("Content B");
  check(selected(app, "content-b-3"), "new inline pane should be active initially");
  check(!selected(app, "content-a-2"), "inactive tab must not be selected");

  await app.press("Content A");
  check(selected(app, "content-a-2") && !selected(app, "content-b-3"), "pressing inline content focuses its tab");

  await app.press("Content B");
  check(selected(app, "content-b-3") && !selected(app, "content-a-2"), "pressing sibling content focuses that leaf");

  await app.press("id:pane-tab >> nth=0");
  check(selected(app, "content-a-2"), "clicking pane tab identity activates that panel");

  await app.rightClick("id:pane-tab >> nth=0");
  await app.waitFor("id:tab-menu-close");
  await app.waitFor("id:tab-menu-close-others");
  await app.keyboard.press("escape");
  await app.waitFor("id:tab-menu-close", { state: "gone" });

  await app.rightClick("id:sidebar-panel-content-a-2");
  await app.waitFor("id:sidebar-panel-menu-close");
  await app.waitFor("id:sidebar-panel-menu-split-horizontal");
  await app.keyboard.press("escape");
  await app.waitFor("id:sidebar-panel-menu-close", { state: "gone" });
});

test("blank pane header drag zone swaps leaves and split menu remains independently clickable", async () => {
  const app = await open("./fixtures/ContentHarness.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("Content B");
  const before = app.layout("id:pane-leaf-leaf-1")!;
  await app.drag("id:pane-header-drag-zone >> nth=0", "id:pane-leaf-leaf-2");
  const after = app.layout("id:pane-leaf-leaf-1")!;
  check(after.x > before.x + 100, "dragging header drag zone swaps leaf positions");

  await app.press("id:pane-split-menu >> nth=0");
  await app.waitFor("id:pane-menu-split-vertical");
});

test("single-pane folded split shows pane switcher and switches the active leaf", async () => {
  const app = await open("./fixtures/ContentHarness.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("Content B");
  await app.setViewport(680, 780);
  await app.waitFor("id:pane-narrow-switcher");
  check(app.count("id:pane-split-menu") === 1, "desktop header keeps the split menu at single-pane width");
  await app.press("id:pane-narrow-switcher");
  await app.press("id:pane-switch-leaf-1");
  check(selected(app, "content-a-2") && !selected(app, "content-b-3"), "pane switcher focuses the chosen leaf");
});

test("dragging a sidebar session onto another creates a split group", async () => {
  const app = await open("./fixtures/ContentHarness.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
  });
  await app.waitFor("Content B");
  await app.waitFor("id:sidebar-panel-content-a-2");
  await app.waitFor("id:sidebar-panel-content-b-3");
  await app.press("id:pane-split-menu >> nth=1");
  await app.press("id:pane-menu-detach");
  await app.waitFor("id:sidebar-split-group", { state: "gone" });
  await app.drag("id:sidebar-panel-content-b-3", "id:sidebar-panel-content-a-2");
  await app.waitFor("id:sidebar-split-group");
  check(app.count("id:sidebar-split-group") === 1, "sidebar aggregates the dropped tabs into a group");
});
