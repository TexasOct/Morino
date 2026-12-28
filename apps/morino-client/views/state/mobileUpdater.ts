import { openUrl, platform, signal } from "nsh";
import { checkForUpdate, downloadUpdate, installAndRestart, shellInfo, type AppUpdate } from "nsh/updater";
import { MorinoNotifications, MorinoStorage, MorinoUpdates, type UpdateSnapshot } from "morino-client/native";
import { t } from "@/state/preferences";
import { attachLiveUpdates, setUpdaterActions } from "@/state/system";

const STORAGE_AUTO = "morino.mobile.updater.automatic";
const STORAGE_CHANNEL = "morino.mobile.updater.channel";
const STORAGE_REMIND = "morino.mobile.updater.remind";
const LEGACY_ANDROID_AUTO = "morino.android.updater.automatic";
const LEGACY_ANDROID_CHANNEL = "morino.android.updater.channel";
const LEGACY_ANDROID_REMIND = "morino.android.updater.remind";
const AUTO_INTERVAL_MS = 6 * 3600 * 1000;
const REMINDER_INTERVAL_MS = 24 * 3600 * 1000;

interface RemindEntry {
  version: string;
  until: number;
}

const isMobileUpdaterPlatform = () => platform.os === "android" || platform.os === "ios";

const currentSnapshot = signal<UpdateSnapshot>({
  status: "disabled",
  version: null,
  automatic: true,
  nightlyChannel: null,
  lastSuccess: null,
  downloaded: 0,
  total: null,
  canInstall: false,
  canOpenPage: false,
});

let started = false;
let lastAttemptAt = 0;
let activeCandidate: AppUpdate | null = null;
let downloadAbort: AbortController | null = null;
let commandUnsub: (() => void) | null = null;

function readWithFallback(key: string, legacyKey: string): string | null {
  return MorinoStorage.get(key) ?? MorinoStorage.get(legacyKey);
}

function readAutomatic(): boolean {
  const raw = readWithFallback(STORAGE_AUTO, LEGACY_ANDROID_AUTO);
  if (raw === "false") return false;
  if (raw === "true") return true;
  return true;
}

function readNightly(): boolean {
  const raw = readWithFallback(STORAGE_CHANNEL, LEGACY_ANDROID_CHANNEL);
  if (raw === "nightly") return true;
  if (raw === "stable") return false;
  const ver = shellInfo().version ?? "";
  return ver.includes("-nightly.");
}

function readRemind(): RemindEntry | null {
  const raw = readWithFallback(STORAGE_REMIND, LEGACY_ANDROID_REMIND);
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as Partial<RemindEntry>;
    if (typeof parsed.version === "string" && typeof parsed.until === "number") {
      return { version: parsed.version, until: parsed.until };
    }
  } catch {
    // Ignore corrupt reminder state.
  }
  return null;
}

function writeRemind(entry: RemindEntry | null) {
  if (!entry) {
    MorinoStorage.remove(STORAGE_REMIND);
    MorinoStorage.remove(LEGACY_ANDROID_REMIND);
  } else {
    MorinoStorage.set(STORAGE_REMIND, JSON.stringify(entry));
  }
}

