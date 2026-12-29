import { open, test } from "nsh/test";
import { MorinoUpdates } from "morino-client/native";
import { updateBannerInfo } from "@/shell/updateModel";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("update banner projects one-click update-and-restart phases and versioned copy", () => {
  const base = {
    version: "1.2.0",
    automatic: true,
    nightlyChannel: null,
    lastSuccess: null,
    downloaded: 0,
    total: null,
    canInstall: true,
    canOpenPage: false,
  };
  const available = updateBannerInfo({ ...base, status: "available", canOpenPage: true });
  check(
    available.visible &&
      available.canUpdateAndRestart &&
      !available.canOpen &&
      available.canRemind &&
      available.labelKey === "settings-updates-available" &&
      available.version === "1.2.0",
    "available actions with installable package",
  );
  check(!("canDownload" in available), "download-only flag must be removed");

  const pageOnly = updateBannerInfo({ ...base, status: "available", canInstall: false, canOpenPage: true });
  check(!pageOnly.canUpdateAndRestart && pageOnly.canOpen, "page-only fallback when canInstall is false");

  const downloading = updateBannerInfo({
    ...base,
    status: "downloading",
    downloaded: 14 * 1024 * 1024,
    total: 28 * 1024 * 1024,
  });
  check(
    downloading.visible &&
      downloading.canCancel &&
      downloading.progress === 0.5 &&
      downloading.percentText === "50%" &&
      downloading.transferText === "14.0 / 28.0 MB" &&
      downloading.labelKey === "settings-updates-downloading-version",
    `download progress mismatch: ${JSON.stringify(downloading)}`,
  );

  const ready = updateBannerInfo({ ...base, status: "ready", canOpenPage: true });
  check(
    ready.visible &&
      ready.canUpdateAndRestart &&
      !ready.canOpen &&
      ready.labelKey === "settings-updates-ready-version",
    "ready phase mapping",
  );

  const opening = updateBannerInfo({ ...base, status: "opening" });
  check(opening.visible && opening.busy && opening.labelKey === "settings-updates-opening-version", "opening phase mapping");

  const failed = updateBannerInfo({ ...base, status: "downloadFailed", canOpenPage: true });
  check(
    failed.visible &&
      failed.canUpdateAndRestart &&
      failed.canOpen &&
      failed.labelKey === "settings-updates-failed-version",
    "downloadFailed offers retry and download page",
  );

  const disabled = updateBannerInfo({ ...base, status: "disabled", canInstall: false });
  check(!disabled.visible && !disabled.canCheck, "disabled banner hidden");

  const error = updateBannerInfo({ ...base, status: "error:offline", canInstall: false });
  check(!error.visible && error.canCheck && error.labelKey === "settings-updates-offline", "offline error banner hidden");

  const checkError = updateBannerInfo({ ...base, status: "error", canInstall: false });
  check(!checkError.visible && checkError.canCheck, "check error banner hidden");

  const checking = updateBannerInfo({ ...base, status: "checking", canInstall: false });
  check(!checking.visible && checking.busy, "checking banner hidden");

  const upToDate = updateBannerInfo({ ...base, status: "upToDate", canInstall: false });
  check(!upToDate.visible, "upToDate banner hidden");

  const idle = updateBannerInfo({ ...base, status: "idle", canInstall: false });
  check(!idle.visible, "idle banner hidden");
});

test("updates bridge exposes a structured snapshot and check command", () => {
  const snapshot = MorinoUpdates.snapshot();
  check(typeof snapshot.status === "string", "update status missing");
  check(typeof snapshot.automatic === "boolean", "update automatic flag missing");
  const next = MorinoUpdates.checkNow();
  check(typeof next === "boolean", "checkNow did not return bool");
});

test("sidebar update banner renders interpolated version text and update-and-restart action", async () => {
  const app = await open("./fixtures/UpdateBannerHarness.tsx", {
    width: 900,
    height: 600,
    platform: "macos",
  });
  await app.waitFor("id:sidebar-update-banner");
  const title = app.texts("id:update-banner-title").join("").trim();
  check(title.includes("1.2.3-nightly.202612281200"), `expected version in banner title, got ${JSON.stringify(title)}`);
  check(!title.includes("{") && !title.includes("settings-updates-"), `uninterpolated i18n title: ${title}`);
  const cta = app.texts("id:update-banner-install").join("").trim();
  check(cta === "Update and Restart" || cta === "更新并重启", `unexpected CTA label: ${JSON.stringify(cta)}`);
  check(app.count("id:update-banner-download") === 0, "download-only button must not exist");

  await app.press("id:mode-downloading");
  await app.waitFor("id:update-banner-progress");
  const pct = app.texts("id:update-banner-percent").join("").trim();
  const transfer = app.texts("id:update-banner-transfer").join("").trim();
  check(pct === "48%", `expected 48%, got ${JSON.stringify(pct)}`);
  check(transfer === "14.4 / 30.0 MB", `expected 14.4 / 30.0 MB, got ${JSON.stringify(transfer)}`);

  await app.press("id:mode-failed");
  await app.waitFor("id:update-banner-open");
  check(app.count("id:update-banner-install") === 1, "failed state keeps retry button");
  const retryLabel = app.texts("id:update-banner-install").join("").trim();
  check(retryLabel === "Retry" || retryLabel === "重试", `unexpected retry label: ${JSON.stringify(retryLabel)}`);

  await app.press("id:mode-page-only");
  await app.waitFor("id:update-banner-open");
  check(app.count("id:update-banner-install") === 0, "page-only state hides Update and Restart");
  const openPageTitle = app.texts("id:update-banner-title").join("").trim();
  check(openPageTitle.includes("1.2.3-nightly.202612281200"), `expected version in page-only title, got ${JSON.stringify(openPageTitle)}`);
  const openLabel = app.texts("id:update-banner-open").join("").trim();
  check(openLabel === "Open Download Page" || openLabel === "打开下载页", `unexpected open-page label: ${JSON.stringify(openLabel)}`);
});

test("sidebar update banner is hidden on iOS and visible on Android", async () => {
  const iosApp = await open("./fixtures/UpdateBannerHarness.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
  });
  await iosApp.waitFor("id:mode-available");
  check(iosApp.count("id:sidebar-update-banner") === 0, "sidebar update banner must stay hidden on iOS");

  const androidApp = await open("./fixtures/UpdateBannerHarness.tsx", {
    width: 390,
    height: 844,
    platform: "android",
  });
  await androidApp.waitFor("id:sidebar-update-banner");
  const cta = androidApp.texts("id:update-banner-install").join("").trim();
  check(cta === "Update and Restart" || cta === "更新并重启", `unexpected Android CTA label: ${JSON.stringify(cta)}`);
});
