import { open, test } from "nsh/test";

test("TSX transcript renders user bubble, tool group disclosure, assistant markdown, and history retry", async () => {
  const app = await open("./fixtures/SessionsTranscriptHarness.tsx", {
    width: 900,
    height: 720,
    platform: "macos",
  });
  await app.waitFor("id:session-transcript-list");
  await app.waitFor("Explain the plugin architecture.");
  await app.waitFor("id:session-file-1:1:none:0:1");
  await app.press("id:session-file-1:1:none:0:1");
  await app.waitFor("id:session-file-preview-dialog");
  await app.waitFor("# Architecture notes\nKeep attachments compact.");
  await app.press("Close");
  await app.waitUntil(() => !app.shows("id:session-file-preview-dialog"));
  await app.waitFor("Explored 2 files");
  await app.waitFor("id:session-history-failed");
  await app.waitFor("id:session-history-retry");

  // Group child is collapsed initially; expanding reveals nested tool row via external disclosure store.
  if (app.count("id:session-row-activity-1:3") !== 0) {
    throw new Error("expected nested tool child to be collapsed initially");
  }
  await app.press("id:session-disclosure-1:2");
  await app.waitFor("id:session-row-activity-1:3");
  await app.press("id:session-disclosure-1:2");
  await app.wait(320);
  await app.waitFor("Explored 2 files");

  await app.waitFor("id:session-reply-copy-1:4");

  // User message metadata uses native group-hover: hidden at rest, revealed on hover.
  const metaBefore = app.viewStyle("id:session-user-meta-1:1")?.opacity ?? -1;
  if (metaBefore !== 0) {
    throw new Error(`expected user metadata opacity 0 before hover, got ${metaBefore}`);
  }
  await app.hover("id:session-row-user-1:1");
  await app.waitUntil(() => (app.viewStyle("id:session-user-meta-1:1")?.opacity ?? 0) > 0.9);

  // Jump-to-latest is hidden while connected & at latest.
  if (app.shows("id:session-jump-latest")) {
    throw new Error("expected jump-to-latest to be hidden when at latest");
  }

  // Upward wheel on a short non-scrollable transcript must not reveal jump-to-latest.
  await app.wheel("id:session-transcript-list", { x: 0, y: -120 });
  await app.wait(80);
  if (app.shows("id:session-jump-latest")) {
    throw new Error("expected jump-to-latest to stay hidden without scrollable overflow");
  }

  // Populate scrollable overflow rows, wheel upward while connected: unfollows and reveals jump-to-latest without yanking back.
  await app.press("id:transcript-add-overflow");
  await app.waitFor("History message #45 with enough vertical spacing to overflow the transcript viewport.");
  await app.wait(120);
  await app.wheel("id:session-transcript-list", { x: 0, y: -240 });
  await app.waitFor("id:session-jump-latest");
  await app.waitFor("text:nav:unfollow");
  await app.press("id:session-jump-latest");
  await app.waitFor("text:nav:follow");
  await app.waitUntil(() => !app.shows("id:session-jump-latest"));

  // Detached state also reveals jump-to-latest and dispatches jumpLatest.
  await app.press("id:transcript-toggle-detach");
  await app.waitFor("id:session-jump-latest");
  await app.press("id:session-jump-latest");
  await app.waitFor("text:nav:jumpLatest");
});

test("TSX session sidebar, header chips, and empty draft render and respond", async () => {
  const app = await open("./fixtures/SessionsShellHarness.tsx", { width: 980, height: 680 });
  await app.waitFor("id:sessions-sidebar-section");
  await app.waitFor("Migrate Sessions UI");
  await app.waitFor("id:pane-header-branch-chip");
  await app.waitFor("id:pane-header-worktree-chip");
  await app.waitFor("id:session-empty-draft");
  await app.waitFor("id:session-empty-open-menu");
  await app.waitFor("visual-ok");
  if (app.count("id:session-draft-input") !== 0) {
    throw new Error("empty workspace must not render the inline draft composer");
  }
  await app.press("id:session-empty-open-menu");
  await app.waitFor("id:session-empty-add-mock-new-session");
  await app.press("id:session-empty-add-mock-new-session");
  await app.waitUntil(() => !app.shows("id:session-empty-add-mock-new-session"));

  // Local TSX rename dialog open, edit, and commit API ticket.
  await app.press("id:shell-open-rename");
  await app.waitFor("id:session-rename-field");
  await app.clear("id:session-rename-field");
  await app.type("id:session-rename-field", "Renamed Session");
  await app.press("id:session-rename-save");
  await app.waitFor("renameSession:Renamed Session");

  // Subagent header pill: hidden when empty, running count + hover card list, done state, and hidden again.
  if (app.count("id:pane-header-subagents-pill") !== 0) {
    throw new Error("subagent pill must stay hidden when session has no subagents");
  }
  await app.press("id:shell-subagents-running");
  await app.waitFor("id:pane-header-subagents-pill");
  await app.waitFor("1/2");
  await app.press("id:pane-header-subagents-pill");
  await app.waitFor("id:pane-header-subagents-card");
  await app.waitFor("Protocol Researcher");
  await app.waitFor("Schema Helper");
  await app.waitFor("read · 3 tools · 2 turns");
  await app.waitFor("1 tool · 1 turn · 4s");
  await app.waitFor("+1 omitted");
  await app.press("id:shell-subagents-done");
  await app.waitFor("1");
  await app.press("id:shell-subagents-none");
  await app.waitUntil(() => app.count("id:pane-header-subagents-pill") === 0);

  // Per-item archiving, bulk archive-all, restore, hiding when all archived, and auto-reveal on resume.
  await app.press("id:shell-subagents-archivable");
  await app.waitFor("id:pane-header-subagents-pill");
  await app.waitFor("1/4");
  await app.press("id:pane-header-subagents-pill");
  await app.waitFor("id:pane-header-subagents-card");
  await app.waitFor("Scout: Active scan");
  await app.waitFor("Scout: Schema check");
  await app.waitFor("Worker: Build patch");
  await app.waitFor("Reviewer: Auth audit");
  if (app.count("id:subagent-pill-archive-run-1") !== 0) {
    throw new Error("running subagent must not expose an archive button");
  }
  await app.waitFor("id:subagent-pill-archive-done-1");
  await app.waitFor("id:subagent-pill-archive-fail-1");
  await app.waitFor("id:subagent-pill-archive-pause-1");

  // Archive one completed item and confirm counts + restore affordance update (and no OpenPanel).
  await app.press("id:subagent-pill-archive-done-1");
  await app.waitUntil(() => app.count("id:subagent-pill-item-done-1") === 0);
  if (app.shows("OpenPanel:subagent:appendToStage:subagent")) {
    throw new Error("archiving a subagent must not open its panel");
  }
  await app.waitFor("1/3");
  await app.waitFor("1 archived");
  await app.waitFor("id:subagents-pill-restore");

  // Restore brings the archived item back.
  await app.press("id:subagents-pill-restore");
  await app.waitFor("id:subagent-pill-item-done-1");
  await app.waitFor("1/4");

  // Archive all removes complete, failed, and paused while keeping running visible.
  await app.press("id:subagents-pill-archive-all");
  await app.waitUntil(() => app.count("id:subagent-pill-item-done-1") === 0);
  await app.waitUntil(() => app.count("id:subagent-pill-item-fail-1") === 0);
  await app.waitUntil(() => app.count("id:subagent-pill-item-pause-1") === 0);
  await app.waitFor("id:subagent-pill-item-run-1");
  await app.waitFor("3 archived");

  // Resuming a previously archived item automatically reveals it again.
  await app.press("id:shell-subagents-resume-paused");
  await app.waitFor("id:pane-header-subagents-pill");
  await app.press("id:pane-header-subagents-pill");
  await app.waitFor("id:subagent-pill-item-pause-1");

  // Clicking a subagent row opens its panel inside the current split group (`appendToStage`).
  await app.waitFor("id:subagent-pill-open-pause-1");
  await app.press("id:subagent-pill-open-pause-1");
  await app.waitFor("OpenPanel:subagent:appendToStage:subagent");

  // Archiving the last remaining non-running item hides the header pill completely.
  await app.press("id:shell-subagents-done");
  await app.waitFor("id:pane-header-subagents-pill");
  await app.press("id:pane-header-subagents-pill");
  await app.waitFor("id:subagent-pill-archive-root-1");
  await app.press("id:subagent-pill-archive-root-1");
  await app.waitUntil(() => app.count("id:pane-header-subagents-pill") === 0);
});

