/**
 * Thin re-export of Rust `morino-ui-kit/native` design tokens, material
 * policy, responsive metrics, and icon lookup helpers, plus static Tailwind
 * string maps required by NSH's compile-time CSS extractor.
 */

import {
  KitIcons,
  KitMaterial,
  KitTokens,
  type AppearanceMode,
  type FontTokens,
  type IconName,
  type MaterialHost,
  type MaterialWindowMode,
  type ResponsiveTokens,
  type ThemePresetId,
  type ThemePresetMeta,
} from "morino-ui-kit/native";
import { colorScheme, platform, signal, token, windowSize, type BoxShadowLayer, type MacOSProps, type ViewStyle } from "nsh";

export type {
  AppearanceMode,
  FontTokens,
  IconName,
  MaterialHost,
  MaterialWindowMode,
  ResponsiveTokens,
  ThemePresetId,
  ThemePresetMeta,
};

export type DeviceSize = "phone" | "tablet" | "desktop";

/** The 7 Dia theme presets exported from Rust `ui/kit/src/design.rs`. */
export const THEME_PRESETS: ThemePresetMeta[] = KitTokens.themePresets();

/** Layout geometry and breakpoint tokens exported from Rust `ui/kit/src/design.rs`. */
export const LAYOUT = KitTokens.layout();

/** Corner radius tokens exported from Rust `ui/kit/src/design.rs`. */
export const SHAPE = KitTokens.shape();

/** Bundled font families, default CSS stacks, and base sizes exported from Rust `ui/kit`. */
export const FONTS: FontTokens = KitTokens.fonts();

/** Typography size and line-height metrics exported from Rust `ui/kit/src/design.rs`. */
export const TYPO = KitTokens.typography();

/** Translucent semantic surface alpha percentages exported from Rust `ui/kit/src/design.rs`. */
export const SURFACE = KitTokens.surface();

/** Motion timings, spring curves, and distances exported from Rust `ui/kit/src/design.rs`. */
export const MOTION = KitTokens.motion();

/** Paired desktop/mobile responsive metrics exported directly from Rust `ui/kit/src/design.rs`. */
export const RESPONSIVE: ResponsiveTokens = KitTokens.responsive();

/** Shell material constants exported directly from Rust `ui/kit/src/design.rs`. */
export const MATERIAL = KitMaterial.constants();

/** Rust `material_enabled`: requested, not reduce-transparency, known windowed mode. */
export function materialEnabled(
  requested: boolean,
  reduceTransparency: boolean,
  mode: MaterialWindowMode,
  host: MaterialHost,
): boolean {
  return KitMaterial.enabled(requested, reduceTransparency, mode, host);
}

/** Effective shell tint opacity over the native backdrop. */
export function shellOpacity(intensityPercent: number, host: MaterialHost, dark: boolean): number {
  return KitMaterial.shellOpacity(intensityPercent, host, dark);
}

/** Rust `material::shell_opacity(tint)` used to scale sky gradient stops. */
export function skyOpacity(intensityPercent: number): number {
  return KitMaterial.skyOpacity(intensityPercent);
}

/** Rust `material::canvas_opacity(enabled, dark)` for unified content canvas translucency. */
export function canvasOpacity(enabled: boolean, dark: boolean): number {
  return KitMaterial.canvasOpacity(enabled, dark);
}

/** Normalizes an arbitrary string key to a valid Rust-registered `IconName`. */
export function asIconName(name: string | undefined): IconName {
  if (!name) return "stack";
  if (KitIcons.has(name)) {
    return name as IconName;
  }
  return "stack";
}

/** Classifies the current viewport & host into phone, tablet, or desktop. */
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

/**
 * Static Tailwind typography class map for NSH's CSS extractor.
 * Kept in lockstep with Rust `TYPO` (verified by automated test in `gates.test.tsx`).
 */
