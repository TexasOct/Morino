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
});

test("TSX mobile composer attach button opens photo/file sheet and batch imports", async () => {
  const app = await open("./fixtures/SessionsComposerHarness.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
  });
  app.onPick((pick) => {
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
  await app.waitFor("id:session-lightbox-copy");
  await app.waitFor("id:session-lightbox-close");
  await app.press("id:session-lightbox-close");
  await app.waitUntil(() => app.count("id:session-image-lightbox") === 0);
});