test("SubagentPane shares TranscriptView, falls back to evidence, and strictly gates simplified steer composer", async () => {
  const app = await open("./fixtures/SessionsSubagentHarness.tsx", {
    width: 920,
    height: 700,
    platform: "macos",
  });

  // Shared transcript rows + header badges render identically to SessionPane.
  await app.waitFor("id:subagent-pane");
  await app.waitFor("id:subagent-header-status");
  await app.waitFor("id:subagent-header-parent");
  await app.waitFor("id:subagent-header-refresh");
  await app.waitFor("id:session-transcript-list");
  await app.waitFor("Audit authentication flow.");
  await app.waitFor("Found 2 token checks.");

  // Non-steerable subagent hides composer completely.
  if (app.count("id:subagent-steer-composer") !== 0) {
    throw new Error("non-steerable subagent must not render a steer composer");
  }

  // Subscribes once on open without polling when observationRevision/toolCount/turnCount advance.
  await app.waitFor("text:inspectCount:1");
  await app.press("id:subagent-mode-live-delta");
  await app.wait(120);
  await app.waitFor("text:inspectCount:1");
  await app.press("id:subagent-mode-non-steerable");

  // Refresh button dispatches inspectSubagent; parent chip opens parent session in split group.
  await app.press("id:subagent-header-refresh");
  await app.waitFor("inspect");
  await app.waitFor("text:inspectCount:2");
  await app.press("id:subagent-header-parent");
  await app.waitFor("OpenPanel:session:appendToStage:session");

  // Rotating targetEpoch re-subscribes once.
  await app.press("id:subagent-mode-rotate-epoch");
  await app.waitFor("text:inspectCount:3");

  // Reconnecting after disconnect re-subscribes once.
  await app.press("id:subagent-mode-disconnected");
  await app.wait(50);
  await app.press("id:subagent-mode-reconnect");
  await app.waitFor("text:inspectCount:4");

  // Dual-pane ref counting: uninspectSubagent fires only when the last mounted pane closes.
  await app.press("id:subagent-toggle-secondary");
  await app.wait(50);
  await app.press("id:subagent-toggle-primary");
  await app.wait(50);
  await app.waitFor("text:uninspectCount:0");
  await app.press("id:subagent-toggle-secondary");
  await app.waitFor("text:uninspectCount:1");
  await app.press("id:subagent-toggle-primary");
  await app.waitFor("id:subagent-pane");

  // Steerable subagent renders ONLY simplified input + send (no attach/selectors/stop/queue).
  await app.press("id:subagent-mode-steerable");
  await app.waitFor("id:subagent-steer-composer");
  await app.waitFor("id:subagent-steer-input");
  await app.waitFor("id:subagent-steer-send");
  for (const forbidden of [
    "id:session-composer-attach",
    "id:session-composer-stop",
    "id:session-queue-stack",
  ]) {
    if (app.count(forbidden) !== 0) {
      throw new Error(`subagent steer composer must omit ${forbidden}`);
    }
  }

  // Empty steer composer disables and dims send until text is entered, then resets after send.
  await app.waitUntil(() => app.accessibility("id:subagent-steer-send")?.disabled === true);
  await app.waitUntil(() => (app.viewStyle("id:subagent-steer-send-surface")?.opacity ?? 1) < 0.7);

  // Sending dispatches steerSubagent and clears input.
  await app.type("id:subagent-steer-input", "Focus on refresh tokens");
  await app.waitUntil(() => app.accessibility("id:subagent-steer-send")?.disabled !== true);
  await app.waitUntil(() => (app.viewStyle("id:subagent-steer-send-surface")?.opacity ?? 0) > 0.99);
  await app.press("id:subagent-steer-send");
  await app.waitFor("text:steer:Focus on refresh tokens");
  await app.waitUntil(() => app.accessibility("id:subagent-steer-send")?.disabled === true);
  await app.waitUntil(() => (app.viewStyle("id:subagent-steer-send-surface")?.opacity ?? 1) < 0.7);

  // Byte limit blocks sending oversized messages.
  await app.press("id:subagent-mode-steerable-small-limit");
  await app.type("id:subagent-steer-input", "1234567890");
  await app.waitFor("id:subagent-steer-limit-error");

  // Transient disconnect preserves draft and shows disabled hint.
  await app.press("id:subagent-mode-disconnected");
  await app.waitFor("id:subagent-steer-disabled-hint");
  await app.waitFor("Connection lost; draft saved locally");

  // Unknown receipt renders receipt bar and dispatches receipt-only probe.
  await app.press("id:subagent-mode-unknown-receipt");
  await app.waitFor("id:subagent-steer-receipt");
  await app.waitFor("id:subagent-steer-probe");
  await app.press("id:subagent-steer-probe");
  await app.waitFor("text:probe:req-7");

  // Terminal state hides composer completely.
  await app.press("id:subagent-mode-terminal");
  await app.waitUntil(() => app.count("id:subagent-steer-composer") === 0);

  // Bounded evidence fallback renders when canonical transcript rows are empty.
  await app.press("id:subagent-mode-evidence");
  await app.waitFor("id:subagent-evidence-view");
  await app.waitFor("Check JWT expiry");
  await app.waitFor("Bounded preview transcript");
  await app.waitFor("All checks green");

  // Narrow split-pane header with long model/parent metadata must never overlap badges or escape header bounds.
  await app.press("id:subagent-mode-overflow-stress");
  await app.waitFor("id:subagent-header-status");
  await app.waitFor("id:subagent-header-parent");
  await app.waitFor("id:subagent-header-refresh");
  await app.wait(120);
  type LayoutNode = ReturnType<Awaited<ReturnType<typeof open>>["layoutTree"]>[number];
  const findNode = (nodes: LayoutNode[], testID: string): LayoutNode | null => {
    for (const node of nodes) {
      if (node.testID === testID) return node;
      const hit = findNode(node.children, testID);
      if (hit) return hit;
    }
    return null;
  };
  const tree = app.layoutTree();
  const headerBox = findNode(tree, "subagent-fixture-header")?.frame;
  const statusBox = findNode(tree, "subagent-header-status")?.frame;
  const parentBox = findNode(tree, "subagent-header-parent")?.frame;
  const refreshBox = findNode(tree, "subagent-header-refresh")?.frame;
  if (!headerBox || !statusBox || !parentBox || !refreshBox) {
    throw new Error("expected header badge bounds to be measurable");
  }
  const eps = 1;
  if (statusBox.x + statusBox.width > parentBox.x + eps) {
    throw new Error(
      `subagent-header-status overlaps parent pill: status=${JSON.stringify(statusBox)}, parent=${JSON.stringify(parentBox)}`,
    );
  }
  if (parentBox.x + parentBox.width > refreshBox.x + eps) {
    throw new Error(
      `subagent-header-parent overlaps refresh button: parent=${JSON.stringify(parentBox)}, refresh=${JSON.stringify(refreshBox)}`,
    );
  }
  if (
    statusBox.x < headerBox.x - eps ||
    refreshBox.x + refreshBox.width > headerBox.x + headerBox.width + eps
  ) {
    throw new Error(
      `subagent header badges escape header bounds: header=${JSON.stringify(headerBox)}, status=${JSON.stringify(statusBox)}, refresh=${JSON.stringify(refreshBox)}`,
    );
  }
});

