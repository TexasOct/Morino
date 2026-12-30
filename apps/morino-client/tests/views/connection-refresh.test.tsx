import { open, test } from "nsh/test";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

type App = Awaited<ReturnType<typeof open>>;

function panelIds(app: App): { first: string; second: string; browser: string } {
  const raw = app.texts("id:fixture-panel-ids").join("").trim();
  const [first = "", second = "", browser = ""] = raw.split("|");
  return { first, second, browser };
}

async function waitPanelIds(
  app: App,
  predicate: (ids: { first: string; second: string; browser: string }) => boolean,
): Promise<{ first: string; second: string; browser: string }> {
  await app.waitUntil(() => predicate(panelIds(app)), { timeout: 3000 });
  return panelIds(app);
}

async function waitPanelMeta(app: App, needle: string) {
  await app.waitUntil(
    () => app.texts("id:fixture-panel-meta").join("").includes(needle),
    { timeout: 3000 },
  );
}

function pillText(app: App, id: string): string {
  return app.texts(`id:${id}`).join("").trim();
}

async function waitPillText(app: App, id: string, pattern: RegExp) {
  await app.waitUntil(() => pattern.test(pillText(app, id)), { timeout: 3000 });
}

test("mobile cold start keeps the restored page and shows a panel-level connection pill", async () => {
  const refreshCalls: string[] = [];
  const app = await open("./fixtures/ConnectionRefreshHarness.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
    modules: {
      "morino-client/native": {
        "MorinoRuntime.refreshWorkspaces": () => {
          refreshCalls.push("refreshWorkspaces");
          return true;
        },
      },
    },
  });

  await app.waitFor("Restored offline page");
  const { first } = await waitPanelIds(app, (ids) => Boolean(ids.first));
  const pillId = `connection-refresh-pill-${first}`;
  await app.waitFor(`id:${pillId}`);
  await waitPillText(app, pillId, /连接中|Connecting/);
  check(app.count("id:mobile-disconnected-state") === 0, "mobile cold start must not render the disconnected takeover");
  check(app.count("id:surface-disconnected-state") === 0, "desktop disconnected takeover must not render");
  check(app.count("id:session-disconnected-empty") === 0, "session disconnected takeover must not render");
  check(app.count("id:sidebar-reconnect") === 0, "sidebar reconnect row must be removed");

  await app.press("id:fixture-set-syncing");
  await waitPillText(app, pillId, /正在同步|Syncing/);

  const getRefreshCount = () => refreshCalls.length;
  await app.press("id:fixture-set-reconnecting");
  await waitPillText(app, pillId, /正在重新连接.*刷新|Reconnecting.*Refresh/);
  check(
    app.accessibility(`id:${pillId}`)?.disabled !== true,
    "reconnecting pill must keep refresh action clickable",
  );
  await app.press(`id:${pillId}`);
  check(
    app.accessibility(`id:${pillId}`)?.disabled === true,
    "reconnecting pill must enter single-flight disabled state on tap",
  );
  await app.wait(950);
  check(getRefreshCount() === 1, `reconnecting pill click must fire once, got ${JSON.stringify(refreshCalls)}`);

  await app.press("id:fixture-set-disconnected");
  await waitPillText(app, pillId, /已断连.*刷新|Disconnected.*Refresh/);
  await app.press(`id:${pillId}`);
  await waitPillText(app, pillId, /正在重新连接|Reconnecting/);
  check(
    app.accessibility(`id:${pillId}`)?.disabled === true,
    "pill must enter a single-flight disabled state while refreshing",
  );
  await app.wait(950);
  await waitPillText(app, pillId, /已断连.*刷新|Disconnected.*Refresh/);
  check(
    app.accessibility(`id:${pillId}`)?.disabled !== true,
    "pill must leave single-flight disabled state after cooldown",
  );
  check(getRefreshCount() === 2, `pill click must be single-flight, got ${JSON.stringify(refreshCalls)}`);
  check(
    app.texts("id:fixture-refresh-log").join("").trim() === `${first},${first}`,
    "pill clicks must send refresh to its own panel",
  );
  check(app.shows("Restored offline page"), "page content must remain mounted during refresh");

  await app.press("id:fixture-set-connected");
  await app.waitFor(`id:${pillId}`, { state: "gone" });
  check(app.shows("Restored offline page"), "page content must remain mounted after reconnect");
});

test("desktop disconnected empty workspace shows a neutral empty shell with fallback pill", async () => {
  const app = await open("./fixtures/ConnectionRefreshHarness.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
  });
  await app.press("id:fixture-clear-page");
  await app.press("id:fixture-set-disconnected");
  await app.waitFor("id:surface-neutral-empty");
  const neutralText = app.texts("id:surface-neutral-empty").join(" ").trim();
  check(
    /已断连|未连接|Not connected|Disconnected/i.test(neutralText),
    `disconnected neutral empty state should show calm not-connected text, got ${JSON.stringify(neutralText)}`,
  );
  check(
    !/正在加载|Loading/i.test(neutralText),
    `disconnected neutral empty state must not show loading text, got ${JSON.stringify(neutralText)}`,
  );
  await app.waitFor("id:connection-refresh-pill-empty");
  await waitPillText(app, "connection-refresh-pill-empty", /已断连.*刷新|Disconnected.*Refresh/);
  check(app.count("id:surface-disconnected-state") === 0, "desktop disconnected takeover must not render");
  check(app.count("id:mobile-disconnected-state") === 0, "mobile disconnected takeover must not render");
  check(app.count("id:sidebar-reconnect") === 0, "sidebar reconnect row must be removed");
});

