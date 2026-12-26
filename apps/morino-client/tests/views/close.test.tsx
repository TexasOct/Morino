import type { CloseDecision, PanelRenderContext } from "@morino/sdk";
import { Text, View } from "nsh";
import { test } from "nsh/test";
import {
  cancelClosePanel,
  cancelRetiredClose,
  confirmClosePanel,
  getPendingClose,
  isCloseCustodyBusy,
  resetCloseCustodyForFrameReset,
  requestCloseLeaf,
  requestCloseOtherPanels,
  requestClosePanel,
  requestWindowClose,
} from "@/surface/close/custody";
import { collectLeaves, findLeaf } from "@/surface/model";
import { installBuiltinPlugins } from "@/plugins/catalog";
import { registerPlugin, unregisterPlugin } from "@/plugins/registry";
import {
  activatePanel,
  activePanel,
  getFocusedLeafId,
  getOpenPanels,
  getPanelById,
  getTilingRoot,
  openPanel,
  resetFrameForTest,
  retirePanel,
  splitLeaf,
} from "@/surface/store";

function assert(cond: boolean, message: string) {
  if (!cond) throw new Error(`Assertion failed: ${message}`);
}

function assertEq<T>(actual: T, expected: T, message: string) {
  if (actual !== expected) {
    throw new Error(`${message}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
  }
}

async function settle(turns = 6) {
  for (let i = 0; i < turns; i += 1) await Promise.resolve();
}

interface TestPanel {
  kind: string;
  title?: string;
  weight?: number;
  closeSummary?: (ctx: PanelRenderContext) => string | null;
  canClose?: (ctx: PanelRenderContext) => CloseDecision | Promise<CloseDecision>;
}

function registerTestPlugin(id: string, panels: TestPanel[]) {
  registerPlugin({
    id,
    name: id,
    panels: panels.map((panel) => ({
      kind: panel.kind,
      slot: "tiling" as const,
      mountMode: "inline" as const,
      title: panel.title ?? panel.kind,
      icon: "stack",
      closeOrderWeight: panel.weight ?? 50,
      render: () => (
        <View>
          <Text>{panel.title ?? panel.kind}</Text>
        </View>
      ),
      ...(panel.closeSummary ? { closeSummary: panel.closeSummary } : {}),
      ...(panel.canClose ? { canClose: panel.canClose } : {}),
    })),
  });
  return () => unregisterPlugin(id);
}

function deferredDecision() {
  let resolve!: (decision: CloseDecision) => void;
  const promise = new Promise<CloseDecision>((settleDecision) => {
    resolve = settleDecision;
  });
  return { promise, resolve };
}

test("requestCloseLeaf closes tabs in leaf order and requestCloseOtherPanels keeps focus", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  const calls: string[] = [];
  const stop = registerTestPlugin("close-test-order", [
    {
      kind: "close-order-first",
      title: "First",
      weight: 30,
      canClose: () => {
        calls.push("first");
        return { kind: "direct" };
      },
    },
    {
      kind: "close-order-second",
      title: "Second",
      weight: 10,
      canClose: () => {
        calls.push("second");
        return { kind: "direct" };
      },
    },
    { kind: "close-order-keep", title: "Keep", weight: 50 },
  ]);

  try {
    const first = openPanel("close-order-first", null, "leaf-1");
    const second = openPanel("close-order-second", null, "leaf-1");
    const keep = splitLeaf("leaf-1", "horizontal", "close-order-keep");
    assert(keep !== null, "split creates keep panel");
    const remainingLeaf = getFocusedLeafId();

    assertEq(await requestCloseLeaf("leaf-1"), true, "leaf close completes");
    assertEq(calls.join(","), "first,second", "leaf tabs close in tab order");
    assert(!getOpenPanels().some((panel) => panel.id === first.id), "first tab removed");
    assert(!getOpenPanels().some((panel) => panel.id === second.id), "second tab removed");
    assertEq(findLeaf(getTilingRoot(), "leaf-1"), null, "emptied leaf collapses");
    assertEq(collectLeaves(getTilingRoot()).length, 1, "one leaf remains");

    const extraFirst = openPanel("close-order-first", null, remainingLeaf);
    const extraSecond = openPanel("close-order-second", null, remainingLeaf);
    calls.length = 0;

    assertEq(await requestCloseOtherPanels(keep!.id), true, "close other panels completes");
    assertEq(calls.join(","), "first,second", "other panels close in tab order");
    assert(getOpenPanels().some((panel) => panel.id === keep!.id), "kept panel survives");
    assert(!getOpenPanels().some((panel) => panel.id === extraFirst.id), "first other removed");
    assert(!getOpenPanels().some((panel) => panel.id === extraSecond.id), "second other removed");
    assertEq(activePanel()?.id, keep!.id, "kept panel focused");
    assertEq(getFocusedLeafId(), remainingLeaf, "kept panel leaf focused");
  } finally {
    stop();
    resetFrameForTest();
  }
});

test("aggregate close dialog sorts by weight, cancels all, then confirms all", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  const calls = { light: 0, heavy: 0 };
  const stop = registerTestPlugin("close-test-multi", [
    {
      kind: "close-multi-heavy",
      title: "Heavy Panel",
      weight: 40,
      canClose: () => {
        calls.heavy += 1;
        return { kind: "confirm", prompt: "Save heavy work?" };
      },
    },
    {
      kind: "close-multi-light",
      title: "Light Panel",
      weight: 20,
      canClose: () => {
        calls.light += 1;
        return { kind: "confirm", prompt: "Save light work?" };
      },
    },
    { kind: "close-multi-keep", title: "Keep" },
  ]);

  try {
    const heavy = openPanel("close-multi-heavy", null, "leaf-1");
    const light = openPanel("close-multi-light", null, "leaf-1");
    const keep = splitLeaf("leaf-1", "horizontal", "close-multi-keep");
    assert(keep !== null, "split creates keep panel");

    const firstAttempt = requestCloseLeaf("leaf-1");
    await settle();
    const pending = getPendingClose();
    assert(pending !== null, "aggregate dialog opened");
    assertEq(pending!.source, "tsx", "dialog source from TSX guard");
    assert(pending!.title.includes("Light Panel"), "base prompt follows lowest weight");
    assertEq(pending!.prompt, "Save light work?", "base prompt detail follows lowest weight");
    assertEq(pending!.items.length, 2, "both guarded panels aggregate");
    assertEq(pending!.items[0]!.panelId, light.id, "lighter panel sorted first");
    assertEq(pending!.items[1]!.panelId, heavy.id, "heavier panel sorted second");
    assertEq(calls.heavy, 1, "heavy guard called once");
    assertEq(calls.light, 1, "light guard called once");

    cancelClosePanel();
    assertEq(await firstAttempt, false, "cancelling aggregate keeps panels");
    assertEq(getPendingClose(), null, "dialog closed after cancel");
    assert(getOpenPanels().some((panel) => panel.id === light.id), "light panel stays open");
    assert(getOpenPanels().some((panel) => panel.id === heavy.id), "heavy panel stays open");

    const secondAttempt = requestCloseLeaf("leaf-1");
    await settle();
    assertEq(getPendingClose()?.items.length, 2, "aggregate dialog reopened");
    confirmClosePanel();
    assertEq(await secondAttempt, true, "confirming aggregate closes every panel");
    assertEq(getPendingClose(), null, "dialog closed after confirm");
    assert(!getOpenPanels().some((panel) => panel.id === light.id), "light panel closed");
    assert(!getOpenPanels().some((panel) => panel.id === heavy.id), "heavy panel closed");
    assert(getOpenPanels().some((panel) => panel.id === keep!.id), "keep panel remains");
    assertEq(calls.heavy, 2, "heavy guard called again");
    assertEq(calls.light, 2, "light guard called again");
  } finally {
    stop();
    resetFrameForTest();
  }
});

test("close custody gates while a guard is running and aggregates close summaries", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  const releaseRef: { fn: (() => void) | null } = { fn: null };
  const stop = registerTestPlugin("close-summary-plugin", [{
    kind: "close-summary-panel",
    title: "Summary Panel",
    closeSummary: () => "one summary row",
    canClose: async () => {
      await new Promise<void>((resolve) => { releaseRef.fn = resolve; });
      return { kind: "confirm", prompt: "Confirm summary close" };
    },
  }]);
  try {
    const first = openPanel("close-summary-panel", null, "leaf-1", "close-summary:1");
    const pending = requestClosePanel(first.id);
    assert(isCloseCustodyBusy(), "running close guard did not gate surface");
    releaseRef.fn?.();
    await settle();
    const pendingClose = getPendingClose();
    if (pendingClose === null) throw new Error("close confirmation did not open");
    assert(
      pendingClose.items.length === 1 && pendingClose.items[0]!.prompt === "one summary row",
      "close summary row missing",
    );
    resetCloseCustodyForFrameReset();
    await pending.catch(() => {});
  } finally {
    resetCloseCustodyForFrameReset();
    stop();
    resetFrameForTest();
  }
});

test("closing the last panel refills the primary and unknown leaves stay guarded", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  const stop = registerTestPlugin("close-test-last", [
    { kind: "close-last-direct", title: "Direct" },
  ]);

  try {
    assertEq(await requestClosePanel("session-1"), true, "last primary closes");
    assertEq(getPendingClose(), null, "last panel shows no prompt");
    assertEq(getOpenPanels().length, 0, "closing the primary must not resurrect it");
    assertEq(activePanel(), null, "no active panel remains after closing the primary");
    assertEq(await requestCloseLeaf("leaf-1"), true, "empty leaf close succeeds");
    assertEq(await requestCloseLeaf("missing-leaf"), false, "unknown leaf refuses close");

    const pluginPanel = openPanel("close-last-direct", null, "leaf-1");
    assertEq(activePanel()?.id, pluginPanel.id, "plugin panel is active");
    assertEq(await requestCloseOtherPanels(pluginPanel.id), true, "other-panel close with no siblings succeeds");
    assertEq(getOpenPanels().length, 1, "only panel stays open");
    assertEq(await requestClosePanel(pluginPanel.id), true, "last non-primary panel closes");
    const primary = activePanel()!;
    assertEq(getOpenPanels().length, 1, "primary candidate refills an empty last leaf");
    assertEq(primary.kind, "session", "registered primary is focused");
    assertEq(primary.resourceKey, "session:primary", "primary keeps its stable resource key");

    const second = openPanel("close-last-direct", null, "leaf-1");
    assertEq(await requestClosePanel(primary.id), true, "closing primary with a sibling succeeds");
    assertEq(getOpenPanels().length, 1, "one panel remains");
    assertEq(getOpenPanels()[0]!.id, second.id, "sibling survives without primary refill");
    assertEq(await requestClosePanel(second.id), true, "last plugin panel closes");
    assertEq(getOpenPanels()[0]!.resourceKey, "session:primary", "primary refills again");
  } finally {
    stop();
    resetFrameForTest();
  }
});

test("closing active tab selects the next tab or the last previous tab", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  const stop = registerTestPlugin("close-test-tab-fallback", [
    { kind: "tab-fallback", title: "Tab fallback" },
  ]);
  try {
    const a = openPanel("tab-fallback");
    const b = openPanel("tab-fallback");
    const c = openPanel("tab-fallback");
    activatePanel(b.id);
    assertEq(await requestClosePanel(b.id), true, "close middle selected tab");
    assertEq(collectLeaves(getTilingRoot())[0]!.activeTabId, c.id, "selected right neighbor");
    activatePanel(c.id);
    assertEq(await requestClosePanel(c.id), true, "close last selected tab");
    assertEq(collectLeaves(getTilingRoot())[0]!.activeTabId, a.id, "falls back to the last remaining tab");
    activatePanel(a.id);
    assertEq(await requestClosePanel("session-1"), true, "close an unselected tab");
    assertEq(collectLeaves(getTilingRoot())[0]!.activeTabId, a.id, "selection unchanged when closing inactive tab");
  } finally {
    stop();
    resetFrameForTest();
  }
});

test("async guards ignore retired or cancelled requests and cancelRetiredClose clears prompts", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  const deferreds = new Map<string, ReturnType<typeof deferredDecision>>();
  const stop = registerTestPlugin("close-test-guard", [
    {
      kind: "close-guard-slow",
      title: "Slow",
      canClose: (ctx) => {
        const id = ctx.instance().id;
        const deferred = deferredDecision();
        deferreds.set(id, deferred);
        return deferred.promise;
      },
    },
  ]);

  try {
    const first = openPanel("close-guard-slow", null, "leaf-1");
    const second = openPanel("close-guard-slow", null, "leaf-1");
    const firstClose = requestClosePanel(first.id);
    const secondClose = requestClosePanel(second.id);
    await settle();
    assertEq(getPendingClose(), null, "no prompt before guards settle");

    cancelRetiredClose([first.id]);
    assertEq(await firstClose, false, "retired guard resolves not closed");
    assert(retirePanel(first.id), "retired panel force-removed");
    deferreds.get(first.id)!.resolve({ kind: "confirm", prompt: "Late first prompt" });
    await settle();
    assertEq(getPendingClose(), null, "late retired guard does not prompt");
    assertEq(getOpenPanels().length, 2, "session and second panel remain");

    deferreds.get(second.id)!.resolve({ kind: "confirm", prompt: "Keep editing?" });
    await settle();
    assertEq(getPendingClose()?.panelId, second.id, "second guard prompts");
    assertEq(getPendingClose()?.items.length, 1, "only live panel shown");
    cancelRetiredClose([second.id]);
    assertEq(await secondClose, false, "retired awaiting close resolves not closed");
    assertEq(getPendingClose(), null, "retired prompt removed");
    assert(retirePanel(second.id), "second panel force-removed");

    const third = openPanel("close-guard-slow", null, "leaf-1");
    const thirdClose = requestClosePanel(third.id);
    await settle();
    cancelClosePanel();
    assertEq(await thirdClose, false, "in-flight guard cancelled");
    deferreds.get(third.id)!.resolve({ kind: "direct" });
    await settle();
    assertEq(getPendingClose(), null, "late cancelled guard stays silent");
    assert(getOpenPanels().some((panel) => panel.id === third.id), "cancelled guard keeps panel");
  } finally {
    stop();
    resetFrameForTest();
  }
});

test("cancelRetiredClose removes only retired rows from an aggregate prompt", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  const stop = registerTestPlugin("close-test-partial", [
    {
      kind: "close-partial-a",
      title: "Partial A",
      weight: 20,
      canClose: () => ({ kind: "confirm", prompt: "Close A?" }),
    },
    {
      kind: "close-partial-b",
      title: "Partial B",
      weight: 30,
      canClose: () => ({ kind: "confirm", prompt: "Close B?" }),
    },
    { kind: "close-partial-keep", title: "Keep" },
  ]);

  try {
    const first = openPanel("close-partial-a", null, "leaf-1");
    const second = openPanel("close-partial-b", null, "leaf-1");
    const keep = splitLeaf("leaf-1", "horizontal", "close-partial-keep");
    assert(keep !== null, "split creates keep panel");
    const attempt = requestCloseLeaf("leaf-1");
    await settle();
    assertEq(getPendingClose()?.items.length, 2, "both guarded rows shown");

    cancelRetiredClose([first.id]);
    assert(retirePanel(first.id), "retired panel force-removed");
    assertEq(getPendingClose()?.items.length, 1, "retired row removed from dialog");
    assertEq(getPendingClose()?.panelId, second.id, "remaining row still shown");
    confirmClosePanel();
    assertEq(await attempt, false, "partial retirement reports not all closed");
    assertEq(getPendingClose(), null, "dialog closed after remaining confirm");
    assert(!getOpenPanels().some((panel) => panel.id === second.id), "remaining panel closed");
    assert(getOpenPanels().some((panel) => panel.id === keep!.id), "keep panel remains");
  } finally {
    stop();
    resetFrameForTest();
  }
});

test("TSX close decisions keep edits on a failed save and support explicit discard", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  const choices: string[] = [];
  const stop = registerTestPlugin("close-test-decide", [{
    kind: "decision", title: "Edited", weight: 1,
    canClose: () => ({
      kind: "decide", prompt: "Save changes?",
      async decide(choice) { choices.push(choice); return choice === "discard"; },
    }),
  }]);
  try {
    const panel = openPanel("decision");
    for (const choice of ["keepOpen", "save", "discard"] as const) {
      const pending = requestClosePanel(panel.id);
      await Promise.resolve();
      assert(getPendingClose()?.needsDecision === true, "needs save or discard");
      if (choice === "keepOpen") cancelClosePanel();
      else confirmClosePanel(choice);
      assertEq(await pending, choice === "discard", "decision result");
    }
    assertEq(choices.join(","), "keepOpen,save,discard", "decision order");
  } finally { stop(); resetFrameForTest(); }
});

test("window close runs guards without removing panels and aborts when any guard refuses", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  const decisions: string[] = [];
  const stop = registerTestPlugin("close-test-window", [{
    kind: "window-editor", title: "Window editor",
    canClose: () => ({
      kind: "decide", prompt: "Save before closing the window?",
      async decide(choice) { decisions.push(choice); return choice === "discard"; },
    }),
  }]);
  try {
    const editor = openPanel("window-editor");
    const before = getOpenPanels().map(panel => panel.id);
    const cancelled = requestWindowClose();
    await Promise.resolve();
    assertEq(getPendingClose()?.intent, "window", "window close uses window prompt");
    cancelClosePanel();
    assertEq(await cancelled, false, "cancel aborts exit");
    assertEq(getOpenPanels().length, before.length, "cancel preserves panels");

    const refused = requestWindowClose();
    await Promise.resolve();
    confirmClosePanel("save");
    assertEq(await refused, false, "failed save aborts exit");
    assertEq(getOpenPanels().length, before.length, "failed save preserves panels");

    const approved = requestWindowClose();
    await Promise.resolve();
    confirmClosePanel("discard");
    assertEq(await approved, true, "discard approves exit");
    assertEq(getOpenPanels().map(panel => panel.id).join(","), before.join(","), "exit must not remove panels");
    assertEq(getPanelById(editor.id)?.title, "Window editor", "editor stays mounted");
    assertEq(decisions.join(","), "keepOpen,save,discard", "decision order");
  } finally {
    stop();
    resetFrameForTest();
  }
});

test("duplicate close request coalesces while guard is in flight", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  let guardCalls = 0;
  let deferred: ReturnType<typeof deferredDecision> | null = null;
  const stop = registerTestPlugin("close-test-dup", [
    {
      kind: "close-dup-slow",
      title: "Duplicate",
      canClose: () => {
        guardCalls += 1;
        deferred = deferredDecision();
        return deferred.promise;
      },
    },
  ]);

  try {
    const panel = openPanel("close-dup-slow", null, "leaf-1");
    const first = requestClosePanel(panel.id);
    const second = requestClosePanel(panel.id);
    assertEq(first, second, "pending request is shared");
    assertEq(guardCalls, 1, "guard runs once for duplicate requests");
    await settle();
    deferred!.resolve({ kind: "confirm", prompt: "Close duplicate?" });
    await settle();
    assertEq(getPendingClose()?.items.length, 1, "one dialog row");
    confirmClosePanel();
    const results = await Promise.all([first, second]);
    assertEq(results.join(","), "true,true", "both callers observe the close");
    assert(!getOpenPanels().some((open) => open.id === panel.id), "panel closed once");
  } finally {
    stop();
    resetFrameForTest();
  }
});
