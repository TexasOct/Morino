import type { HostAction } from "@morino/sdk";
import { MorinoNotifications } from "morino-client/native";
import { open, test } from "nsh/test";
import {
  confirmDialog,
  dismissConfirmation,
  executeFeedbackAction,
  getPendingToasts,
  getToasts,
  hasConfirmation,
  resetFeedbackForTest,
} from "@/surface/close/feedback";
import {
  closeMainPage,
  getActiveDrawerId,
  openMainPage,
  resetFrameForTest,
} from "@/surface/store";
import { installBuiltinPlugins } from "@/plugins/catalog";
import {
  getDrawerGeometry,
  isDrawerClosing,
  isDrawerOpen,
  resetDrawerForTest,
} from "@/state";

function assert(cond: boolean, message: string) {
  if (!cond) throw new Error(`Assertion failed: ${message}`);
}

function assertEq<T>(actual: T, expected: T, message: string) {
  if (actual !== expected) {
    throw new Error(
      `${message}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`,
    );
  }
}

function runSync(action: HostAction): boolean {
  const result = executeFeedbackAction(action);
  return typeof result === "boolean" ? result : false;
}

test("feedback drawer actions validate, defer close, preserve last active and clamp resize", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  resetDrawerForTest();
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:session-mounts-1");

  assertEq(
    runSync({ type: "ShowDrawer", drawerId: "missing-drawer" }),
    false,
    "unknown drawer rejected",
  );
  assert(!isDrawerOpen(), "rejected ShowDrawer leaves drawer closed");

  assertEq(
    runSync({ type: "ShowDrawer", drawerId: "git-drawer" }),
    true,
    "registered drawer shown",
  );
  assert(isDrawerOpen(), "drawer visible after ShowDrawer");
  assertEq(getActiveDrawerId(), "git-drawer", "active drawer id updated");

  const range = getDrawerGeometry();
  assertEq(runSync({ type: "ResizeDrawer", width: 9999 }), true, "resize accepted");
  assertEq(getDrawerGeometry().width, range.maxWidth, "resize clamps to max width");
  assertEq(runSync({ type: "ResizeDrawer", width: 10 }), true, "tiny resize accepted");
  if (range.mode === "docked") {
    assertEq(getDrawerGeometry().width, range.minWidth, "resize clamps to min width");
  } else {
    assertEq(getDrawerGeometry().width, range.maxWidth, "compact overlay keeps full viewport width");
  }

  const beforeNonFinite = getDrawerGeometry().width;
  assertEq(runSync({ type: "ResizeDrawer", width: Number.NaN }), false, "non-finite rejected");
  assertEq(getDrawerGeometry().width, beforeNonFinite, "non-finite resize ignored");

  assertEq(runSync({ type: "CloseDrawer" }), true, "CloseDrawer accepted");
  assert(!isDrawerOpen(), "close hides drawer immediately");
  assert(isDrawerClosing(), "close keeps drawer mounted while sliding out");
  assert(getDrawerGeometry().mounted, "geometry reports mounted while closing");

  assertEq(
    runSync({ type: "ShowDrawer", drawerId: "git-drawer" }),
    true,
    "reopen interrupts close",
  );
  assert(isDrawerOpen() && !isDrawerClosing(), "interrupted close reopens drawer");
  assertEq(runSync({ type: "FinishCloseDrawer" }), true, "stale finish accepted");
  assert(isDrawerOpen(), "stale FinishCloseDrawer is a no-op");

  runSync({ type: "CloseDrawer" });
  assertEq(runSync({ type: "FinishCloseDrawer" }), true, "finish accepted");
  assert(!isDrawerOpen() && !isDrawerClosing(), "drawer closed after finish");
  assertEq(getActiveDrawerId(), "git-drawer", "last active drawer retained after close");

  assertEq(
    runSync({ type: "ShowDrawer", drawerId: "git-drawer" }),
    true,
    "last active drawer can be recalled",
  );

  openMainPage("settings");
  runSync({ type: "CloseDrawer" });
  assert(!isDrawerOpen() && !isDrawerClosing(), "main page forces immediate close");
  closeMainPage();

  resetDrawerForTest();
  resetFrameForTest();
});

test("toast channel ignores empty and duplicate rows, caps active rows and queues overflow", () => {
  resetFeedbackForTest();

  assertEq(runSync({ type: "ShowToast", message: "", level: "info" }), true, "empty toast");
  assertEq(getToasts().length, 0, "empty toast ignored");

  assertEq(runSync({ type: "ShowToast", message: "Saved", level: "success" }), true, "toast");
  assertEq(runSync({ type: "ShowToast", message: "Saved", level: "success" }), true, "dup toast");
  assertEq(getToasts().length, 1, "same message and level deduped");

  assertEq(runSync({ type: "ShowToast", message: "Saved", level: "error" }), true, "level toast");
  assertEq(getToasts().length, 2, "same message at another level allowed");

  runSync({ type: "ShowToast", message: "first", level: "info" });
  runSync({ type: "ShowToast", message: "second", level: "warning" });
  runSync({ type: "ShowToast", message: "third", level: "info" });
  assertEq(getToasts().length, 3, "three active toasts");
  assertEq(getPendingToasts().length, 2, "overflow queued");

  resetFeedbackForTest();
});

