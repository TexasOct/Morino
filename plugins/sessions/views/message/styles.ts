/**
 * Message style tokens, row visual resolution, static Tailwind tone mappers,
 * and NSH `<TextView>` reading presets owned directly in TSX.
 *
 * Every Tailwind class string is static so NSH's compile-time CSS extractor
 * collects all rules.
 */
import {
  isTouchCompact,
  RESPONSIVE,
  unifiedMonoFontStack,
  unifiedUiFontScale,
  unifiedUiFontStack,
  type IconName,
} from "@morino/kit";
import { platform } from "nsh";
import type { TextViewClasses, TextViewStyles } from "nsh/base";
import type { RowVisualStyleDto, TranscriptRowDto } from "../state/types";

export interface MessageStyleTokens {
  userMaxWidthDesktop: number;
  userMaxWidthMobile: number;
  userMaxHeightDesktop: number;
  userMaxHeightMobile: number;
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
  compactCodePreviewLines: number;
}

/** Shared message layout metrics matching the Dia reading scale. */
export const MESSAGE_STYLE: MessageStyleTokens = {
  userMaxWidthDesktop: 70,
  userMaxWidthMobile: 84,
  userMaxHeightDesktop: 280,
  userMaxHeightMobile: 220,
  bubbleRadiusDesktop: 24,
  bubbleRadiusMobile: 18,
  bubbleTailRadius: 6,
  turnGapDesktop: 19,
  turnGapMobile: 14,
  replyGapDesktop: 11,
  replyGapMobile: 5,
  mediaTileSize: 64,
  inlineAttachmentLimit: 4,
  readingMaxWidth: 656,
  readingInsetDesktop: 12,
  readingInsetMobile: 14,
  h1Tracking: -0.495,
  h2Tracking: -0.159,
  toolGroupMaxHeight: 480,
  toolDurationMinWidth: 54,
  compactCodePreviewLines: 14,
};

/** Platform minimum touch target (`44pt` iOS / `48dp` Android). */
export function mobileMinTouchTarget(): number {
  return platform.os === "android" ? RESPONSIVE.androidTouchTarget : RESPONSIVE.touchTarget;
}

/** Symmetric `hitSlop` expanding a square visual icon button to the platform touch target. */
export function mobileIconHitSlop(visualSize: number): number | undefined {
  if (!isTouchCompact()) return undefined;
  const pad = Math.max(0, Math.ceil((mobileMinTouchTarget() - visualSize) / 2));
  return pad > 0 ? pad : undefined;
}

/** `hitSlop` expanding a compact horizontal pill button to the platform touch target height. */
export function mobilePillHitSlop(
  visualHeight: number,
): { top: number; bottom: number; left: number; right: number } | undefined {
  if (!isTouchCompact()) return undefined;
  const vertical = Math.max(0, Math.ceil((mobileMinTouchTarget() - visualHeight) / 2));
  return { top: vertical, bottom: vertical, left: 4, right: 4 };
}

/** Minimum interactive row height on touch devices (`44pt` iOS / `48dp` Android). */
export function mobileTouchRowMinHeight(): number {
  return mobileMinTouchTarget();
}

/**
 * Independent mobile stream message typography metrics for denser reading
 * without affecting desktop sizes or mobile chrome/composer controls.
 * Kept 1:1 with `MOBILE_READING_CLASSES` and `MOBILE_COMPACT_READING_CLASSES`.
 */