export const DESKTOP_TYPE = {
  ui: "text-[14px] leading-[20px]",
  body: "text-[14.5px] leading-[23.2px]",
  heading: "text-[15px] leading-[22px]",
  secondary: "text-[11px] leading-[16px]",
  breadcrumb: "text-[13.5px] leading-[20px]",
  tab: "text-[12.3px] leading-[18px]",
  workspace: "text-[13.05px] leading-[17.6175px]",
  projectTitle: "text-[13.5px] leading-[18px]",
  workspaceMetadata: "text-[11.5px] leading-[15px]",
  sidebarFooter: "text-[13.2px] leading-[18px]",
  searchField: "text-[12.3px] leading-[18px]",
  pickerOption: "text-[12.9px] leading-[15px]",
  menu: "text-[12.9px] leading-[18px]",
  small: "text-[12px] leading-[18px]",
  bodySmall: "text-[13px] leading-[18px]",
  mobileMeta: "text-[13px] leading-[18px]",
  segmented: "text-[12.75px] leading-[18px]",
  caption: "text-[10px] leading-[14px]",
  micro: "text-[10.5px] leading-[14px]",
  display: "text-[16px] leading-[21px]",
  mobileBody: "text-[16px] leading-[24px]",
  mobileBarTitle: "text-[17px] leading-[22px]",
  mobileUi: "text-[16px] leading-[22px]",
} as const;

export const MOBILE_TYPE: Record<keyof typeof DESKTOP_TYPE, string> = {
  ui: "text-[16px] leading-[22px]",
  body: "text-[16px] leading-[24px]",
  heading: "text-[18px] leading-[24px]",
  secondary: "text-[13.5px] leading-[18px]",
  breadcrumb: "text-[15px] leading-[21px]",
  tab: "text-[14px] leading-[20px]",
  workspace: "text-[15px] leading-[20px]",
  projectTitle: "text-[15.5px] leading-[21px]",
  workspaceMetadata: "text-[13.5px] leading-[18px]",
  sidebarFooter: "text-[15px] leading-[20px]",
  searchField: "text-[14.5px] leading-[20px]",
  pickerOption: "text-[15px] leading-[20px]",
  menu: "text-[15px] leading-[20px]",
  small: "text-[14px] leading-[19px]",
  bodySmall: "text-[15px] leading-[20px]",
  mobileMeta: "text-[13px] leading-[18px]",
  segmented: "text-[14.5px] leading-[20px]",
  caption: "text-[12.5px] leading-[17px]",
  micro: "text-[12px] leading-[16px]",
  display: "text-[18px] leading-[24px]",
  mobileBody: "text-[16px] leading-[24px]",
  mobileBarTitle: "text-[17px] leading-[22px]",
  mobileUi: "text-[16px] leading-[22px]",
};

export const TYPE = platform.desktop ? DESKTOP_TYPE : MOBILE_TYPE;

/** Shared Tailwind transition and press-feedback class presets. */
export const MOTION_CLASS = {
  button: "transition duration-150 ease-out active:scale-[0.97] motion-reduce:transition-none motion-reduce:active:scale-100",
  iconButton: "transition duration-150 ease-out active:scale-[0.95] motion-reduce:transition-none motion-reduce:active:scale-100",
  row: "transition duration-150 ease-out active:scale-[0.985] motion-reduce:transition-none motion-reduce:active:scale-100",
  hoverActions: "transition-opacity duration-[130ms] ease-out motion-reduce:transition-none",
  menuPopup: "transition duration-150 ease-out",
  menuStartingDown: "opacity-0 -translate-y-1 transition-none",
  menuEndingDown: "opacity-0 -translate-y-1 duration-100 ease-in",
  menuStartingUp: "opacity-0 translate-y-1 transition-none",
  menuEndingUp: "opacity-0 translate-y-1 duration-100 ease-in",
  selectPopup: "transition-opacity duration-150 ease-out",
  selectStarting: "opacity-0 transition-none",
  selectEnding: "opacity-0 duration-100 ease-in",
  chevron: "transition-transform duration-[130ms] ease-out motion-reduce:transition-none",
} as const;

/** Shared Dia/Apple translucent glass pill and track class presets. */
export const GLASS_CLASS = {
  pill: "rounded-full border-[0.5px] border-glass-edge bg-glass-fill hover:bg-glass-fill-hover",
  track: "rounded-full border-[0.5px] border-border/65 bg-glass-fill",
  liftedPill: "rounded-full border-[0.5px] border-glass-edge bg-selected-row",
  iconQuiet: "rounded-full bg-transparent hover:bg-glass-fill-hover",
  iconActive: "rounded-full border-[0.5px] border-glass-edge bg-glass-fill hover:bg-glass-fill-hover",
} as const;

