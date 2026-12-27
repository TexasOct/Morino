/**
 * Semantic design constants exported directly from Rust `morino-ui-kit/native`.
 * Colors are always consumed via `theme.json` tokens (e.g. `bg-shell`, `text-foreground`).
 */

import {
  KitTokens,
  type AppearanceMode,
  type ThemePresetId,
  type ThemePresetMeta,
} from "morino-ui-kit/native";
import { platform, token, type BoxShadowLayer } from "nsh";

export type { AppearanceMode, ThemePresetId, ThemePresetMeta };

/** The 7 Dia theme presets exported from Rust `ui/kit/src/design.rs`. */
export const THEME_PRESETS: ThemePresetMeta[] = KitTokens.themePresets();

/** Layout geometry and breakpoint tokens exported from Rust `ui/kit/src/design.rs`. */
export const LAYOUT = KitTokens.layout();

/** Corner radius tokens exported from Rust `ui/kit/src/design.rs`. */
export const SHAPE = KitTokens.shape();

/** Typography size and line-height metrics exported from Rust `ui/kit/src/design.rs`. */
export const TYPO = KitTokens.typography();

/** Translucent semantic surface alpha percentages exported from Rust `ui/kit/src/design.rs`. */
export const SURFACE = KitTokens.surface();

/** Motion timings, spring curves, and distances exported from Rust `ui/kit/src/design.rs`. */
export const MOTION = KitTokens.motion();

/**
 * Static Tailwind typography class map for NSH's CSS extractor.
 * Kept in lockstep with Rust `TYPO` (verified by automated test in `gates.test.tsx`).
 */
const DESKTOP_TYPE = {
  ui: "text-[14px] leading-[20px]",
  body: "text-[14.5px] leading-[23.2px]",
  heading: "text-[15px] leading-[22px]",
  secondary: "text-[11px] leading-[16px]",
  tab: "text-[12.3px] leading-[18px]",
  workspace: "text-[13.05px] leading-[17.6175px]",
  projectTitle: "text-[13.5px] leading-[18px]",
  workspaceMetadata: "text-[11.5px] leading-[15px]",
  sidebarFooter: "text-[13.2px] leading-[18px]",
  settingsTitle: "text-[14px] leading-[21px]",
  settingsNav: "text-[13.5px] leading-[20px]",
  settingsRow: "text-[12px] leading-[18px]",
  settingsNote: "text-[11px] leading-[18.7px]",
  searchField: "text-[12.3px] leading-[18px]",
  swatchLabel: "text-[10px] leading-[16px]",
  pickerOption: "text-[12.9px] leading-[15px]",
  menu: "text-[12.9px] leading-[18px]",
  small: "text-[12px] leading-[18px]",
  bodySmall: "text-[13px] leading-[18px]",
  mobileMeta: "text-[12.5px] leading-[17px]",
  segmented: "text-[12.75px] leading-[18px]",
  caption: "text-[10px] leading-[14px]",
  micro: "text-[10.5px] leading-[14px]",
  display: "text-[16px] leading-[21px]",
  mobileUi: "text-[15px] leading-[21px]",
} as const;

const MOBILE_TYPE: Record<keyof typeof DESKTOP_TYPE, string> = {
  ui: "text-[16px] leading-[22px]",
  body: "text-[16px] leading-[24px]",
  heading: "text-[18px] leading-[24px]",
  secondary: "text-[13.5px] leading-[18px]",
  tab: "text-[14px] leading-[20px]",
  workspace: "text-[15px] leading-[20px]",
  projectTitle: "text-[15.5px] leading-[21px]",
  workspaceMetadata: "text-[13.5px] leading-[18px]",
  sidebarFooter: "text-[15px] leading-[20px]",
  settingsTitle: "text-[16px] leading-[22px]",
  settingsNav: "text-[15.5px] leading-[22px]",
  settingsRow: "text-[14.5px] leading-[20px]",
  settingsNote: "text-[13px] leading-[19px]",
  searchField: "text-[14.5px] leading-[20px]",
  swatchLabel: "text-[12px] leading-[16px]",
  pickerOption: "text-[15px] leading-[20px]",
  menu: "text-[15px] leading-[20px]",
  small: "text-[14px] leading-[19px]",
  bodySmall: "text-[15px] leading-[20px]",
  mobileMeta: "text-[13px] leading-[18px]",
  segmented: "text-[14.5px] leading-[20px]",
  caption: "text-[12.5px] leading-[17px]",
  micro: "text-[12px] leading-[16px]",
  display: "text-[18px] leading-[24px]",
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

/** Grounding drop shadow plus inner top-edge specular sheen for lifted active pills. */
export function glassLiftedShadow(): BoxShadowLayer[] {
  return [
    { x: 0, y: 1, blur: 3, spread: 0, color: token("glass-shadow") },
    { x: 0, y: 1, blur: 0, spread: 0, color: token("glass-specular"), inset: true },
  ];
}