export const MOBILE_STREAM_TYPO = {
  body: { size: 14, lineHeight: 21 },
  h1: { size: 19, lineHeight: 25 },
  h2: { size: 16.5, lineHeight: 22 },
  h3: { size: 14.5, lineHeight: 20 },
  inlineCode: { size: 12, lineHeight: 19 },
  codeBlock: { size: 12, lineHeight: 18 },
  codeLabel: { size: 12, lineHeight: 16 },
  compact: { size: 11.5, lineHeight: 17 },
  compactHeading: { size: 12, lineHeight: 17 },
  plainCompact: { size: 12.5, lineHeight: 18 },
  userBubble: { size: 14, lineHeight: 20 },
  disclosureTitle: { size: 12, lineHeight: 17 },
  disclosureSummaryMono: { size: 11.5, lineHeight: 16.5 },
  workFooterTitle: { size: 12.5, lineHeight: 18 },
  workFooterMuted: { size: 11.5, lineHeight: 16 },
  meta: { size: 11.5, lineHeight: 15 },
} as const;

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
  code: "text-[11.8px] leading-[23.2px] text-foreground bg-secondary/55 px-[5px] py-[1px] rounded-[4.5px]",
  link: "text-primary underline decoration-solid decoration-primary/40 hover:decoration-primary/85",
  underline: "underline decoration-solid decoration-foreground/35",
  blockquote: "pl-[12px] py-[4px] border-l-2 border-border text-foreground",
  alert: "pl-[16px] rounded-[10px] text-foreground",
  codeBlock: "w-full min-w-0 my-[8px] rounded-[12px] overflow-hidden border border-border/60 bg-inset",
  codeBlockScroll: "w-full min-w-0",
  codeBlockCode: "text-[13px] leading-[20px] text-foreground px-[12px] py-[8px]",
  table: "text-[14.5px] leading-[23.2px] w-full min-w-0 overflow-hidden my-[8px]",
  tableScroll: "w-full min-w-0",
  tableGrid: "rounded-[8px] overflow-hidden border border-border",
  tableHead: "bg-secondary/45",
  tableCell: "border-b border-border px-[12px] py-[6px]",
  tableHeaderCell: "text-[14.5px] leading-[23.2px] font-semibold text-foreground",
  listMarker: "text-muted-foreground",
  rule: "border-border/60",
};

const MOBILE_READING_CLASSES: TextViewClasses = {
  root: "w-full min-w-0 gap-0 text-[14px] leading-[21px] text-foreground",
  paragraph: "mb-[5px]",
  heading: "font-semibold text-foreground",
  heading1: "text-[19px] leading-[25px] mb-[2px]",
  heading2: "text-[16.5px] leading-[22px] mt-[13px] mb-[2px]",
  heading3: "text-[14.5px] leading-[20px] mt-[14px] mb-[5px]",
  heading4: "text-[14.5px] leading-[20px] mt-[14px] mb-[5px]",
  heading5: "text-[14px] leading-[21px] mt-[4px]",
  heading6: "text-[14px] leading-[21px] mt-[4px] text-muted-foreground",
  strong: "font-semibold text-foreground",
  code: "text-[12px] leading-[19px] text-foreground bg-secondary/55 px-[4.5px] py-[1px] rounded-[4px]",
  link: "text-primary underline decoration-solid decoration-primary/40 hover:decoration-primary/85",
  underline: "underline decoration-solid decoration-foreground/35",
  blockquote: "pl-[12px] py-[4px] border-l-2 border-border text-foreground",
  alert: "pl-[16px] rounded-[10px] text-foreground",
  codeBlock: "w-full min-w-0 my-[6px] rounded-[10px] overflow-hidden border border-border/60 bg-inset",
  codeBlockScroll: "w-full min-w-0",
  codeBlockCode: "text-[12px] leading-[18px] text-foreground px-[10px] py-[7px]",
  table: "text-[14px] leading-[21px] w-full min-w-0 overflow-hidden my-[6px]",
  tableScroll: "w-full min-w-0",
  tableGrid: "rounded-[8px] overflow-hidden border border-border",
  tableHead: "bg-secondary/45",
  tableCell: "border-b border-border px-[10px] py-[5px]",
  tableHeaderCell: "text-[14px] leading-[21px] font-semibold text-foreground",
  listMarker: "text-muted-foreground",
  rule: "border-border/60",
};

const COMPACT_READING_CLASSES: TextViewClasses = {
  root: "w-full min-w-0 overflow-hidden gap-[4px] text-[12.5px] leading-[19px] text-foreground",
  paragraph: "w-full min-w-0 mb-[4px]",
  heading: "font-semibold text-foreground",
  heading1: "text-[13px] leading-[19px] font-semibold m-0",
  heading2: "text-[13px] leading-[19px] font-semibold m-0",
  heading3: "text-[13px] leading-[19px] font-semibold m-0",
  heading4: "text-[13px] leading-[19px] font-semibold m-0",
  heading5: "text-[13px] leading-[19px] font-semibold m-0",
  heading6: "text-[13px] leading-[19px] font-semibold m-0 text-muted-foreground",
  strong: "font-semibold text-foreground",
  code: "text-[12.5px] leading-[19px] bg-transparent px-0 py-0",
  link: "text-primary underline decoration-solid decoration-primary/40 hover:decoration-primary/85",
  underline: "underline decoration-solid decoration-foreground/35",
  blockquote: "w-full min-w-0 pl-[8px] text-muted-foreground",
  listItem: "w-full min-w-0",
  listItemContent: "flex-1 min-w-0",
  codeBlock: "w-full min-w-0 overflow-hidden my-0 rounded-none border-0 bg-transparent",
  codeBlockScroll: "w-full min-w-0",
  codeBlockCode: "text-[12.5px] leading-[19px] text-foreground p-0",
  table: "text-[12.5px] leading-[19px] w-full min-w-0 overflow-hidden my-[4px]",
  tableScroll: "w-full min-w-0",
  tableGrid: "rounded-[8px] overflow-hidden border border-border",
  tableHead: "bg-secondary/45",
  tableCell: "border-b border-border px-[12px] py-[6px]",
  tableHeaderCell: "text-[12.5px] leading-[19px] font-semibold text-foreground",
  listMarker: "text-muted-foreground",
  rule: "border-border/60",
};