/** Inner top-edge specular sheen for Dia/Apple glass pills. */
export function glassShadow(): BoxShadowLayer[] {
  return [{ x: 0, y: 1, blur: 0, spread: 0, color: token("glass-specular"), inset: true }];
}

/** Unified floating menu / select popup and item Tailwind classes (concentric 14 - 6 = 8px). */
export const MENU_CLASS = {
  popup: "rounded-[14px] p-[6px] gap-[2px]",
  list: "gap-[2px]",
  search:
    "h-[30px] w-full rounded-[8px] border-[0.5px] border-glass-edge bg-glass-fill px-2.5 mb-[4px] text-[12.5px] leading-[18px] text-foreground placeholder:text-muted-foreground outline-none transition-colors duration-[110ms] ease-out motion-reduce:transition-none focus:border-border/80 focus:bg-glass-fill-hover",
  item: "group flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] text-[12.9px] leading-[18px] text-popover-foreground transition-colors duration-[110ms] ease-out motion-reduce:transition-none hover:bg-glass-fill-hover focus:bg-glass-fill-hover",
  itemSelected: "bg-selected-row text-foreground font-medium",
  separator: "my-[4px] mx-[6px] h-px bg-border/65",
} as const;

export type GlassOverlayKind = "menu" | "popover" | "dialog" | "sheet";

const overlayGlassState = signal(true);

/** Updates the reactive overlay Liquid Glass flag from shell material preferences. */
export function setUnifiedOverlayGlass(active: boolean): void {
  if (overlayGlassState() !== active) {
    overlayGlassState.set(active);
  }
}

/** Whether floating overlays (menus, popovers, selects, dialogs, sheets) should use Liquid Glass. */
export function isOverlayGlassActive(): boolean {
  return overlayGlassState();
}

const IS_MAC = platform.os === "macos";
const MAC_MAJOR = IS_MAC ? parseInt(platform.version, 10) : 0;
const IS_MAC_LIQUID_GLASS = IS_MAC && MAC_MAJOR >= 26;
const IS_PRE_LIQUID_MAC = IS_MAC && MAC_MAJOR > 0 && MAC_MAJOR < 26;
const IS_IOS_LIQUID_GLASS = platform.os === "ios" && parseFloat(platform.version) >= 26;
const IS_IOS_LEGACY = platform.os === "ios" && !IS_IOS_LIQUID_GLASS;
const IS_ANDROID_GLASS = platform.os === "android" && Number(platform.version) >= 33;
const IS_OPAQUE_OVERLAY_OS =
  platform.os === "linux" ||
  platform.os === "windows" ||
  (platform.os === "android" && !IS_ANDROID_GLASS);

/** Soft single-layer lift plus top specular sheen tuned for floating glass surfaces. */
export function glassOverlayShadow(kind: GlassOverlayKind = "menu"): BoxShadowLayer[] {
  const dark = colorScheme() === "dark";
  const isLarge = kind === "dialog" || kind === "sheet";
  const dropColor = dark
    ? isLarge
      ? "rgba(0, 0, 0, 0.44)"
      : "rgba(0, 0, 0, 0.34)"
    : isLarge
      ? "rgba(24, 30, 44, 0.18)"
      : "rgba(24, 30, 44, 0.14)";
  return [
    {
      x: 0,
      y: isLarge ? 14 : 8,
      blur: isLarge ? 36 : 22,
      spread: 0,
      color: dropColor,
    },
    { x: 0, y: 1, blur: 0, spread: 0, color: token("glass-specular"), inset: true },
  ];
}