test("stale host row cannot mask pill when selected workspace snapshot is offline", async () => {
  const app = await open("./fixtures/ConnectionRefreshHarness.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
  });
  await app.press("id:fixture-set-stale-host-offline");
  await app.waitFor("Restored offline page");
  await waitPanelMeta(app, "offline:stale-host");
  const { first } = await waitPanelIds(app, (ids) => Boolean(ids.first));
  const pillId = `connection-refresh-pill-${first}`;
  await app.waitFor(`id:${pillId}`);
  await waitPillText(app, pillId, /已断连.*刷新|Disconnected.*Refresh/);
});

test("split backend panels mount independent pills across inline and retained modes", async () => {
  const app = await open("./fixtures/ConnectionRefreshHarness.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoRuntime.refreshWorkspaces": () => true,
      },
    },
  });

  await app.press("id:fixture-set-disconnected");
  await app.press("id:fixture-mount-split-backend");
  await app.waitFor("Restored offline page");
  await app.waitFor("Restored retained page");
  const { first, second } = await waitPanelIds(
    app,
    (ids) => Boolean(ids.first && ids.second && ids.first !== ids.second),
  );
  const pillA = `connection-refresh-pill-${first}`;
  const pillB = `connection-refresh-pill-${second}`;
  await app.waitFor(`id:${pillA}`);
  await app.waitFor(`id:${pillB}`);

  // Refreshing panel A locks only panel A and leaves panel B independently enabled.
  await app.press(`id:${pillA}`);
  await waitPillText(app, pillA, /正在重新连接|Reconnecting/);
  check(app.accessibility(`id:${pillA}`)?.disabled === true, "panel A pill must enter busy state");
  check(app.accessibility(`id:${pillB}`)?.disabled !== true, "panel B pill must remain independently clickable");

  await app.press(`id:${pillB}`);
  await waitPillText(app, pillB, /正在重新连接|Reconnecting/);
  await app.waitUntil(
    () => app.texts("id:fixture-refresh-log").join("").trim() === `${first},${second}`,
    { timeout: 2000 },
  );
});

test("local-only panels, settings, and host manager do not mount connection pills", async () => {
  const app = await open("./fixtures/ConnectionRefreshHarness.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
  });

  await app.press("id:fixture-set-disconnected");
  await app.press("id:fixture-mount-split-browser");
  await app.waitFor("Restored offline page");
  await app.waitFor("Local browser content");
  const { first, browser } = await waitPanelIds(
    app,
    (ids) => Boolean(ids.first && ids.browser && ids.first !== ids.browser),
  );
  await app.waitFor(`id:connection-refresh-pill-${first}`);
  check(
    app.count(`id:connection-refresh-pill-${browser}`) === 0,
    "requiresBackend=false panel must not mount a connection pill",
  );

  await app.press("id:fixture-open-settings");
  await app.waitFor(`id:connection-refresh-pill-${first}`, { state: "gone" });

  await app.press("id:fixture-close-settings");
  await app.waitFor(`id:connection-refresh-pill-${first}`);

  await app.press("id:fixture-open-host-manager");
  await app.waitFor(`id:connection-refresh-pill-${first}`, { state: "gone" });
});

test("multi-host panels resolve and reconnect only their offline host including cold-start backendId", async () => {
  const reconnectCalls: string[] = [];
  const refreshCalls: string[] = [];
  const app = await open("./fixtures/ConnectionRefreshHarness.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoHosts.reconnectHost": (hostKey: string) => {
          reconnectCalls.push(hostKey);
          return true;
        },
        "MorinoRuntime.refreshWorkspaces": () => {
          refreshCalls.push("refreshWorkspaces");
          return true;
        },
      },
    },
  });

  await app.press("id:fixture-set-multi-remote");
  await app.waitFor("Restored offline page");
  await waitPanelMeta(app, "offline:remote");
  const remoteIds = await waitPanelIds(app, (ids) => Boolean(ids.first));
  const remotePill = `connection-refresh-pill-${remoteIds.first}`;
  await app.waitFor(`id:${remotePill}`);
  await waitPillText(app, remotePill, /已断连.*刷新|Disconnected.*Refresh/);
  await app.press(`id:${remotePill}`);
  await app.wait(120);
  check(
    reconnectCalls.length === 1 && reconnectCalls[0] === "remote-1",
    `expected one remote host reconnect, got ${JSON.stringify(reconnectCalls)}`,
  );
  check(refreshCalls.length === 0, `multi-host pill must not trigger primary refresh, got ${JSON.stringify(refreshCalls)}`);

  // Cold-start without workspace rows still resolves remote-1 via host.backendId.
  reconnectCalls.length = 0;
  await app.press("id:fixture-set-multi-remote-cold");
  await app.waitFor("Restored offline page");
  await waitPanelMeta(app, "offline:remote-cold");
  const coldIds = await waitPanelIds(app, (ids) => Boolean(ids.first));
  const coldPill = `connection-refresh-pill-${coldIds.first}`;
  await app.waitFor(`id:${coldPill}`);
  await app.waitUntil(() => app.accessibility(`id:${coldPill}`)?.disabled !== true, { timeout: 2000 });
  await app.press(`id:${coldPill}`);
  await app.wait(120);
  check(
    reconnectCalls.length === 1 && reconnectCalls[0] === "remote-1",
    `cold-start backendId fallback must reconnect remote-1, got ${JSON.stringify(reconnectCalls)}`,
  );

  await app.press("id:fixture-set-multi-local");
  await waitPanelMeta(app, "offline:local");
  const localIds = await waitPanelIds(app, (ids) => Boolean(ids.first));
  await app.waitFor(`id:connection-refresh-pill-${localIds.first}`, { state: "gone" });
  check(app.shows("Restored offline page"), "online host page stays intact while another host is offline");
});