const MOBILE_COMPACT_READING_CLASSES: TextViewClasses = {
  root: "w-full min-w-0 overflow-hidden gap-[3px] text-[11.5px] leading-[17px] text-foreground",
  paragraph: "w-full min-w-0 mb-[3px]",
  heading: "font-semibold text-foreground",
  heading1: "text-[12px] leading-[17px] font-semibold m-0",
  heading2: "text-[12px] leading-[17px] font-semibold m-0",
  heading3: "text-[12px] leading-[17px] font-semibold m-0",
  heading4: "text-[12px] leading-[17px] font-semibold m-0",
  heading5: "text-[12px] leading-[17px] font-semibold m-0",
  heading6: "text-[12px] leading-[17px] font-semibold m-0 text-muted-foreground",
  strong: "font-semibold text-foreground",
  code: "text-[11.5px] leading-[17px] bg-transparent px-0 py-0",
  link: "text-primary underline decoration-solid decoration-primary/40 hover:decoration-primary/85",
  underline: "underline decoration-solid decoration-foreground/35",
  blockquote: "w-full min-w-0 pl-[8px] text-muted-foreground",
  listItem: "w-full min-w-0",
  listItemContent: "flex-1 min-w-0",
  codeBlock: "w-full min-w-0 overflow-hidden my-0 rounded-none border-0 bg-transparent",
  codeBlockScroll: "w-full min-w-0",
  codeBlockCode: "text-[11.5px] leading-[17px] text-foreground p-0",
  table: "text-[11.5px] leading-[17px] w-full min-w-0 overflow-hidden my-[4px]",
  tableScroll: "w-full min-w-0",
  tableGrid: "rounded-[8px] overflow-hidden border border-border",
  tableHead: "bg-secondary/45",
  tableCell: "border-b border-border px-[10px] py-[5px]",
  tableHeaderCell: "text-[11.5px] leading-[17px] font-semibold text-foreground",
  listMarker: "text-muted-foreground",
  rule: "border-border/60",
};

/** Returns Tailwind part classes for `<TextView>` based on reading context. */
export function markdownClasses(compact: boolean, mobile: boolean): TextViewClasses {
  if (compact) return mobile ? MOBILE_COMPACT_READING_CLASSES : COMPACT_READING_CLASSES;
  return mobile ? MOBILE_READING_CLASSES : DESKTOP_READING_CLASSES;
}

/** Computes font-proportioned thickness and breathing offset for prose underlines, snapped to 0.5pt. */
export function proseUnderlineStyle(fontSize: number, scale: number) {
  return {
    textDecorationThickness: Math.max(1, Math.round(fontSize * 0.075 * scale * 2) / 2),
    textUnderlineOffset: Math.max(1.5, Math.round(fontSize * 0.11 * scale * 2) / 2),
  };
}