/** Cross-platform Liquid Glass surface style for menus, popovers, selects, dialogs, and sheets. */
export function glassOverlayStyle(kind: GlassOverlayKind = "menu", extra?: ViewStyle): ViewStyle {
  const isLarge = kind === "dialog" || kind === "sheet";
  if (!isOverlayGlassActive() || IS_OPAQUE_OVERLAY_OS) {
    return {
      borderCurve: "continuous",
      backgroundColor: token("popover"),
      borderWidth: 0.5,
      borderColor: token("border"),
      boxShadow: glassOverlayShadow(kind),
      ...extra,
    };
  }
  if (IS_IOS_LIQUID_GLASS) {
    return {
      borderCurve: "continuous",
      backgroundColor: "transparent",
      borderWidth: 0,
      boxShadow: "none",
      glassEffect: "regular",
      backdropFilter: "blur(20px)",
      ...extra,
    };
  }
  if (IS_MAC_LIQUID_GLASS) {
    if (isLarge) {
      return {
        borderCurve: "continuous",
        glassEffect: "regular",
        glassTintColor: token("glass-dialog-tint"),
        backgroundColor: token("glass-dialog-fill"),
        borderWidth: 0,
        boxShadow: glassOverlayShadow(kind),
        ...extra,
      };
    }
    return {
      borderCurve: "continuous",
      backgroundColor: token("glass-overlay-fallback"),
      borderWidth: 0.5,
      borderColor: token("glass-edge"),
      boxShadow: glassOverlayShadow(kind),
      ...extra,
    };
  }
  if (IS_PRE_LIQUID_MAC) {
    if (isLarge) {
      return {
        borderCurve: "continuous",
        backdropFilter: "blur(24px) saturate(1.6)",
        backgroundColor: token("glass-overlay-fallback"),
        borderWidth: 0.5,
        borderColor: token("glass-edge"),
        boxShadow: glassOverlayShadow(kind),
        ...extra,
      };
    }
    return {
      borderCurve: "continuous",
      backgroundColor: token("glass-overlay-fallback"),
      borderWidth: 0.5,
      borderColor: token("glass-edge"),
      boxShadow: glassOverlayShadow(kind),
      ...extra,
    };
  }
  if (IS_IOS_LEGACY) {
    return {
      borderCurve: "continuous",
      backdropFilter: "blur(20px)",
      backgroundColor: token("glass-overlay-fallback"),
      borderWidth: 0.5,
      borderColor: token("glass-edge"),
      boxShadow: glassOverlayShadow(kind),
      ...extra,
    };
  }
  if (IS_ANDROID_GLASS) {
    return {
      borderCurve: "continuous",
      glassEffect: "regular",
      glassTintColor: token(isLarge ? "glass-dialog-tint" : "glass-menu-tint"),
      backdropFilter: "blur(24px)",
      backgroundColor: token(isLarge ? "glass-dialog-fill" : "glass-menu-fill"),
      borderWidth: 0.5,
      borderColor: token("glass-edge"),
      boxShadow: glassOverlayShadow(kind),
      ...extra,
    };
  }
  return {
    borderCurve: "continuous",
    backgroundColor: token("popover"),
    borderWidth: 0.5,
    borderColor: token("border"),
    boxShadow: glassOverlayShadow(kind),
    ...extra,
  };
}

/**
 * Behind-window menu material for all macOS versions (including macOS 26+).
 * Floating `NshPopupPanel` overlays use active-locked `NSVisualEffectView` so
 * child-window key transitions never flash inactive grey.
 */
export function glassPopupMacos(): MacOSProps | undefined {
  if (!isOverlayGlassActive() || !IS_MAC) {
    return undefined;
  }
  return {
    backdrop: {
      material: "hudWindow",
      blending: "behindWindow",
      state: "active",
    },
  };
}

/** Composes width/extra classes with the unified Liquid Glass menu geometry and transition. */
export function menuPopupClass(extra?: string): string {
  return `${extra ? `${extra} ` : ""}${MENU_CLASS.popup} ${MOTION_CLASS.menuPopup}`;
}

/** Grounding drop shadow plus inner top-edge specular sheen for lifted active pills. */
export function glassLiftedShadow(): BoxShadowLayer[] {
  return [
    { x: 0, y: 1, blur: 3, spread: 0, color: token("glass-shadow") },
    { x: 0, y: 1, blur: 0, spread: 0, color: token("glass-specular"), inset: true },
  ];
}
