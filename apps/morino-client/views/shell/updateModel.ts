import type { UpdateSnapshot } from "morino-client/native";

export type UpdateBannerPhase =
  | "idle"
  | "checking"
  | "available"
  | "downloading"
  | "ready"
  | "opening"
  | "downloadFailed"
  | "error";

export interface UpdateBannerInfo {
  visible: boolean;
  phase: UpdateBannerPhase;
  tone: "running" | "done" | "error" | "idle";
  labelKey: string;
  version: string | null;
  downloaded: number;
  total: number | null;
  transferText: string | null;
  percentText: string | null;
  busy: boolean;
  canUpdateAndRestart: boolean;
  canCancel: boolean;
  canOpen: boolean;
  canRemind: boolean;
  canCheck: boolean;
  progress: number | null;
}

function formatSizeWithUnit(bytes: number, divisor: number, decimals: boolean): string {
  const value = bytes / divisor;
  return decimals ? value.toFixed(1) : String(Math.round(value));
}

function formatTransfer(downloaded: number, total: number | null): {
  transferText: string | null;
  percentText: string | null;
} {
  if (!(downloaded > 0)) return { transferText: null, percentText: null };
  const ref = total && total > 0 ? total : downloaded;
  const [unit, divisor, decimals] =
    ref >= 1024 * 1024 * 1024
      ? ["GB", 1024 * 1024 * 1024, true]
      : ref >= 1024 * 1024
        ? ["MB", 1024 * 1024, true]
        : ref >= 1024
          ? ["KB", 1024, false]
          : ["B", 1, false];
  if (total && total > 0) {
    const done = formatSizeWithUnit(Math.min(downloaded, total), divisor, decimals);
    const totalStr = formatSizeWithUnit(total, divisor, decimals);
    const pct = Math.round(Math.max(0, Math.min(1, downloaded / total)) * 100);
    return {
      transferText: `${done} / ${totalStr} ${unit}`,
      percentText: `${pct}%`,
    };
  }
  return {
    transferText: `${formatSizeWithUnit(downloaded, divisor, decimals)} ${unit}`,
    percentText: null,
  };
}

export function updateBannerInfo(snapshot: UpdateSnapshot | null | undefined): UpdateBannerInfo {
  const status = snapshot?.status ?? "disabled";
  const version = snapshot?.version?.trim() ? snapshot.version.trim() : null;
  const downloaded = Math.max(0, snapshot?.downloaded ?? 0);
  const total = snapshot?.total && snapshot.total > 0 ? snapshot.total : null;
  const progress =
    status === "downloading" && total !== null
      ? Math.max(0, Math.min(1, downloaded / total))
      : null;
  const { transferText, percentText } =
    status === "downloading"
      ? formatTransfer(downloaded, total)
      : { transferText: null, percentText: null };
  const canInstall = Boolean(snapshot?.canInstall);
  const hasPage = Boolean(snapshot?.canOpenPage);
  const base = {
    version,
    downloaded,
    total,
    transferText,
    percentText,
    progress,
    busy: false,
    canUpdateAndRestart: false,
    canCancel: false,
    canOpen: false,
    canRemind: false,
    canCheck: false,
  };
  switch (status) {
    case "available":
      return {
        ...base,
        visible: true,
        phase: "available",
        tone: "running",
        labelKey: version ? "settings-updates-available" : "settings-updates-install-restart",
        canUpdateAndRestart: canInstall,
        canOpen: hasPage && !canInstall,
        canRemind: true,
      };
    case "downloading":
      return {
        ...base,
        visible: true,
        phase: "downloading",
        tone: "running",
        labelKey: version ? "settings-updates-downloading-version" : "settings-updates-downloading",
        busy: true,
        canCancel: true,
      };
    case "ready":
      return {
        ...base,
        visible: true,
        phase: "ready",
        tone: "done",
        labelKey: version ? "settings-updates-ready-version" : "settings-updates-dmg-ready",
        canUpdateAndRestart: canInstall,
        canOpen: hasPage && !canInstall,
        canRemind: true,
      };
    case "opening":
      return {
        ...base,
        visible: true,
        phase: "opening",
        tone: "running",
        labelKey: version ? "settings-updates-opening-version" : "settings-updates-opening-dmg",
        busy: true,
      };
    case "downloadFailed":
      return {
        ...base,
        visible: true,
        phase: "downloadFailed",
        tone: "error",
        labelKey: version ? "settings-updates-failed-version" : "settings-updates-dmg-failed",
        canUpdateAndRestart: canInstall,
        canOpen: hasPage,
        canRemind: true,
      };
    case "error":
    case "error:offline":
      return {
        ...base,
        visible: false,
        phase: "error",
        tone: "error",
        labelKey: status === "error:offline" ? "settings-updates-offline" : "settings-updates-failed",
        canCheck: true,
      };
    case "checking":
      return {
        ...base,
        visible: false,
        phase: "checking",
        tone: "running",
        labelKey: "settings-updates-checking",
        busy: true,
      };
    case "upToDate":
      return {
        ...base,
        visible: false,
        phase: "idle",
        tone: "idle",
        labelKey: "settings-updates-current",
        canCheck: true,
      };
    case "idle":
      return {
        ...base,
        visible: false,
        phase: "idle",
        tone: "idle",
        labelKey: "settings-updates-idle",
        canCheck: true,
      };
    default:
      return {
        ...base,
        visible: false,
        phase: "idle",
        tone: "idle",
        labelKey: "settings-updates-disabled",
      };
  }
}