test("disconnected transcript keeps cached rows and shows a neutral empty skeleton without rows", async () => {
  const app = await open("./fixtures/SessionsDisconnectedHarness.tsx", {
    width: 900,
    height: 700,
    platform: "macos",
  });
  await app.waitFor("Cached transcript row stays visible.");
  check(app.count("id:session-disconnected-empty") === 0, "disconnected session takeover must be removed");
  check(app.count("id:session-transcript-list") === 1, "cached transcript rows must stay rendered");

  // Offline composer disables attach button without rendering hint text below the card.
  await app.waitFor("id:session-composer-attach");
  check(
    app.accessibility("id:session-composer-attach")?.disabled === true,
    "offline composer attach button must be disabled",
  );
  check(
    app.count("id:session-composer-delivery-hint") === 0,
    "composer must not render hint text below the card",
  );
  check(
    !app.shows("Draft saved locally."),
    "composer must not render delivery hint text below the card",
  );

  // Offline sidebar row opens panel without dispatching focusSession.
  const beforeRow = app.texts("id:disconnected-open-count").join("").trim();
  await app.press(`id:sessions-sidebar-row-${JSON.stringify({ workspace: { backend: "local", workspace: "00000000-0000-0000-0000-000000000001" }, session: "session-1" })}`);
  await app.waitUntil(() => app.texts("id:disconnected-open-count").join("").trim() !== beforeRow);
  check(
    app.texts("id:disconnected-focus-count").join("").trim() === "0",
    "offline sidebar row click must not dispatch focusSession",
  );

  // Refresh action reads session meta once and disposes the reader handle immediately.
  const deltaBefore = app.texts("id:disconnected-reader-delta").join("").trim();
  await app.press("id:disconnected-refresh-action");
  await app.waitUntil(() => app.texts("id:disconnected-rev").join("").trim() === "1");
  check(
    app.texts("id:disconnected-reader-delta").join("").trim() === deltaBefore,
    `refresh action leaked a SessionReader handle (before=${deltaBefore}, after=${app.texts("id:disconnected-reader-delta").join("").trim()})`,
  );

  await app.press("id:disconnected-empty");
  await app.waitFor("id:session-transcript-empty");
  check(app.count("id:session-disconnected-empty") === 0, "empty disconnected session must not use takeover page");
  check(app.count("id:session-transcript-list") === 0, "empty disconnected session renders neutral empty state");
  check(app.count("id:session-transcript-loading") === 0, "empty disconnected session must not spin forever");
});

test("mobile with no paired hosts shows pair onboarding instead of infinite loading spinner", async () => {
  const app = await open("./fixtures/ConnectionRefreshHarness.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
  });

  await app.press("id:fixture-set-mobile-no-hosts");
  await app.waitFor("id:surface-no-hosts-empty");
  await app.waitFor("id:empty-manage-hosts");
  const noHostsText = app.texts("id:surface-no-hosts-empty").join(" ");
  check(
    /Pair with a Morino host|配对一台 Morino 主机/.test(noHostsText),
    `expected translated shell-no-hosts-detail copy, got ${JSON.stringify(noHostsText)}`,
  );
  check(
    !noHostsText.includes("shell-no-hosts-detail"),
    `shell-no-hosts-detail must not render as a raw key, got ${JSON.stringify(noHostsText)}`,
  );
  check(
    app.count("id:surface-neutral-empty") === 0,
    "unpaired mobile must not show infinite loading workspace spinner",
  );
  check(
    app.count("id:connection-refresh-pill-empty") === 0,
    "unpaired mobile must not show a disconnected refresh pill with no hosts",
  );

  await app.press("id:fixture-set-mobile-offline-host");
  await app.waitFor("id:surface-neutral-empty");
  await app.waitFor("id:connection-refresh-pill-empty");
  check(
    app.count("id:surface-no-hosts-empty") === 0,
    "paired offline mobile host should show neutral waiting shell plus refresh pill",
  );
});
