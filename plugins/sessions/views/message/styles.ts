/**
 * Message style tokens, row visual resolution, static Tailwind tone mappers,
 * and NSH `<TextView>` reading presets owned directly in TSX.
 *
 * Every Tailwind class string is static so NSH's compile-time CSS extractor
 * collects all rules.
 */
import type { IconName } from "@morino/kit";
import type { TextViewClasses, TextViewStyles } from "nsh/base";
import type { RowVisualStyleDto, TranscriptRowDto } from "../state/types";

export interface MessageStyleTokens {
  userMaxWidthDesktop: number;
  userMaxWidthMobile: number;
  bubbleRadiusDesktop: number;
  bubbleRadiusMobile: number;
  bubbleTailRadius: number;
  turnGapDesktop: number;
  turnGapMobile: number;
  replyGapDesktop: number;
  replyGapMobile: number;
  mediaTileSize: number;
  inlineAttachmentLimit: number;
  readingMaxWidth: number;
  readingInsetDesktop: number;
  readingInsetMobile: number;
  h1Tracking: number;
  h2Tracking: number;
  toolGroupMaxHeight: number;
  toolDurationMinWidth: number;
}

/** Shared message layout metrics matching the Dia reading scale. */
export const MESSAGE_STYLE: MessageStyleTokens = {
  userMaxWidthDesktop: 70,
  userMaxWidthMobile: 84,
  bubbleRadiusDesktop: 24,
  bubbleRadiusMobile: 20,
  bubbleTailRadius: 6,
  turnGapDesktop: 19,
  turnGapMobile: 18,
  replyGapDesktop: 11,
  replyGapMobile: 6,
  mediaTileSize: 64,
  inlineAttachmentLimit: 4,
  readingMaxWidth: 656,
  readingInsetDesktop: 12,
  readingInsetMobile: 16,
  h1Tracking: -0.495,
  h2Tracking: -0.159,
  toolGroupMaxHeight: 480,
  toolDurationMinWidth: 54,
};

/**
 * Resolves the canonical icon, semantic tones, trailing metadata visibility,
 * outcome indicator, and surface role for one projected `TranscriptRowDto`.
 * Group headers deliberately never inherit child command failure red.
 */
