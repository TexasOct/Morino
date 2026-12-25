import type { UpdateSnapshot } from "morino-client/native";

export interface UpdateBannerInfo {
  visible: boolean;
  tone: "running" | "done" | "error" | "idle";
  labelKey: string;
  canDownload: boolean;
  canCancel: boolean;
  canOpen: boolean;
  canRemind: boolean;
  canCheck: boolean;
  canInstall: boolean;
  progress: number | null;
}

export function updateBannerInfo(snapshot: UpdateSnapshot | null | undefined): UpdateBannerInfo {
  const status = snapshot?.status ?? "disabled";
  const progress = snapshot && snapshot.total && snapshot.total > 0
    ? Math.max(0, Math.min(1, snapshot.downloaded / snapshot.total))
    : null;
  const base = { progress, canDownload: false, canCancel: false, canOpen: false, canRemind: false, canCheck: false, canInstall: false };
  switch (status) {
    case "available":
      return { ...base, visible: true, tone: "running", labelKey: "settings-updates-available", canDownload: true, canOpen: Boolean(snapshot?.canOpenPage), canRemind: true };
    case "downloading":
      return { ...base, visible: true, tone: "running", labelKey: "settings-updates-downloading", canCancel: true };
    case "ready":
      return { ...base, visible: true, tone: "done", labelKey: "settings-updates-dmg-ready", canOpen: Boolean(snapshot?.canOpenPage), canInstall: Boolean(snapshot?.canInstall) };
    case "opening":
      return { ...base, visible: true, tone: "running", labelKey: "settings-updates-opening-dmg" };
    case "downloadFailed":
      return { ...base, visible: true, tone: "error", labelKey: "settings-updates-dmg-failed", canDownload: true, canOpen: Boolean(snapshot?.canOpenPage) };
    case "error":
    case "error:offline":
      return { ...base, visible: true, tone: "error", labelKey: status === "error:offline" ? "settings-updates-offline" : "settings-updates-failed", canCheck: true };
    case "checking":
      return { ...base, visible: true, tone: "running", labelKey: "settings-updates-checking" };
    case "upToDate":
      return { ...base, visible: false, tone: "idle", labelKey: "settings-updates-current", canCheck: true };
    case "idle":
      return { ...base, visible: false, tone: "idle", labelKey: "settings-updates-idle", canCheck: true };
    default:
      return { ...base, visible: false, tone: "idle", labelKey: "settings-updates-disabled" };
  }
}