test("SubagentPane supports free scrolling, jump-to-latest, and persistent disclosure expansion across live updates", async () => {
  const app = await open("./fixtures/SessionsSubagentHarness.tsx", {
    width: 920,
    height: 700,
    platform: "macos",
  });

  await app.waitFor("id:subagent-pane");
  await app.press("id:subagent-mode-free-browse");
  await app.waitFor("id:session-transcript-list");
  await app.waitFor("Subagent finding 24: verified architecture boundary line 24.");

  if (app.shows("id:session-jump-latest")) {
    throw new Error("expected jump-to-latest hidden at bottom");
  }

  // Wheel upward to disengage tail-follow and surface jump-to-latest.
  await app.wheel("id:session-transcript-list", { x: 0, y: -360 });
  await app.waitFor("id:session-jump-latest");

  // Live appends must keep jump-to-latest visible (not yank the reader back).
  await app.press("id:subagent-mode-free-browse-append");
  await app.wait(120);
  if (!app.shows("id:session-jump-latest")) {
    throw new Error("expected jump-to-latest to stay visible after live subagent append while browsing");
  }

  // Scroll to top and expand the collapsed tool group; it must remain expanded across live updates.
  await app.wheel("id:session-transcript-list", { x: 0, y: -2400 });
  await app.waitFor("id:session-disclosure-sub-group");
  await app.press("id:session-disclosure-sub-group");
  await app.waitFor("id:session-disclosure-sub-tool");

  // Jump back to latest hides the floating button.
  await app.press("id:session-jump-latest");
  await app.waitUntil(() => !app.shows("id:session-jump-latest"));
});