export function resolveRowVisual(
  row: TranscriptRowDto,
  groupedChild: boolean,
): RowVisualStyleDto {
  const statusOnly = Boolean(row.statusOnly);
  const compactInfo = Boolean(row.compactInfo);
  const commandGroup = Boolean(row.commandGroup);
  const statusIsActivity = Boolean(row.statusIsActivity);

  const running =
    (row.activityVisual === "tool" || row.activityVisual === "group") &&
    row.activityState === "running";

  const showOutcomeSlot =
    row.activityVisual === "tool" || row.activityVisual === "thinking";
  const showToolRunningDots = showOutcomeSlot && row.activityState === "running";
  const showDurationSlot =
    showOutcomeSlot &&
    (Boolean(row.executionDurationText) || row.activityState === "running");
  const summaryMono =
    !row.group && row.activityVisual !== "thinking" && row.activityVisual !== "notice";

  const visibleStatus =
    statusIsActivity &&
    showOutcomeSlot &&
    (row.activityState === "running" ||
      row.activityState === "succeeded" ||
      row.activityState === "failed")
      ? ""
      : row.status;

  const hideActivityStatus =
    (row.activityVisual === "group" &&
      row.activityState !== "queued" &&
      row.activityState !== "running" &&
      row.activityState !== "waitingForInput") ||
    (row.activityVisual === "group" && row.activityState === "running") ||
    (row.activityState === "succeeded" && !row.error);

  const alertIcon =
    row.alertTone === "error"
      ? "circle-x"
      : row.alertTone === "warning"
        ? "triangle-alert"
        : row.alertTone === "info"
          ? "info"
          : null;

  let icon = "list";
  if (statusOnly) {
    icon = "fold";
  } else if (alertIcon) {
    icon = alertIcon;
  } else if (commandGroup) {
    icon = "square-terminal";
  } else {
    switch (row.activityVisual) {
      case "thinking":
        icon = "brain";
        break;
      case "tool":
        icon = "list";
        break;
      case "code":
        icon = "code";
        break;
      case "group":
        icon = "layers";
        break;
      case "notice":
      case "diagnosticReport":
        icon = "info-circle";
        break;
      default:
        icon = "list";
        break;
    }
  }

  let iconTone = "quiet";
  if (running) {
    iconTone = "running";
  } else if (row.alertTone) {
    iconTone = row.alertTone;
  } else if (row.error && !row.group) {
    iconTone = "error";
  } else if (row.activityVisual === "thinking" && !groupedChild) {
    iconTone = "muted";
  }

  let titleTone = "muted";
  if (running) {
    titleTone = "running";
  } else if (row.alertTone) {
    titleTone = "body";
  } else if (groupedChild && row.activityVisual === "thinking") {
    titleTone = "quiet";
  }

  const statusTone = !row.group && row.error ? "error" : "muted";

  let outcomeIcon: string | null = null;
  let outcomeTone: string | null = null;
  const suppressGroupedThinking =
    groupedChild &&
    row.activityVisual === "thinking" &&
    !row.error &&
    row.activityState === "succeeded";
  if (
    showOutcomeSlot &&
    !suppressGroupedThinking &&
    row.activityState !== "queued" &&
    row.activityState !== "running" &&
    row.activityState !== "waitingForInput"
  ) {
    if (row.error) {
      outcomeIcon = "circle-x";
      outcomeTone = "error";
    } else if (row.activityState === "succeeded") {
      outcomeIcon = "circle-check";
      outcomeTone = "done";
    } else if (row.activityState === "failed") {
      outcomeIcon = "circle-x";
      outcomeTone = "error";
    } else if (row.activityState === "cancelled") {
      outcomeIcon = "minus";
      outcomeTone = "muted";
    } else if (row.activityState === "interrupted") {
      outcomeIcon = "alert-circle";
      outcomeTone = "warning";
    }
  }

  let surface = "none";
  if (statusOnly) {
    surface = "statusOnly";
  } else if (!groupedChild) {
    if (row.alertTone === "error") surface = "alertError";
    else if (row.alertTone === "warning") surface = "alertWarning";
    else if (row.group) surface = "group";
    else if (row.disclosure || row.expandable) surface = "inset";
  }

  return {
    icon,
    iconTone,
    titleTone,
    statusTone,
    visibleStatus,
    visibleActivityStatus: hideActivityStatus ? "" : row.activityStatus,
    showToolRunningDots,
    showOutcomeSlot,
    showDurationSlot,
    summaryMono,
    outcomeIcon,
    outcomeTone,
    surface,
    running,
    statusOnly,
    compactInfo,
    commandGroup,
  };
}

type SemanticColorToken =
  | "icon"
  | "icon-active"
  | "muted-foreground"
  | "primary"
  | "status-error"
  | "status-warning"
  | "status-done";

/** Maps a semantic icon tone to an NSH color token name. */
export function iconToneToken(tone: string, emphasized: boolean): SemanticColorToken {
  if (emphasized) return "icon-active";
  switch (tone) {
    case "running":
      return "primary";
    case "error":
      return "status-error";
    case "warning":
      return "status-warning";
    case "done":
      return "status-done";
    case "info":
      return "primary";
    case "muted":
    case "quiet":
    default:
      return "icon";
  }
}

/** Maps a semantic title tone to a static Tailwind text color class. */
export function titleToneClass(tone: string, emphasized: boolean): string {
  if (emphasized) return "text-foreground";
  switch (tone) {
    case "running":
      return "text-primary";
    case "body":
      return "text-foreground";
    case "quiet":
    case "muted":
    default:
      return "text-muted-foreground";
  }
}

