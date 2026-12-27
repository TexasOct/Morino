import { KitTokens, type ResponsiveTokens } from "morino-ui-kit/native";
import { platform, windowSize } from "nsh";
import { LAYOUT } from "./tokens";

export type { ResponsiveTokens };
export type DeviceSize = "phone" | "tablet" | "desktop";

/**
 * Paired desktop/mobile responsive metrics exported directly from Rust
 * `ui/kit/src/design.rs` via `KitTokens.responsive()` (single source of truth).
 */
export const RESPONSIVE: ResponsiveTokens = KitTokens.responsive();

/**
 * Classifies the current viewport & host into phone, tablet, or desktop using
 * the shared Rust layout breakpoints from `ui/kit/src/design.rs`.
 */
export function deviceSize(): DeviceSize {
  const width = windowSize().width;
  if (width <= LAYOUT.phoneBreakpoint) return "phone";
  if (!platform.desktop || width <= LAYOUT.sidebarOverlayBreakpoint) return "tablet";
  return "desktop";
}

/** True on mobile OSes or phone-width viewports where touch sizing applies. */
export function isTouchCompact(): boolean {
  return !platform.desktop || windowSize().width <= LAYOUT.phoneBreakpoint;
}

/** Selects a value according to the current device size class. */
export function responsive<T>(values: { desktop: T; tablet?: T; phone: T }): T {
  const size = deviceSize();
  if (size === "phone") return values.phone;
  if (size === "tablet") return values.tablet ?? values.phone;
  return values.desktop;
}

/** Responsive icon pixel ladder backed directly by Rust `RESPONSIVE`. */
export const ICON_SIZE = {
  xs: () => (isTouchCompact() ? RESPONSIVE.mobileIconXs : RESPONSIVE.iconXs),
  sm: () => (isTouchCompact() ? RESPONSIVE.mobileIconSm : RESPONSIVE.iconSm),
  md: () => (isTouchCompact() ? RESPONSIVE.mobileIconMd : RESPONSIVE.iconMd),
  lg: () => (isTouchCompact() ? RESPONSIVE.mobileIconLg : RESPONSIVE.iconLg),
} as const;

/** Responsive control geometry ladder backed directly by Rust `RESPONSIVE`. */
export const CONTROL_SIZE = {
  iconButton: () => (isTouchCompact() ? RESPONSIVE.mobileIconButtonMd : RESPONSIVE.iconButtonSm),
  headerIconButton: () => (isTouchCompact() ? RESPONSIVE.mobileIconButtonLg : RESPONSIVE.iconButtonMd),
  segmentedHeight: () => (isTouchCompact() ? RESPONSIVE.mobileSegmentHeight : RESPONSIVE.segmentHeight),
  inputHeight: () => (isTouchCompact() ? RESPONSIVE.mobileInputHeight : RESPONSIVE.inputHeight),
  rowHeight: () => (isTouchCompact() ? RESPONSIVE.mobileRowHeight : RESPONSIVE.rowHeight),
  rowTallHeight: () => (isTouchCompact() ? RESPONSIVE.mobileRowTallHeight : RESPONSIVE.rowTallHeight),
  chipHeight: () => (isTouchCompact() ? RESPONSIVE.mobileChipHeight : RESPONSIVE.chipHeight),
  pillHeight: () => (isTouchCompact() ? RESPONSIVE.mobilePillHeight : RESPONSIVE.pillHeight),
} as const;