/** Returns inline part overrides for `<TextView>` that Tailwind classes alone cannot express, including live unified font family and scale. */
export function markdownStyles(compact: boolean, mobile: boolean): TextViewStyles {
  const s = unifiedUiFontScale();
  const uiFont = unifiedUiFontStack();
  const monoFont = unifiedMonoFontStack();
  if (compact) {
    const body = mobile ? MOBILE_STREAM_TYPO.compact : { size: 12.5, lineHeight: 19 };
    const heading = mobile ? MOBILE_STREAM_TYPO.compactHeading : { size: 13, lineHeight: 19 };
    const underline = proseUnderlineStyle(body.size, s);
    return {
      root: { fontSize: body.size * s, lineHeight: body.lineHeight * s, fontFamily: uiFont },
      heading: { fontFamily: uiFont },
      heading1: { fontSize: heading.size * s, lineHeight: heading.lineHeight * s, fontFamily: uiFont },
      heading2: { fontSize: heading.size * s, lineHeight: heading.lineHeight * s, fontFamily: uiFont },
      heading3: { fontSize: heading.size * s, lineHeight: heading.lineHeight * s, fontFamily: uiFont },
      heading4: { fontSize: heading.size * s, lineHeight: heading.lineHeight * s, fontFamily: uiFont },
      heading5: { fontSize: heading.size * s, lineHeight: heading.lineHeight * s, fontFamily: uiFont },
      heading6: { fontSize: heading.size * s, lineHeight: heading.lineHeight * s, fontFamily: uiFont },
      link: underline,
      underline,
      code: {
        fontSize: body.size * s,
        lineHeight: body.lineHeight * s,
        fontFamily: monoFont,
        backgroundColor: "transparent",
      },
      codeBlock: { backgroundColor: "transparent", borderWidth: 0, borderRadius: 0 },
      codeBlockCode: { fontSize: body.size * s, lineHeight: body.lineHeight * s, fontFamily: monoFont },
      table: { fontSize: body.size * s, lineHeight: body.lineHeight * s, fontFamily: uiFont },
      tableHeaderCell: { fontSize: body.size * s, lineHeight: body.lineHeight * s, fontFamily: uiFont },
      tableCell: { borderRightWidth: 0 },
    };
  }
  const bodySize = mobile ? MOBILE_STREAM_TYPO.body.size : 14.5;
  const bodyLH = mobile ? MOBILE_STREAM_TYPO.body.lineHeight : 23.2;
  const h1Size = mobile ? MOBILE_STREAM_TYPO.h1.size : 22;
  const h1LH = mobile ? MOBILE_STREAM_TYPO.h1.lineHeight : 28;
  const h2Size = mobile ? MOBILE_STREAM_TYPO.h2.size : 18;
  const h2LH = mobile ? MOBILE_STREAM_TYPO.h2.lineHeight : 24;
  const h3Size = mobile ? MOBILE_STREAM_TYPO.h3.size : 15.5;
  const h3LH = mobile ? MOBILE_STREAM_TYPO.h3.lineHeight : 21;
  const inlineCodeSize = mobile ? MOBILE_STREAM_TYPO.inlineCode.size : 11.8;
  const inlineCodeLH = mobile ? MOBILE_STREAM_TYPO.inlineCode.lineHeight : 23.2;
  const codeBlockSize = mobile ? MOBILE_STREAM_TYPO.codeBlock.size : 13;
  const codeBlockLH = mobile ? MOBILE_STREAM_TYPO.codeBlock.lineHeight : 20;
  const underline = proseUnderlineStyle(bodySize, s);
  return {
    root: { fontSize: bodySize * s, lineHeight: bodyLH * s, fontFamily: uiFont },
    heading: { fontFamily: uiFont },
    heading1: {
      fontSize: h1Size * s,
      lineHeight: h1LH * s,
      letterSpacing: MESSAGE_STYLE.h1Tracking * s,
      fontFamily: uiFont,
    },
    heading2: {
      fontSize: h2Size * s,
      lineHeight: h2LH * s,
      letterSpacing: MESSAGE_STYLE.h2Tracking * s,
      fontFamily: uiFont,
    },
    heading3: { fontSize: h3Size * s, lineHeight: h3LH * s, fontFamily: uiFont },
    heading4: { fontSize: h3Size * s, lineHeight: h3LH * s, fontFamily: uiFont },
    heading5: { fontSize: bodySize * s, lineHeight: bodyLH * s, fontFamily: uiFont },
    heading6: { fontSize: bodySize * s, lineHeight: bodyLH * s, fontFamily: uiFont },
    link: underline,
    underline,
    code: { fontSize: inlineCodeSize * s, lineHeight: inlineCodeLH * s, fontFamily: monoFont },
    codeBlockCode: { fontSize: codeBlockSize * s, lineHeight: codeBlockLH * s, fontFamily: monoFont },
    table: { fontSize: bodySize * s, lineHeight: bodyLH * s, fontFamily: uiFont },
    tableHeaderCell: { fontSize: bodySize * s, lineHeight: bodyLH * s, fontFamily: uiFont },
    tableCell: { borderRightWidth: 0 },
  };
}