/** Maps a semantic status tone to a static Tailwind text color class. */
export function statusToneClass(tone: string): string {
  switch (tone) {
    case "error":
      return "text-destructive";
    case "warning":
      return "text-status-warning";
    case "done":
      return "text-status-done";
    case "muted":
    default:
      return "text-muted-foreground";
  }
}

/** Maps a semantic outcome tone to an NSH color token name. */
export function outcomeToneToken(tone: string | null): SemanticColorToken {
  switch (tone) {
    case "error":
      return "status-error";
    case "done":
      return "status-done";
    case "warning":
      return "status-warning";
    default:
      return "muted-foreground";
  }
}

/** Resolves the leading icon glyph for a disclosure row (hover/open shows chevron). */
export function disclosureIconName(
  visual: RowVisualStyleDto,
  open: boolean,
  hovered: boolean,
): IconName {
  if (open) return "chevron-down";
  if (hovered) return "chevron-right";
  return visual.icon as IconName;
}

const DESKTOP_READING_CLASSES: TextViewClasses = {
  root: "w-full min-w-0 gap-0 text-[14.5px] leading-[23.2px] text-foreground",
  paragraph: "mb-[8px]",
  heading: "font-semibold text-foreground",
  heading1: "text-[22px] leading-[28px] mb-[2px]",
  heading2: "text-[18px] leading-[24px] mt-[16px] mb-[2px]",
  heading3: "text-[15.5px] leading-[21px] mt-[19px] mb-[7px]",
  heading4: "text-[15.5px] leading-[21px] mt-[19px] mb-[7px]",
  heading5: "text-[14.5px] leading-[23.2px] mt-[4px]",
  heading6: "text-[14.5px] leading-[23.2px] mt-[4px] text-muted-foreground",
  strong: "font-semibold text-foreground",
  code: "text-[11.8px] leading-[23.2px] text-foreground bg-foreground/7 px-[5px] py-[1px] rounded-[4.5px]",
  link: "text-primary underline",
  blockquote: "pl-[12px] py-[4px] border-l-2 border-border text-foreground",
  alert: "pl-[16px] rounded-[10px] text-foreground",
  codeBlock: "w-full min-w-0 my-[8px] rounded-[12px] overflow-hidden border border-border/60 bg-card",
  codeBlockScroll: "w-full min-w-0",
  codeBlockCode: "text-[13px] leading-[20px] text-foreground px-[12px] py-[8px]",
  table: "text-[14.5px] leading-[23.2px] w-full min-w-0 my-[8px]",
  tableScroll: "w-full min-w-0",
  tableGrid: "rounded-[8px] overflow-hidden border border-border",
  tableHead: "bg-foreground/6",
  tableCell: "border-b border-border px-[12px] py-[6px]",
  tableHeaderCell: "text-[14.5px] leading-[23.2px] font-semibold text-foreground",
  listMarker: "text-muted-foreground",
  rule: "border-border/60",
};