test("TSX composer renders queue, permission, extension, selectors, completion, context meter, and dispatches commands", async () => {
  const app = await open("./fixtures/SessionsComposerHarness.tsx", {
    width: 920,
    height: 820,
    platform: "macos",
  });

  // Queue card: inline pause banner + Resume/Clear + cards, no top summary header.
  await app.waitFor("id:session-queue-stack");
  await app.waitFor("id:session-queue-paused-banner");
  await app.waitFor("id:session-queue-resume");
  await app.waitFor("id:session-queue-clear");
  await app.waitFor("id:session-queue-card-1");
  await app.waitFor("id:session-queue-card-2");
  await app.waitFor("id:session-queue-media-2");
  if (app.shows("1 img")) {
    throw new Error("expected queue media indicator to use icon instead of '1 img' text");
  }

  // Real Fluent i18n in en-US and live toggle to zh-CN (no raw keys leaking).
  if (
    app.shows("text:composer-permission-title") ||
    app.shows("text:session-queue-resume") ||
    app.shows("text:session-context-title")
  ) {
    throw new Error("expected real i18n labels instead of raw keys in composer");
  }
  await app.waitFor("Permission");
  await app.waitFor("Resume");
  await app.waitFor("Clear");
  await app.waitFor("Decline");
  await app.waitFor("Submit");
  await app.press("id:session-context-meter");
  await app.waitFor("Context usage");
  await app.waitFor("Used");
  await app.waitFor("Window");
  await app.waitFor("Remaining");
  await app.press("id:fixture-locale-zh");
  await app.waitFor("操作授权");
  await app.waitFor("继续");
  await app.waitFor("清空");
  await app.press("id:session-context-meter");
  await app.waitFor("上下文用量");
  await app.waitFor("已用");
  await app.waitFor("上限");
  await app.waitFor("剩余");
  await app.press("id:fixture-locale-en");
  await app.waitFor("Permission");

  await app.press("id:session-queue-edit-1");
  await app.waitFor("text:cmd:composerQueueItemAction:edit");
  await app.press("id:session-queue-steer-1");
  await app.waitFor("text:cmd:composerQueueItemAction:sendNow");
  await app.press("id:session-queue-resume");
  await app.waitFor("text:cmd:composerQueueItemAction:resume");
  await app.press("id:session-queue-clear");
  await app.waitFor("text:cmd:composerQueueClear:");

  // Permission banner allow once & cancel.
  await app.waitFor("id:session-permission-perm-1");
  await app.press("id:session-permission-opt-perm-1-allow-once");
  await app.waitFor("text:cmd:composerDecidePermission:allow-once");
  await app.press("id:session-permission-cancel-perm-1");
  await app.waitFor("text:cmd:composerDecidePermission:");

  // Extension prompt submit & decline.
  await app.waitFor("id:session-extension-prompt");
  await app.press("id:session-extension-submit");
  await app.waitFor("text:cmd:composerRespondExtension:text");
  await app.press("id:session-extension-decline");
  await app.waitFor("text:cmd:composerRespondExtension:cancel");

  // Completion popup selection.
  await app.waitFor("id:session-composer-completion");
  await app.press("id:session-completion-item-0");
  await app.waitFor("text:cmd:composerSelectCompletion:0");

  // Context meter, unified Input proposal round-trip, Attach, Stop, and Send.
  await app.waitFor("id:session-composer-input");
  await app.waitFor("text:editor:Adopted:req=1:auth=7:text=");
  await app.type("id:session-composer-input", "ping");
  await app.waitFor("text:editor:Changed:req=1:auth=7:text=ping");
  await app.waitFor("id:session-context-meter");
  await app.waitFor("id:session-composer-attachments");
  await app.waitFor("id:session-composer-attachment-att-img-1");
  await app.waitFor("id:session-composer-attachment-att-file-1");
  await app.waitFor("id:session-composer-remove-attachment-att-img-1");
  await app.waitFor("id:session-composer-attach");
  await app.press("id:session-composer-stop");
  await app.waitFor("text:cmd:composerStop:");
  await app.press("id:session-composer-send");
  await app.waitFor("text:send:Changed:req=1:auth=7:text=ping");
  await app.waitFor("text:cmd:composerSend:");

  // Selector controls: model picker with >= 6 choices shows search input and dispatches select.
  await app.waitFor("id:session-picker-agent");
  await app.waitFor("id:session-picker-model");
  await app.press("id:session-picker-model");
  await app.waitFor("id:session-picker-search-model");
  await app.press("id:session-picker-opt-model-m6");
  await app.waitFor("text:cmd:composerSelectSetting:m6");

  // Options (mode) picker with >= 6 choices hides search input and redundant single-group header.
  await app.waitFor("id:session-picker-options");
  await app.press("id:session-picker-options");
  await app.waitFor("id:session-picker-opt-options-bypassPermissions");
  await app.waitFor("id:session-picker-opt-options-default");
  if (app.count("id:session-picker-search-options") !== 0) {
    throw new Error("expected options picker to hide search input");
  }
  if (app.count("text:Permission Mode") !== 0) {
    throw new Error("expected single-group options picker to hide redundant group header");
  }
  await app.press("id:session-picker-opt-options-plan");
  await app.waitFor("text:cmd:composerSelectSetting:plan");

  // Empty-content gating on Send: disabled + dimmed without text or attachments, whitespace stays disabled.
  await app.clear("id:session-composer-input");
  await app.press("id:fixture-toggle-attachments");
  await app.waitUntil(() => app.accessibility("id:session-composer-send")?.disabled === true);
  await app.waitUntil(() => (app.viewStyle("id:session-composer-send-surface")?.opacity ?? 1) < 0.7);

  await app.type("id:session-composer-input", "   ");
  await app.wait(160);
  if (app.accessibility("id:session-composer-send")?.disabled !== true) {
    throw new Error("expected send button to stay disabled for whitespace-only draft");
  }
  if ((app.viewStyle("id:session-composer-send-surface")?.opacity ?? 1) >= 0.7) {
    throw new Error("expected send button surface to stay dimmed for whitespace-only draft");
  }

  await app.clear("id:session-composer-input");
  await app.type("id:session-composer-input", "ready");
  await app.waitUntil(() => app.accessibility("id:session-composer-send")?.disabled !== true);
  await app.waitUntil(() => (app.viewStyle("id:session-composer-send-surface")?.opacity ?? 0) > 0.99);

  await app.clear("id:session-composer-input");
  await app.waitUntil(() => app.accessibility("id:session-composer-send")?.disabled === true);
  await app.waitUntil(() => (app.viewStyle("id:session-composer-send-surface")?.opacity ?? 1) < 0.7);

  await app.press("id:fixture-toggle-attachments");
  await app.waitUntil(() => app.accessibility("id:session-composer-send")?.disabled !== true);
  await app.waitUntil(() => (app.viewStyle("id:session-composer-send-surface")?.opacity ?? 0) > 0.99);
});

