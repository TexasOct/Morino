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

test("sidebar panel rows align flush-left when idle and expand status slot when active", async () => {
  type TreeNode = ReturnType<Awaited<ReturnType<typeof open>>["layoutTree"]>[number];
  const findById = (nodes: TreeNode[], testID: string): TreeNode | null => {
    for (const node of nodes) {
      if (node.testID === testID) return node;
      const hit = findById(node.children, testID);
      if (hit) return hit;
    }
    return null;
  };
  const readRowSlots = (app: Awaited<ReturnType<typeof open>>) => {
    const row = findById(app.layoutTree(), "sidebar-panel-content-a-2");
    check(row !== null, "expected sidebar-panel-content-a-2 in layoutTree");
    const status = findById(row.children, "sidebar-row-status-slot");
    const icon = findById(row.children, "sidebar-row-icon-slot");
    check(status !== null, "expected sidebar-row-status-slot inside row");
    check(icon !== null, "expected sidebar-row-icon-slot inside row");
    return { row: row.frame, status: status.frame, icon: icon.frame };
  };

  const app = await open("./fixtures/ContentHarness.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
  });
  await app.waitFor("id:sidebar-panel-content-a-2");
  const idle = readRowSlots(app);
  check(idle.status.width === 0, `expected idle status slot width 0, got ${idle.status.width}`);
  const inset = idle.icon.x - idle.row.x;
  check(inset >= 7 && inset <= 10, `expected flush-left icon inset in [7, 10], got ${inset}`);

  await app.press("id:toggle-content-a-status");
  await app.waitUntil(() => Math.abs(readRowSlots(app).status.width - 16) <= 0.5, { timeout: 1000 });
  const running = readRowSlots(app);
  check(
    running.status.width === running.icon.width && running.status.height === running.icon.height,
    `expected active status slot and icon slot to share 16x16 area, status=${JSON.stringify(running.status)} icon=${JSON.stringify(running.icon)}`,
  );
  const shift = running.icon.x - idle.icon.x;
  check(
    Math.abs(shift - 20) <= 1,
    `expected icon to shift right by ~20pt when running, got ${shift}`,
  );

  await app.press("id:toggle-content-a-status");
  await app.waitUntil(() => readRowSlots(app).status.width === 0, { timeout: 1000 });
  const reset = readRowSlots(app);
  check(
    Math.abs(reset.icon.x - idle.icon.x) <= 0.5,
    `expected icon to return to flush-left x=${idle.icon.x}, got ${reset.icon.x}`,
  );
});