const MOBILE_READING_CLASSES: TextViewClasses = {
  root: "w-full min-w-0 gap-0 text-[16px] leading-[24px] text-foreground",
  paragraph: "mb-[6px]",
  heading: "font-semibold text-foreground",
  heading1: "text-[22px] leading-[28px] mb-[2px]",
  heading2: "text-[18px] leading-[24px] mt-[16px] mb-[2px]",
  heading3: "text-[15.5px] leading-[21px] mt-[19px] mb-[7px]",
  heading4: "text-[15.5px] leading-[21px] mt-[19px] mb-[7px]",
  heading5: "text-[16px] leading-[24px] mt-[4px]",
  heading6: "text-[16px] leading-[24px] mt-[4px] text-muted-foreground",
  strong: "font-semibold text-foreground",
  code: "text-[13.5px] leading-[21px] text-foreground bg-foreground/7 px-[5px] py-[1px] rounded-[4.5px]",
  link: "text-primary underline",
  blockquote: "pl-[12px] py-[4px] border-l-2 border-border text-foreground",
  alert: "pl-[16px] rounded-[10px] text-foreground",
  codeBlock: "w-full min-w-0 my-[8px] rounded-[12px] overflow-hidden border border-border/60 bg-card",
  codeBlockScroll: "w-full min-w-0",
  codeBlockCode: "text-[13.5px] leading-[21px] text-foreground px-[12px] py-[8px]",
  table: "text-[16px] leading-[24px] w-full min-w-0 my-[8px]",
  tableScroll: "w-full min-w-0",
  tableGrid: "rounded-[8px] overflow-hidden border border-border",
  tableHead: "bg-foreground/6",
  tableCell: "border-b border-border px-[12px] py-[6px]",
  tableHeaderCell: "text-[16px] leading-[24px] font-semibold text-foreground",
  listMarker: "text-muted-foreground",
  rule: "border-border/60",
};

const COMPACT_READING_CLASSES: TextViewClasses = {
  root: "w-full min-w-0 gap-[4px] text-[12.5px] leading-[19px] text-foreground",
  paragraph: "mb-[4px]",
  heading: "font-semibold text-foreground",
  heading1: "text-[13px] leading-[19px] font-semibold m-0",
  heading2: "text-[13px] leading-[19px] font-semibold m-0",
  heading3: "text-[13px] leading-[19px] font-semibold m-0",
  heading4: "text-[13px] leading-[19px] font-semibold m-0",
  heading5: "text-[13px] leading-[19px] font-semibold m-0",
  heading6: "text-[13px] leading-[19px] font-semibold m-0 text-muted-foreground",
  strong: "font-semibold text-foreground",
  code: "text-[12.5px] leading-[19px] bg-transparent px-0 py-0",
  link: "text-primary underline",
  blockquote: "pl-[8px] text-muted-foreground",
  codeBlock: "w-full min-w-0 my-0 rounded-none border-0 bg-transparent",
  codeBlockScroll: "w-full min-w-0",
  codeBlockCode: "text-[12.5px] leading-[19px] text-foreground p-0",
  table: "text-[12.5px] leading-[19px] w-full min-w-0 my-[4px]",
  tableScroll: "w-full min-w-0",
  tableGrid: "rounded-[8px] overflow-hidden border border-border",
  tableHead: "bg-foreground/6",
  tableCell: "border-b border-border px-[12px] py-[6px]",
  tableHeaderCell: "text-[12.5px] leading-[19px] font-semibold text-foreground",
  listMarker: "text-muted-foreground",
  rule: "border-border/60",
};

const NORMAL_READING_STYLES: TextViewStyles = {
  heading1: { letterSpacing: MESSAGE_STYLE.h1Tracking },
  heading2: { letterSpacing: MESSAGE_STYLE.h2Tracking },
  tableCell: { borderRightWidth: 0 },
};

const COMPACT_READING_STYLES: TextViewStyles = {
  code: { backgroundColor: "transparent" },
  codeBlock: { backgroundColor: "transparent", borderWidth: 0, borderRadius: 0 },
  tableCell: { borderRightWidth: 0 },
};

/** Returns Tailwind part classes for `<TextView>` based on reading context. */
export function markdownClasses(compact: boolean, mobile: boolean): TextViewClasses {
  if (compact) return COMPACT_READING_CLASSES;
  return mobile ? MOBILE_READING_CLASSES : DESKTOP_READING_CLASSES;
}

/** Returns inline part overrides for `<TextView>` that Tailwind classes alone cannot express. */
export function markdownStyles(compact: boolean, _mobile: boolean): TextViewStyles {
  return compact ? COMPACT_READING_STYLES : NORMAL_READING_STYLES;
}