test("TSX mobile composer consolidates selectors into one bottom sheet", async () => {
  const app = await open("./fixtures/SessionsComposerHarness.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
  });
  await app.waitFor("id:mobile-agent-settings-trigger");
  await app.waitFor("id:session-composer-agent-mark");
  await app.press("id:mobile-agent-settings-trigger");
  await app.waitFor("id:mobile-agent-settings-sheet");
  await app.waitFor("id:mobile-sheet-agent-row");
  await app.waitFor("id:mobile-sheet-model-row");
  await app.waitFor("id:mobile-sheet-thinking-card");
  await app.waitFor("id:mobile-sheet-thinking-slider");
  await app.press("id:mobile-sheet-model-row");
  await app.waitFor("id:mobile-agent-settings-back");
  await app.waitFor("id:session-picker-search-model");
  await app.type("id:session-picker-search-model", "Flash");
  await app.waitFor("id:session-picker-opt-model-m6");
  await app.waitUntil(() => app.count("id:session-picker-opt-model-m1") === 0);
  await app.press("id:session-picker-opt-model-m6");
  await app.waitFor("text:cmd:composerSelectSetting:m6");
  await app.waitFor("id:mobile-sheet-model-row");

  // Mobile options drilldown with >= 6 choices hides search input.
  await app.waitFor("id:mobile-sheet-options-card");
  await app.press("id:mobile-sheet-option-group-row");
  await app.waitFor("id:session-picker-opt-options-bypassPermissions");
  if (app.count("id:session-picker-search-options") !== 0) {
    throw new Error("expected mobile options drilldown to hide search input");
  }
  await app.press("id:session-picker-opt-options-plan");
  await app.waitFor("text:cmd:composerSelectSetting:plan");
  await app.waitFor("id:mobile-sheet-options-card");
});

test("TSX mobile composer attach button opens photo/file sheet and batch imports", async () => {
  const app = await open("./fixtures/SessionsComposerHarness.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
  });
  app.onPick((pick) => {
    if (app.count("id:session-attach-sheet") !== 0) {
      throw new Error(
        `expected session-attach-sheet to unmount before ${pick.kind} picker opens`,
      );
    }
    if (!pick.multiple) {
      throw new Error(`expected multiple=true for ${pick.kind}`);
    }
    if (pick.kind === "images") {
      return [
        { name: "a.png", type: "image/png", data: new Uint8Array([137, 80, 78, 71]) },
        { name: "b.png", type: "image/png", data: new Uint8Array([137, 80, 78, 71]) },
      ];
    }
    return [
      { name: "notes.txt", type: "text/plain", data: new TextEncoder().encode("hello") },
      { name: "readme.md", type: "text/markdown", data: new TextEncoder().encode("# hi") },
    ];
  });

  await app.waitFor("id:session-composer-attach");
  await app.press("id:session-composer-attach");
  await app.waitFor("id:session-attach-sheet");
  await app.press("id:session-attach-photos");
  await app.waitFor("text:cmd:composerImportFiles:2:a.png,b.png");

  await app.press("id:session-composer-attach");
  await app.waitFor("id:session-attach-sheet");
  await app.press("id:session-attach-files");
  await app.waitFor("text:cmd:composerImportFiles:2:notes.txt,readme.md");
});

test("desktop group child expands inline with structured JSON parameters and raw toggle", async () => {
  const app = await open("./fixtures/SessionsTranscriptHarness.tsx", {
    width: 900,
    height: 720,
    platform: "macos",
  });
  await app.waitFor("id:session-transcript-list");
  await app.press("id:session-disclosure-1:2");
  await app.waitFor("id:session-row-activity-1:3");
  await app.press("id:session-disclosure-1:3");
  await app.waitFor("id:session-section-params-1:3:none:0:in");
  await app.waitFor("startLine");
  await app.waitFor("endLine");
  await app.press("id:session-section-mode-toggle-1:3:none:0:in");
  await app.waitUntil(() => app.count("id:session-section-params-1:3:none:0:in") === 0);
  await app.press("id:session-section-mode-toggle-1:3:none:0:in");
  await app.waitFor("id:session-section-params-1:3:none:0:in");
});

test("mobile iOS group child opens single-item Model Sheet with parameters and file preview sheet", async () => {
  const app = await open("./fixtures/SessionsTranscriptHarness.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
  });
  await app.waitFor("id:session-transcript-list");
  await app.press("id:session-disclosure-1:2");
  await app.waitFor("id:session-row-activity-1:3");
  await app.waitFor("id:session-row-activity-1:3b");

  // Tapping a grouped child opens the Model Sheet instead of expanding inline.
  await app.press("id:session-disclosure-1:3");
  await app.waitFor("id:session-activity-sheet");
  await app.waitFor("id:session-activity-sheet-title");
  await app.waitFor("id:session-activity-sheet-meta");
  await app.waitFor("read_file");
  await app.waitFor("Cargo.toml");
  await app.waitFor("id:session-section-params-1:3:none:0:in");
  await app.waitFor("path");
  await app.waitFor("startLine");
  await app.waitFor("1");
  await app.waitFor("Output");

  // Single-item sheet omits pagination controls and parent-group context.
  await app.waitUntil(() => app.count("id:session-activity-sheet-prev") === 0);
  await app.waitUntil(() => app.count("id:session-activity-sheet-next") === 0);
  await app.waitUntil(() => app.count("text:1 / 2") === 0);
  await app.waitUntil(() => app.count("text:Explored 2 files · 1/2") === 0);

  // Toggle structured Fields <-> Raw JSON inside the sheet.
  await app.press("id:session-section-mode-toggle-1:3:none:0:in");
  await app.waitUntil(() => app.count("id:session-section-params-1:3:none:0:in") === 0);
  await app.press("id:session-section-mode-toggle-1:3:none:0:in");
  await app.waitFor("id:session-section-params-1:3:none:0:in");

  await app.press("id:session-activity-sheet-close");
  await app.waitUntil(() => !app.shows("id:session-activity-sheet"));

  // Opening a different grouped child directly displays that item.
  await app.press("id:session-disclosure-1:3b");
  await app.waitFor("id:session-activity-sheet");
  await app.waitFor("bash");
  await app.waitFor("cargo test -p morino-ui-sessions");
  await app.press("id:session-activity-sheet-close");
  await app.waitUntil(() => !app.shows("id:session-activity-sheet"));

  // File attachment preview also uses a Model Sheet on mobile.
  await app.press("id:session-file-1:1:none:0:1");
  await app.waitFor("id:session-file-preview-sheet");
  await app.waitFor("# Architecture notes\nKeep attachments compact.");
  await app.press("id:session-file-preview-close");
  await app.waitUntil(() => !app.shows("id:session-file-preview-sheet"));
});

