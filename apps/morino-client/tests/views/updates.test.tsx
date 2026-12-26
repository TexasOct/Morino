import { test } from "nsh/test";
import { MorinoUpdates } from "morino-client/native";
import { updateBannerInfo } from "@/shell/updateModel";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("update banner projects updater phases and actions", () => {
  const base = {
    version: "1.2.0",
    automatic: true,
    nightlyChannel: null,
    lastSuccess: null,
    downloaded: 0,
    total: null,
    canInstall: false,
    canOpenPage: false,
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

test("updates bridge exposes a structured snapshot and check command", () => {
  const snapshot = MorinoUpdates.snapshot();
  check(typeof snapshot.status === "string", "update status missing");
  check(typeof snapshot.automatic === "boolean", "update automatic flag missing");
  const next = MorinoUpdates.checkNow();
  check(typeof next === "boolean", "checkNow did not return bool");
});