test("notification bridge delivers events into the App toast stack", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:session-mounts-1");
  const sent = MorinoNotifications.publish("Parity notification", "info");
  assert(sent, "publish returned false");
  await app.waitFor("Parity notification");
});

test("drawer shortcuts and dragging the mounted split handle update the window", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:session-mounts-1");
  await app.keyboard.press("mod+shift+i");
  await app.waitFor("id:files-drawer-host");
  await app.press("id:drawer-tab-git-drawer");
  await app.waitFor("id:git-drawer-host");
  await app.keyboard.press("mod+shift+i");
  await app.press("id:pane-split-menu");
  await app.press("id:pane-menu-split-horizontal");
  const handle = "id:split-handle-split-2";
  await app.waitFor(handle);
  const before = app.layout(handle);
  await app.drag(handle, { x: 120 });
  const after = app.layout(handle);
  assert(!!before && !!after && after.x > before.x, "drag moves the splitter right");
});

test("confirmDialog queues prompts and cancel resolves each active prompt", async () => {
  resetFeedbackForTest();

  const first = confirmDialog("First prompt", "One");
  const second = confirmDialog("Second prompt", "Two");
  assert(hasConfirmation(), "first prompt is active");
  dismissConfirmation();
  assertEq(await first, false, "cancel resolves the active prompt false");
  assert(hasConfirmation(), "queued prompt is promoted");
  dismissConfirmation();
  assertEq(await second, false, "queued prompt cancel resolves false");
  assert(!hasConfirmation(), "queue drained after last prompt");

  resetFeedbackForTest();
});

test("right drawer resize grip, overlay presentation and scrim close", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:session-mounts-1");

  await app.keyboard.press("mod+shift+i");
  await app.waitFor("id:right-drawer");
  const before = app.layout("id:right-drawer");
  assert(!!before, "docked drawer laid out");

  await app.drag("id:drawer-resize-grip", { x: -80 });
  const after = app.layout("id:right-drawer");
  assert(
    !!after && after.width > before!.width + 40,
    "dragging the leading grip left widens the drawer",
  );

  await app.setViewport(680, 780);
  await app.waitFor("id:drawer-overlay-panel");
  await app.waitFor("id:drawer-overlay-scrim");
  await app.press("id:drawer-overlay-scrim", { position: { x: 20, y: 200 } });
  await app.waitFor("id:drawer-overlay-scrim", { state: "gone" });
  assert(!app.shows("id:drawer-overlay-scrim"), "scrim unmounts after slide-out");
});

test("right drawer keeps plugin drawer mounted across unrelated surface updates", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:session-mounts-1");

  await app.keyboard.press("mod+shift+i");
  await app.waitFor("id:files-drawer-host");
  await app.press("id:add-tab-trigger");
  await app.press("Pure TSX Notes");
  await app.waitFor("Pure TSX (Zero Rust)");
  await app.waitFor("id:files-drawer-host");
  await app.press("id:sidebar-panel-session-1");
  await app.waitFor("id:files-drawer-host");
  await app.keyboard.press("mod+shift+i");
  await app.waitFor("id:right-drawer", { state: "gone" });
});

test("mobile keyboard height insets the shell content stage above the software keyboard", async () => {
  const app = await open("../../App.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
  });
  await app.waitFor("id:shell-content-stage");
  const before = app.layout("id:shell-content-stage");
  assert(!!before && before.y + before.height >= 840, "content stage fills full mobile height initially");

  await app.setKeyboardHeight(320);
  const raised = app.layout("id:shell-content-stage");
  assert(
    !!raised && raised.y + raised.height <= 844 - 320 + 1,
    `content stage shrinks above keyboard, got bottom=${raised ? raised.y + raised.height : "null"}`,
  );

  await app.setKeyboardHeight(0);
  const restored = app.layout("id:shell-content-stage");
  assert(
    !!restored && restored.y + restored.height >= 840,
    `content stage restores after keyboard dismiss, got bottom=${restored ? restored.y + restored.height : "null"}`,
  );
});

test("mobile toast floats near the top below the mobile titlebar", async () => {
  const app = await open("../../App.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
  });
  await app.waitFor("id:shell-titlebar");
  const sent = MorinoNotifications.publish("Mobile top toast", "success");
  assert(sent, "publish returned false");
  await app.waitFor("Mobile top toast");
  const headerRect = app.layout("id:shell-titlebar");
  const toastRect = app.layout("id:framework-toasts");
  assert(!!headerRect, "titlebar laid out");
  assert(!!toastRect, "toast container laid out");
  assert(
    toastRect!.y >= headerRect!.y + headerRect!.height,
    `mobile toast must render below header (toast.y=${toastRect!.y}, headerBottom=${headerRect!.y + headerRect!.height})`,
  );
  assert(
    toastRect!.y < 180,
    `mobile toast should stay near top of viewport (toast.y=${toastRect!.y})`,
  );
});