test("mobile Android group child opens and dismisses Model Sheet", async () => {
  const app = await open("./fixtures/SessionsTranscriptHarness.tsx", {
    width: 412,
    height: 915,
    platform: "android",
  });
  await app.waitFor("id:session-transcript-list");
  await app.press("id:session-disclosure-1:2");
  await app.waitFor("id:session-row-activity-1:3");
  await app.press("id:session-disclosure-1:3");
  await app.waitFor("id:session-activity-sheet");
  await app.waitFor("id:session-section-params-1:3:none:0:in");
  await app.press("id:session-activity-sheet-close");
  await app.waitUntil(() => !app.shows("id:session-activity-sheet"));
});

test("split panes share a single fullscreen image lightbox overlay", async () => {
  const app = await open("./fixtures/SessionsTranscriptHarness.tsx", {
    width: 1180,
    height: 760,
    platform: "macos",
  });
  await app.waitFor("id:session-transcript-list");
  await app.press("id:transcript-toggle-split");
  await app.waitUntil(() => app.count("id:session-transcript-list") === 2);

  await app.press("id:session-attachment-1:1:none:0:2 >> nth=0");
  await app.waitFor("id:session-image-lightbox");
  if (app.count("id:session-image-lightbox") !== 1) {
    throw new Error(
      `expected exactly one fullscreen lightbox across split panes, got ${app.count("id:session-image-lightbox")}`,
    );
  }
  await app.waitFor("diagram.png");
  await app.waitFor("id:session-lightbox-scroll");
  await app.waitFor("id:session-lightbox-image-frame");
  await app.waitFor("id:session-lightbox-image");
  await app.waitFor("id:session-lightbox-zoom-reset");
  await app.waitFor("id:session-lightbox-copy");
  await app.waitFor("id:session-lightbox-close");

  const readZoomLabel = () => app.texts("id:session-lightbox-zoom-reset").join("");
  if (readZoomLabel() !== "100%") {
    throw new Error(`expected initial zoom 100%, got "${readZoomLabel()}"`);
  }

  await app.press("id:session-lightbox-zoom-in");
  await app.waitUntil(() => readZoomLabel() === "125%");

  await app.wheel("id:session-lightbox-image-frame", { x: 0, y: -120 });
  await app.waitUntil(() => {
    const pct = Number.parseInt(readZoomLabel().replace("%", ""), 10);
    return Number.isFinite(pct) && pct > 125;
  });

  await app.press("id:session-lightbox-zoom-reset");
  await app.waitUntil(() => readZoomLabel() === "100%");

  await app.press("id:session-lightbox-zoom-out");
  await app.waitUntil(() => readZoomLabel() === "80%");

  await app.press("id:session-lightbox-close");
  await app.waitUntil(() => app.count("id:session-image-lightbox") === 0);

  await app.press("id:session-attachment-1:1:none:0:2 >> nth=0");
  await app.waitFor("id:session-image-lightbox");
  await app.waitUntil(() => readZoomLabel() === "100%");
  await app.press("id:session-lightbox-close");
  await app.waitUntil(() => app.count("id:session-image-lightbox") === 0);
});

test("mobile iOS image lightbox mounts zoomable scroll stage without desktop zoom bar", async () => {
  const app = await open("./fixtures/SessionsTranscriptHarness.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
  });
  await app.waitFor("id:session-transcript-list");
  await app.press("id:session-attachment-1:1:none:0:2");
  await app.waitFor("id:session-image-lightbox");
  await app.waitFor("id:session-lightbox-scroll");
  await app.waitFor("id:session-lightbox-image-frame");
  await app.waitFor("id:session-lightbox-image");
  if (app.shows("id:session-lightbox-zoom-reset")) {
    throw new Error("expected mobile zoom reset pill to stay hidden at 100%");
  }
  await app.press("id:session-lightbox-close");
  await app.waitUntil(() => app.count("id:session-image-lightbox") === 0);
});