function formatUtcNow(): string {
  const now = new Date();
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${now.getUTCFullYear()}-${pad(now.getUTCMonth() + 1)}-${pad(now.getUTCDate())} ${pad(now.getUTCHours())}:${pad(now.getUTCMinutes())}`;
}

function publish(next: UpdateSnapshot) {
  currentSnapshot.set(next);
  try {
    const result: unknown = MorinoUpdates.syncExternal(next);
    if (result && typeof (result as Promise<unknown>).catch === "function") {
      void (result as Promise<unknown>).catch(() => {});
    }
  } catch {
    // Isolated tests or older native bindings may omit syncExternal.
  }
}

function patch(partial: Partial<UpdateSnapshot>) {
  publish({ ...currentSnapshot(), ...partial });
}

function isAbortError(err: unknown): boolean {
  if (!err || typeof err !== "object") return false;
  const record = err as { name?: unknown; code?: unknown };
  return record.name === "AbortError" || record.code === "ABORT_ERR";
}

function isPermissionRequired(err: unknown): boolean {
  if (!err || typeof err !== "object") return false;
  const record = err as { code?: unknown };
  return record.code === "ERR_NSH_UPDATE_PERMISSION_REQUIRED";
}

function releasePageUrl(candidate: AppUpdate): string {
  const match = candidate.url.match(/^(https:\/\/github\.com\/[^/]+\/[^/]+)\/releases\/download\/([^/]+)\//);
  if (match) return `${match[1]}/releases/tag/${match[2]}`;
  return candidate.url;
}

async function performCheck(manual: boolean): Promise<boolean> {
  if (!isMobileUpdaterPlatform()) return false;
  const snap = currentSnapshot();
  if (snap.status === "checking" || snap.status === "downloading" || snap.status === "opening") {
    return false;
  }
  if (!manual) {
    if (!snap.automatic || snap.status === "ready") return false;
    if (lastAttemptAt > 0 && Date.now() - lastAttemptAt < AUTO_INTERVAL_MS) return false;
  }
  lastAttemptAt = Date.now();
  const nightly = Boolean(snap.nightlyChannel);
  patch({ status: "checking", downloaded: 0, total: null });
  try {
    const found = await checkForUpdate(nightly ? { channel: "nightly" } : undefined);
    const lastSuccess = formatUtcNow();
    if (!found) {
      activeCandidate = null;
      patch({
        status: "upToDate",
        version: null,
        lastSuccess,
        downloaded: 0,
        total: null,
        canInstall: false,
        canOpenPage: false,
      });
      return true;
    }
    activeCandidate = found;
    const remind = readRemind();
    const snoozed = !manual && remind !== null && remind.version === found.version && Date.now() < remind.until;
    if (snoozed) {
      patch({
        status: "idle",
        version: null,
        lastSuccess,
        downloaded: 0,
        total: null,
        canInstall: false,
        canOpenPage: false,
      });
      return true;
    }
    if (!snoozed || manual) writeRemind(null);
    // On iOS `nsh/updater` sets `canInstall: false` because IPAs are sideloaded;
    // keep `canOpenPage: true` so the user can jump directly to the release page.
    const canInstall = platform.os === "android" && Boolean(found.canInstall);
    patch({
      status: "available",
      version: found.version,
      lastSuccess,
      downloaded: 0,
      total: null,
      canInstall,
      canOpenPage: Boolean(found.url),
    });
    return true;
  } catch (err) {
    const msg = err instanceof Error ? err.message.toLowerCase() : String(err).toLowerCase();
    const offline =
      msg.includes("network") ||
      msg.includes("offline") ||
      msg.includes("timeout") ||
      msg.includes("connect") ||
      msg.includes("resolve");
    patch({
      status: offline ? "error:offline" : "error",
      downloaded: 0,
      total: null,
    });
    return false;
  }
}

async function runInstall(): Promise<boolean> {
  if (!activeCandidate || platform.os !== "android") return false;
  patch({ status: "opening", downloaded: 0, total: null });
  try {
    await installAndRestart();
    // Android keeps the app alive while the system package installer is open;
    // returning to `ready` lets the user retry cleanly if they dismiss it.
    patch({ status: "ready", downloaded: 0, total: null });
    return true;
  } catch (err) {
    if (isPermissionRequired(err)) {
      patch({ status: "ready", downloaded: 0, total: null });
      try {
        MorinoNotifications.publish(t("settings-updates-android-permission-required"), "warning");
      } catch {
        // Ignore if notification bridge is unavailable.
      }
      return false;
    }
    patch({ status: "downloadFailed", downloaded: 0, total: null });
    return false;
  }
}

export function mobileCheckNow(): boolean {
  void performCheck(true);
  return true;
}

export function mobileUpdateAndRestart(): boolean {
  if (platform.os !== "android" || !activeCandidate) return false;
  const snap = currentSnapshot();
  if (!snap.canInstall) return false;
  if (snap.status === "ready") {
    void runInstall();
    return true;
  }
  if (snap.status !== "available" && snap.status !== "downloadFailed") return false;
  if (downloadAbort) return false;
  const abort = new AbortController();
  downloadAbort = abort;
  const candidate = activeCandidate;
  patch({ status: "downloading", version: candidate.version, downloaded: 0, total: null });
  void (async () => {
    try {
      await downloadUpdate(
        (progress) => {
          if (downloadAbort !== abort) return;
          patch({
            status: "downloading",
            version: candidate.version,
            downloaded: Math.max(0, Math.round(progress.received)),
            total: typeof progress.total === "number" && progress.total > 0 ? Math.round(progress.total) : null,
          });
        },
        { signal: abort.signal },
      );
      if (downloadAbort !== abort) return;
      downloadAbort = null;
      patch({ status: "ready", version: candidate.version, downloaded: 0, total: null });
      await runInstall();
    } catch (err) {
      if (downloadAbort !== abort) return;
      downloadAbort = null;
      if (isAbortError(err)) {
        patch({ status: "available", version: candidate.version, downloaded: 0, total: null });
      } else {
        patch({ status: "downloadFailed", version: candidate.version, downloaded: 0, total: null });
      }
    }
  })();
  return true;
}

export function mobileCancel(): boolean {
  if (downloadAbort) {
    const abort = downloadAbort;
    downloadAbort = null;
    abort.abort();
    if (activeCandidate) {
      patch({ status: "available", version: activeCandidate.version, downloaded: 0, total: null });
    }
    return true;
  }
  return false;
}

export function mobileRemindLater(): boolean {
  if (!activeCandidate) return false;
  writeRemind({ version: activeCandidate.version, until: Date.now() + REMINDER_INTERVAL_MS });
  mobileCancel();
  patch({ status: "idle", version: null, downloaded: 0, total: null, canInstall: false, canOpenPage: false });
  return true;
}

export function mobileOpenPage(): boolean {
  if (!activeCandidate?.url) return false;
  void openUrl(releasePageUrl(activeCandidate));
  return true;
}

export function mobileSetAutomatic(enabled: boolean) {
  MorinoStorage.set(STORAGE_AUTO, enabled ? "true" : "false");
  patch({ automatic: enabled });
}

export function mobileSetNightlyChannel(nightly: boolean): boolean {
  const snap = currentSnapshot();
  if (snap.nightlyChannel === nightly) return false;
  if (snap.status === "checking" || snap.status === "downloading" || snap.status === "opening") {
    return false;
  }
  MorinoStorage.set(STORAGE_CHANNEL, nightly ? "nightly" : "stable");
  writeRemind(null);
  activeCandidate = null;
  lastAttemptAt = 0;
  publish({
    status: "idle",
    version: null,
    automatic: snap.automatic,
    nightlyChannel: nightly,
    lastSuccess: null,
    downloaded: 0,
    total: null,
    canInstall: false,
    canOpenPage: false,
  });
  void performCheck(false);
  return true;
}

/** Starts the Android/iOS `nsh/updater` driver and binds it to both TSX and Rust Settings. */
export function startMobileUpdater(): boolean {
  if (!isMobileUpdaterPlatform() || started) return false;
  started = true;
  const info = shellInfo();
  const enabled = Boolean(info.version);
  const initial: UpdateSnapshot = {
    status: enabled ? "idle" : "disabled",
    version: null,
    automatic: readAutomatic(),
    nightlyChannel: enabled ? readNightly() : null,
    lastSuccess: null,
    downloaded: 0,
    total: null,
    canInstall: false,
    canOpenPage: false,
  };
  publish(initial);
  attachLiveUpdates(currentSnapshot);
  setUpdaterActions({
    checkNow: mobileCheckNow,
    updateAndRestart: mobileUpdateAndRestart,
    cancel: mobileCancel,
    remindLater: mobileRemindLater,
    openPage: mobileOpenPage,
    setAutomatic: mobileSetAutomatic,
    setNightlyChannel: mobileSetNightlyChannel,
  });
  try {
    commandUnsub?.();
    commandUnsub = MorinoUpdates.onExternalCommand((cmd) => {
      switch (cmd.command) {
        case "checkNow":
          mobileCheckNow();
          break;
        case "updateAndRestart":
          mobileUpdateAndRestart();
          break;
        case "cancel":
          mobileCancel();
          break;
        case "remindLater":
          mobileRemindLater();
          break;
        case "openPage":
          mobileOpenPage();
          break;
        case "setAutomatic":
          if (typeof cmd.value === "boolean") mobileSetAutomatic(cmd.value);
          break;
        case "setNightlyChannel":
          if (typeof cmd.value === "boolean") mobileSetNightlyChannel(cmd.value);
          break;
      }
    });
  } catch {
    // Isolated previews may omit the native bridge.
  }
  if (enabled) {
    setTimeout(() => {
      void performCheck(false);
    }, 300);
  }
  return true;
}

export const startAndroidUpdater = startMobileUpdater;
