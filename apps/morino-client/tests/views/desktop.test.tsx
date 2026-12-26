import { open, test } from "nsh/test";
import { trayMenuItems } from "@/host/desktop";
import { hostProfile, quantizeWindowGeometry, t } from "@/state";
import { MorinoHost } from "morino-client/native";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

interface TestMenuItem {
  label?: string;
  type?: string;
  disabled?: boolean;
  onSelect?: () => void;
}

test("tray menu mirrors AppKit rows, order, and disabled status", () => {
  const open = trayMenuItems(true, true);
  check(open.length === 4, "connected open tray has four rows");
  check((open[0] as TestMenuItem).label === t("window-tray-open"), "open row first");
  check((open[0] as TestMenuItem).onSelect !== undefined, "open row is actionable");
  check((open[1] as TestMenuItem).type === "separator", "separator after open");
  check((open[2] as TestMenuItem).label === t("window-quit-client"), "close-window row");
  check((open[3] as TestMenuItem).label === t("window-quit-service"), "quit row last");

  const hidden = trayMenuItems(false, true);
  check(hidden.length === 3, "closed window tray omits close-window row");
  check((hidden[0] as TestMenuItem).label === t("window-tray-open"), "closed window can reopen");
  check((hidden[1] as TestMenuItem).type === "separator", "closed window separator");
  check((hidden[2] as TestMenuItem).label === t("window-quit-service"), "closed window quit row");

  const offline = trayMenuItems(false, false);
  check(offline.length === 4, "offline tray keeps startup status and retry");
  check((offline[0] as TestMenuItem).label === t("window-tray-startup-failed"), "startup status first");
  check((offline[0] as TestMenuItem).disabled === true, "startup status is disabled");
  check((offline[1] as TestMenuItem).label === t("window-tray-retry"), "retry row second");
  check((offline[2] as TestMenuItem).type === "separator", "offline separator");
  check((offline[3] as TestMenuItem).label === t("window-quit-service"), "offline quit row last");
});

test("quit request failure supports retry and keep-running, then quits on success", async () => {
  const calls: Array<[string, boolean]> = [];
  let cancelled = 0;
  let outcome = {
    status: "failed" as "ok" | "failed",
    keepRunning: true,
    retry: true,
    quitWithoutStopping: true,
  };
  const app = await open("../../App.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoHost.beforeQuit": (kind: string, force: boolean) => {
          calls.push([kind, force]);
          return outcome;
        },
        "MorinoHost.setActivationPolicy": () => true,
        "MorinoHost.activate": () => true,
      },
      "nsh/desktop": {
        "Application.cancelQuitRequest": () => { cancelled += 1; },
      },
    },
  });
  await app.waitFor("id:session-mounts-1");
  await app.quitRequest();
  await app.waitFor("id:quit-failure-dialog");
  const firstCalls = calls.length;
  check(firstCalls === 1, "first quit request called beforeQuit once");
  check(calls[0]![0] === "quitService" && calls[0]![1] === false, "quit request used non-forced service stop");
  check(!app.quit(), "failed beforeQuit must not quit");

  await app.press("id:quit-failure-retry");
  await app.waitFor("id:quit-failure-dialog");
  const callsAfterRetry = calls.length;
  check(callsAfterRetry === 2, "retry called beforeQuit again");
  check(calls[1]![1] === false, "retry kept non-forced service stop");

  const cancelledBeforeKeep = cancelled;
  await app.press("id:quit-failure-keep");
  await app.waitFor("id:quit-failure-dialog", { state: "gone" });
  check(!app.quit(), "keep-running leaves the app open");
  check(cancelled > cancelledBeforeKeep, "keep-running cancels the pending quit request");

  outcome = {
    status: "ok",
    keepRunning: false,
    retry: false,
    quitWithoutStopping: false,
  };
  await app.quitRequest();
  check(app.quit(), "successful beforeQuit quits the app");
  check(calls.at(-1)![0] === "quitService" && calls.at(-1)![1] === false, "last quit request was non-forced");
});