test("group item headers, expanded prose, code cards, markdown, and nested rows stay strictly within group card bounds", async () => {
  type TreeNode = ReturnType<Awaited<ReturnType<typeof open>>["layoutTree"]>[number];
  const findById = (nodes: TreeNode[], testID: string): TreeNode | null => {
    for (const node of nodes) {
      if (node.testID === testID) return node;
      const hit = findById(node.children, testID);
      if (hit) return hit;
    }
    return null;
  };
  const collectTexts = (node: TreeNode, out: TreeNode[] = []): TreeNode[] => {
    if (node.type === "text") out.push(node);
    for (const child of node.children) collectTexts(child, out);
    return out;
  };
  const assertContained = (
    root: TreeNode,
    outerLeft: number,
    outerRight: number,
    label: string,
    verticalScrollIds: Set<string>,
    includeRoot = false,
  ) => {
    const walk = (node: TreeNode, path: string) => {
      const nodeLabel = node.testID ? `${path}/${node.testID}` : `${path}/${node.type}`;
      if (node.frame.width > 0 && node.frame.height > 0) {
        if (node.frame.x < outerLeft - 0.5) {
          throw new Error(
            `${label}: ${nodeLabel} overflows left edge (x=${node.frame.x}, min=${outerLeft})`,
          );
        }
        const right = node.frame.x + node.frame.width;
        if (right > outerRight + 0.5) {
          throw new Error(
            `${label}: ${nodeLabel} overflows right edge (right=${right}, max=${outerRight}, width=${node.frame.width})`,
          );
        }
      }
      if (node.type === "scroll" && (!node.testID || !verticalScrollIds.has(node.testID))) {
        return;
      }
      for (const child of node.children) walk(child, nodeLabel);
    };
    if (includeRoot) {
      walk(root, root.testID ?? root.type);
    } else {
      const rootLabel = root.testID ?? root.type;
      for (const child of root.children) walk(child, rootLabel);
    }
  };

  const checkDesktopBounds = async (
    app: Awaited<ReturnType<typeof open>>,
    label: string,
  ) => {
    const tree = app.layoutTree();
    const card = findById(tree, "session-row-activity-1:2b");
    if (!card) throw new Error(`${label}: missing group card session-row-activity-1:2b`);
    const outerLeft = card.frame.x;
    const outerRight = card.frame.x + card.frame.width - 1;
    const expectedBodyRight = card.frame.x + card.frame.width - 12;

    assertContained(
      card,
      outerLeft,
      outerRight,
      label,
      new Set(["session-group-scroll-1:2b"]),
    );

    for (const id of [
      "session-disclosure-body-1:2b:think",
      "session-disclosure-body-1:2b:tool",
      "session-disclosure-body-1:2b:md",
      "session-disclosure-body-1:2b:nested",
    ]) {
      const body = findById(tree, id);
      if (!body) throw new Error(`${label}: missing ${id}`);
      const bodyRight = body.frame.x + body.frame.width;
      if (bodyRight > expectedBodyRight + 0.5) {
        throw new Error(
          `${label}: ${id} right edge ${bodyRight} exceeds symmetric inset limit ${expectedBodyRight}`,
        );
      }
    }

    const thinkBody = findById(tree, "session-disclosure-body-1:2b:think");
    if (!thinkBody) throw new Error(`${label}: missing thinking body`);
    const thinkTexts = collectTexts(thinkBody).filter((n) => n.frame.width > 0);
    if (thinkTexts.length === 0) {
      throw new Error(`${label}: expected thinking text nodes`);
    }
    const proseNode = thinkTexts[0];
    if (proseNode.frame.x + proseNode.frame.width > expectedBodyRight + 0.5) {
      throw new Error(
        `${label}: thinking prose right edge ${proseNode.frame.x + proseNode.frame.width} exceeds ${expectedBodyRight}`,
      );
    }
    if (proseNode.frame.height <= 30) {
      throw new Error(
        `${label}: expected thinking prose to wrap onto multiple lines (height=${proseNode.frame.height})`,
      );
    }
  };

  // Desktop wide and narrow split viewports.
  const desktop = await open("./fixtures/SessionsTranscriptHarness.tsx", {
    width: 900,
    height: 720,
    platform: "macos",
  });
  await desktop.waitFor("id:session-transcript-list");
  await desktop.press("id:session-disclosure-1:2b");
  await desktop.waitFor("id:session-disclosure-1:2b:think");
  await desktop.press("id:session-disclosure-1:2b:think");
  await desktop.waitFor("id:session-disclosure-body-1:2b:think");
  await desktop.press("id:session-disclosure-1:2b:md");
  await desktop.waitFor("id:session-disclosure-body-1:2b:md");
  await desktop.press("id:session-disclosure-1:2b:tool");
  await desktop.waitFor("id:session-disclosure-body-1:2b:tool");
  await desktop.press("id:session-disclosure-1:2b:nested");
  await desktop.waitFor("id:session-disclosure-body-1:2b:nested");
  await desktop.wait(360);
  await checkDesktopBounds(desktop, "desktop-900");

  await desktop.setViewport(580, 720);
  await desktop.wait(200);
  await checkDesktopBounds(desktop, "desktop-580");

  await desktop.setViewport(840, 720);
  await desktop.press("id:transcript-toggle-split");
  await desktop.waitUntil(() => desktop.count("id:session-transcript-list") === 2);
  await desktop.wait(200);
  await checkDesktopBounds(desktop, "desktop-split-420");

  // Mobile iOS group card and single-item Model Sheet bounds.
  const mobile = await open("./fixtures/SessionsTranscriptHarness.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
  });
  await mobile.waitFor("id:session-transcript-list");
  await mobile.press("id:session-disclosure-1:2b");
  await mobile.waitFor("id:session-disclosure-1:2b:tool");
  await mobile.wait(360);
  const mobileTree = mobile.layoutTree();
  const mobileCard = findById(mobileTree, "session-row-activity-1:2b");
  if (!mobileCard) throw new Error("mobile: missing session-row-activity-1:2b");
  assertContained(
    mobileCard,
    mobileCard.frame.x,
    mobileCard.frame.x + mobileCard.frame.width - 1,
    "mobile-390-group",
    new Set(["session-group-scroll-1:2b"]),
  );

  await mobile.press("id:session-disclosure-1:2b:tool");
  await mobile.waitFor("id:session-activity-sheet");
  await mobile.waitFor("id:session-section-params-1:2b:tool:in");
  await mobile.wait(240);
  const sheetTree = mobile.layoutTree();
  const sheet = findById(sheetTree, "session-activity-sheet");
  if (!sheet) throw new Error("mobile: missing session-activity-sheet");
  const sheetLeft = sheet.frame.x;
  const sheetRight = sheet.frame.x + sheet.frame.width;
  for (const id of [
    "session-activity-sheet-title",
    "session-activity-sheet-meta",
    "session-activity-sheet-overview",
    "session-section-params-1:2b:tool:in",
    "session-code-scroll-1:2b:tool:out",
  ]) {
    const node = findById(sheetTree, id);
    if (!node) throw new Error(`mobile-sheet: missing ${id}`);
    assertContained(node, sheetLeft, sheetRight, `mobile-sheet:${id}`, new Set(), true);
  }
});

