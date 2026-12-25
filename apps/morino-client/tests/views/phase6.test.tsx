import { open, test } from "nsh/test";
import { updateBannerInfo } from "@/shell/updateModel";
import { MorinoNotifications, MorinoUpdates } from "morino-client/native";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("update banner projects updater phases and actions", () => {
  const base = {
    version: "1.2.0", automatic: true, nightlyChannel: null, lastSuccess: null,
    downloaded: 0, total: null, canInstall: false, canOpenPage: false,
  };
  const available = updateBannerInfo({ ...base, status: "available", canOpenPage: true });
  check(available.visible && available.canDownload && available.canOpen && available.canRemind, "available actions");
  const downloading = updateBannerInfo({ ...base, status: "downloading", downloaded: 50, total: 100 });
  check(downloading.visible && downloading.canCancel && downloading.progress === 0.5, "download progress");
  const disabled = updateBannerInfo({ ...base, status: "disabled" });
  check(!disabled.visible && !disabled.canCheck, "disabled banner visible");
  const error = updateBannerInfo({ ...base, status: "error:offline" });
  check(error.visible && error.canCheck && error.labelKey === "settings-updates-offline", "offline error mapping");
});


test("close choice dialog supports cancel, Escape and hide-to-menu-bar actions", async () => {
  const app = await open("./fixtures/CloseChoiceHarness.tsx", { width: 900, height: 600, platform: "macos" });
  await app.waitFor("id:open-close-choice");
  await app.press("id:open-close-choice");
  await app.waitFor("id:close-choice-dialog");
  await app.press("id:close-choice-cancel");
  await app.waitFor("id:close-choice-dialog", { state: "gone" });
  await app.press("id:open-close-choice");
  await app.waitFor("id:close-choice-dialog");
  await app.keyboard.press("escape");
  await app.waitFor("id:close-choice-dialog", { state: "gone" });
  await app.press("id:open-close-choice");
  await app.waitFor("id:close-choice-dialog");
  await app.press("id:close-choice-hide");
  await app.waitFor("id:close-choice-dialog", { state: "gone" });
});

test("updates bridge exposes a structured snapshot and check command", () => {
  const snapshot = MorinoUpdates.snapshot();
  check(typeof snapshot.status === "string", "update status missing");
  check(typeof snapshot.automatic === "boolean", "update automatic flag missing");
  const next = MorinoUpdates.checkNow();
  check(typeof next === "boolean", "checkNow did not return bool");
});


test("notification bridge delivers events into the App toast stack", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:session-mounts-1");
  const sent = MorinoNotifications.publish("Parity notification", "info");
  check(sent, "publish returned false");
  await app.waitFor("Parity notification");
});