test("quit failure force path retries beforeQuit with force and quits", async () => {
  const calls: Array<[string, boolean]> = [];
  let outcome = {
    status: "failed" as "ok" | "failed",
    keepRunning: true,
    retry: true,
    quitWithoutStopping: true,
  };
  const app = await open("../../App.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoHost.beforeQuit": (kind: string, force: boolean) => {
          calls.push([kind, force]);
          return outcome;
        },
        "MorinoHost.setActivationPolicy": () => true,
        "MorinoHost.activate": () => true,
      },
    },
  });
  await app.waitFor("id:session-mounts-1");
  await app.quitRequest();
  await app.waitFor("id:quit-failure-dialog");
  check(!app.quit(), "failed beforeQuit must not quit");

  outcome = {
    status: "ok",
    keepRunning: false,
    retry: false,
    quitWithoutStopping: false,
  };
  await app.press("id:quit-failure-force");
  check(app.quit(), "force path quits after forced beforeQuit succeeds");
  check(calls.length === 2, "force path called beforeQuit twice");
  check(calls[1]![0] === "quitService" && calls[1]![1] === true, "force path used forced beforeQuit");
});

test("reopen shows the closed main window and restores Dock activation", async () => {
  const policies: string[] = [];
  let activations = 0;
  const app = await open("../../App.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoHost.beforeQuit": () => ({
          status: "ok",
          keepRunning: false,
          retry: false,
          quitWithoutStopping: false,
        }),
        "MorinoHost.setActivationPolicy": (mode: string) => {
          policies.push(mode);
          return true;
        },
        "MorinoHost.activate": () => {
          activations += 1;
          return true;
        },
      },
    },
  });
  await app.waitFor("id:session-mounts-1");
  if (!app.windowIds().includes("main")) throw new Error("main window missing");
  await app.window("main").pressClose();
  await app.waitFor("id:close-choice-dialog");
  await app.press("id:close-choice-close");
  await app.waitUntil(() => app.window("main").state() === null, { timeout: 5000 });
  check(policies.includes("accessory"), "closing the window enters tray activation policy");

  await app.reopen();
  await app.waitUntil(() => app.window("main").state() !== null, { timeout: 5000 });
  check(activations > 0, "reopen activated the app");
  check(!app.quit(), "reopen keeps the app running");
});

test("quit request from tray mode works with the main window closed", async () => {
  const calls: Array<[string, boolean]> = [];
  const app = await open("../../App.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoHost.beforeQuit": (kind: string, force: boolean) => {
          calls.push([kind, force]);
          return {
            status: "ok",
            keepRunning: false,
            retry: false,
            quitWithoutStopping: false,
          };
        },
        "MorinoHost.setActivationPolicy": () => true,
        "MorinoHost.activate": () => true,
      },
    },
  });
  await app.waitFor("id:session-mounts-1");
  await app.window("main").pressClose();
  await app.waitFor("id:close-choice-dialog");
  await app.press("id:close-choice-close");
  await app.waitUntil(() => app.window("main").state() === null, { timeout: 5000 });

  await app.quitRequest();
  await app.waitUntil(() => calls.length === 1, { timeout: 2000 });
  check(calls[0]![1] === false, "tray-mode quit runs non-forced beforeQuit");
  check(app.quit(), "tray-mode quit request quits the app");
});

test("MorinoHost.bootstrap is explicit and idempotent in test mode", () => {
  check(MorinoHost.bootstrap(), "first bootstrap succeeds");
  check(MorinoHost.bootstrap(), "repeated bootstrap stays ready");
});

test("host profile exposes geometry quantum", () => {
  const profile = MorinoHost.hostProfile();
  check(profile.host === "appkit" || profile.host === "gpui", `unexpected host ${profile.host}`);
  const local = hostProfile();
  check(local.geometryQuantum === profile.geometryQuantum, "store host profile drifted");
  if (profile.geometryQuantum > 0) {
    check(
      quantizeWindowGeometry(1180.4) === Math.round(1180.4 / profile.geometryQuantum) * profile.geometryQuantum,
      "geometry quantum did not snap",
    );
  } else {
    check(quantizeWindowGeometry(1180.4) === 1180.4, "exact host must not snap geometry");
  }
});