test("failed and unknown user messages show concise status and icon-only animated actions", async () => {
  type TreeNode = ReturnType<Awaited<ReturnType<typeof open>>["layoutTree"]>[number];
  const findById = (nodes: TreeNode[], testID: string): TreeNode | null => {
    for (const node of nodes) {
      if (node.testID === testID) return node;
      const hit = findById(node.children, testID);
      if (hit) return hit;
    }
    return null;
  };
  const collectTexts = (node: TreeNode, out: TreeNode[] = []): TreeNode[] => {
    if (node.type === "text") out.push(node);
    for (const child of node.children) collectTexts(child, out);
    return out;
  };

  for (const config of [
    { platform: "macos" as const, width: 900, height: 720 },
    { platform: "ios" as const, width: 390, height: 844 },
  ]) {
    const app = await open("./fixtures/SessionsTranscriptHarness.tsx", config);
    await app.waitFor("id:session-transcript-list");
    await app.waitFor("id:session-user-delivery-1:90");
    await app.waitFor("id:session-user-delivery-1:91");

    const label = `${config.platform}`;
    const tree = app.layoutTree();
    const failBar = findById(tree, "session-user-delivery-1:90");
    const unknownBar = findById(tree, "session-user-delivery-1:91");
    if (!failBar) throw new Error(`${label}: missing session-user-delivery-1:90`);
    if (!unknownBar) throw new Error(`${label}: missing session-user-delivery-1:91`);

    const failLabelTexts = app.texts("id:session-user-delivery-label-1:90");
    const unknownLabelTexts = app.texts("id:session-user-delivery-label-1:91");
    if (failLabelTexts.length !== 1 || failLabelTexts[0] !== "Failed to send") {
      throw new Error(`${label}: expected concise failed label, got ${JSON.stringify(failLabelTexts)}`);
    }
    if (unknownLabelTexts.length !== 1 || unknownLabelTexts[0] !== "Delivery uncertain") {
      throw new Error(`${label}: expected concise unknown label, got ${JSON.stringify(unknownLabelTexts)}`);
    }

    const failTexts = app.texts("id:session-user-delivery-1:90");
    const unknownTexts = app.texts("id:session-user-delivery-1:91");
    for (const forbidden of ["Delivery refused", "Draft retained", "agent disconnected", "Retry", "Edit", "Dismiss"]) {
      if (failTexts.some((t) => t.includes(forbidden))) {
        throw new Error(`${label}: unexpected verbose/button text "${forbidden}" in failed bar: ${JSON.stringify(failTexts)}`);
      }
    }
    for (const forbidden of ["check history", "do not resend", "Draft retained", "Resend", "Dismiss"]) {
      if (unknownTexts.some((t) => t.includes(forbidden))) {
        throw new Error(`${label}: unexpected verbose/button text "${forbidden}" in unknown bar: ${JSON.stringify(unknownTexts)}`);
      }
    }

    for (const btnId of [
      "session-local-retry-1:90",
      "session-local-edit-1:90",
      "session-local-dismiss-1:90",
      "session-local-resend-1:91",
      "session-local-dismiss-1:91",
    ]) {
      const btn = findById(tree, btnId);
      if (!btn) throw new Error(`${label}: missing action button ${btnId}`);
      const btnTexts = collectTexts(btn);
      if (btnTexts.length !== 0) {
        throw new Error(`${label}: expected icon-only button ${btnId}, found ${btnTexts.length} text node(s)`);
      }
      const renderedTexts = app.texts(`id:${btnId}`).filter((t) => t.trim().length > 0);
      if (renderedTexts.length !== 0) {
        throw new Error(`${label}: expected icon-only button ${btnId}, found texts: ${JSON.stringify(renderedTexts)}`);
      }
    }

    await app.press("id:session-local-retry-1:90");
    await app.waitFor("retryLocalMessage:local-fail-1");
    await app.press("id:session-local-edit-1:90");
    await app.waitFor("editLocalMessage:local-fail-1");
    await app.press("id:session-local-dismiss-1:90");
    await app.waitFor("dismissLocalMessage:local-fail-1");
    await app.press("id:session-local-resend-1:91");
    await app.waitFor("retryLocalMessage:local-unknown-1");
    await app.press("id:session-local-dismiss-1:91");
    await app.waitFor("dismissLocalMessage:local-unknown-1");
  }
});

test("chat markdown and user bubbles render smooth-selection canvas layers", async () => {
  type TreeNode = ReturnType<Awaited<ReturnType<typeof open>>["layoutTree"]>[number];
  const findById = (nodes: TreeNode[], testID: string): TreeNode | null => {
    for (const node of nodes) {
      if (node.testID === testID) return node;
      const hit = findById(node.children, testID);
      if (hit) return hit;
    }
    return null;
  };
  const countType = (node: TreeNode, target: string): number =>
    (node.type === target ? 1 : 0) +
    node.children.reduce((sum, child) => sum + countType(child, target), 0);

  const app = await open("./fixtures/SessionsTranscriptHarness.tsx", {
    width: 1180,
    height: 760,
    platform: "macos",
  });
  await app.waitFor("id:session-transcript-list");
  const tree = await app.layoutTree();
  const userContent = findById(tree, "session-user-content-1:1");
  if (!userContent) {
    throw new Error("missing user content container session-user-content-1:1");
  }
  if (countType(userContent, "canvas") < 1 || countType(userContent, "text") < 1) {
    throw new Error(
      `expected smooth-selection canvas alongside text in user bubble, got canvas=${countType(userContent, "canvas")} text=${countType(userContent, "text")}`,
    );
  }
  const transcript = findById(tree, "session-transcript-list");
  if (!transcript) {
    throw new Error("missing session-transcript-list");
  }
  if (countType(transcript, "canvas") < 2) {
    throw new Error(
      `expected smooth-selection canvases across assistant markdown and user bubble, got ${countType(transcript, "canvas")}`,
    );
  }
});

test("TSX transcript auto-fills short underflow, supports manual/wheel load-earlier, and loads at top of medium lists", async () => {
  const app = await open("./fixtures/SessionsTranscriptHarness.tsx", {
    width: 900,
    height: 720,
    platform: "macos",
  });
  await app.waitFor("id:session-transcript-list");

  // 1. Short underflow list auto-dispatches `older:viewportFill`, hides jump-to-latest, and renders manual button.
  await app.press("id:transcript-short-idle");
  await app.waitFor("Short message #1");
  await app.waitFor("id:session-history-load-earlier");
  await app.waitFor("text:older:viewportFill");
  await app.waitFor("text:historyCount:1");
  if (app.shows("id:session-jump-latest")) {
    throw new Error("expected jump-to-latest to stay hidden on short underflowing transcript");
  }

  // 2. Pressing the manual fallback button dispatches `older:reader`.
  await app.press("id:session-history-load-earlier");
  await app.waitFor("text:older:reader");
  await app.waitFor("text:historyCount:2");

  // 3. Wheeling upward on a short non-scrollable transcript dispatches `older:reader` after dedup window without showing jump-to-latest.
  await app.wait(450);
  await app.wheel("id:session-transcript-list", { x: 0, y: -120 });
  await app.waitFor("text:historyCount:3");
  await app.waitFor("text:older:reader");
  if (app.shows("id:session-jump-latest")) {
    throw new Error("expected jump-to-latest to stay hidden after upward wheel on short transcript");
  }

  // 4. Medium list (~1.3–1.6x viewport) does not auto-dispatch `viewportFill` at bottom, and loads `older:reader` when wheeled up to the top.
  await app.press("id:transcript-medium-idle");
  await app.waitFor("Medium transcript row #16\nSecond line to fill roughly 1.5 viewports.");
  await app.wait(220);
  await app.waitFor("text:historyCount:0");
  await app.wheel("id:session-transcript-list", { x: 0, y: -1200 });
  await app.wait(120);
  await app.wheel("id:session-transcript-list", { x: 0, y: -240 });
  await app.waitFor("text:older:reader");
});
