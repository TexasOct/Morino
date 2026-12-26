import { open, test } from "nsh/test";
import { computeLeafRects, projectSplit, type SplitNode } from "@/surface/model";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("split projection clamps displayed panes to minimum sizes without rewriting stored ratio", () => {
  const root: SplitNode = {
    type: "split",
    id: "split-2",
    axis: "horizontal",
    ratio: 0.9,
    first: { type: "leaf", id: "leaf-1", tabIds: ["a"], activeTabId: "a" },
    second: { type: "leaf", id: "leaf-2", tabIds: ["b"], activeTabId: "b" },
  };
  const projection = projectSplit(root, 900);
  check(Math.abs(projection.available - 894) < 0.001, "available space excludes the 6pt gutter");
  check(projection.ratio < 0.9, "displayed ratio honors the second pane minimum");
  check(projection.available * (1 - projection.ratio) >= 319.99, "second pane keeps 320pt minimum");
  check(projection.minRatio <= projection.ratio && projection.ratio <= projection.maxRatio, "handle stays in limits");

  const rects = computeLeafRects(root, { width: 900, height: 600 });
  const first = rects.get("leaf-1")!;
  const second = rects.get("leaf-2")!;
  check(second.width * 900 >= 319.99, "projected rect keeps pane minimum");
  check(Math.abs((second.left - (first.left + first.width)) * 900 - 6) < 0.01, "projected rect includes gutter gap");
  check(root.ratio === 0.9, "stored ratio is not rewritten by projection");
});

test("per-panel min sizes constrain split projection", () => {
  const root: SplitNode = {
    type: "split",
    id: "split-1",
    axis: "horizontal",
    ratio: 0.5,
    first: { type: "leaf", id: "leaf-1", tabIds: ["a"], activeTabId: "a" },
    second: { type: "leaf", id: "leaf-2", tabIds: ["b"], activeTabId: "b" },
  };
  const projection = projectSplit(root, 806, (leafId) =>
    leafId === "leaf-1" ? { width: 200, height: 180 } : { width: 400, height: 180 },
  );
  check(projection.minRatio >= 200 / 800 - 1e-6, "left minimum not respected");
  check(projection.maxRatio <= 400 / 800 + 1e-6, "right minimum not respected");
  check(projection.ratio <= projection.maxRatio, "ratio escaped max bound");
});

test("splitter drag obeys minimum pane sizes and context menu flips the split", async () => {
  const app = await open("./fixtures/ContentHarness.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("Content B");
  await app.waitFor("id:split-handle-split-2");
  const handle = app.layout("id:split-handle-split-2")!;
  await app.drag("id:split-handle-split-2", { x: -400 });
  let left = app.layout("id:pane-leaf-leaf-1")!;
  let right = app.layout("id:pane-leaf-leaf-2")!;
  check(left.width >= 319.5 && right.width >= 319.5, `far-left drag keeps pane minimums: ${left.width}, ${right.width}`);

  await app.drag("id:split-handle-split-2", { x: 400 });
  left = app.layout("id:pane-leaf-leaf-1")!;
  right = app.layout("id:pane-leaf-leaf-2")!;
  check(left.width >= 319.5 && right.width >= 319.5, `far-right drag keeps pane minimums: ${left.width}, ${right.width}`);

  await app.rightClick("id:split-handle-split-2");
  await app.waitFor("id:splitter-menu-flip");
  await app.press("id:splitter-menu-flip");
  await app.waitFor("id:split-handle-split-2");
  left = app.layout("id:pane-leaf-leaf-1")!;
  right = app.layout("id:pane-leaf-leaf-2")!;
  check(Math.abs(left.x - right.x) < 1 && right.y > left.y, "flip turns horizontal split into vertical split");
  check(handle.width <= 8, "horizontal handle remains a 6pt gutter target");
});
