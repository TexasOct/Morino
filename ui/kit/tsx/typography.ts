import { platform, signal, type TextStyle } from "nsh";
import { FONTS, TYPO } from "./tokens";

export interface UnifiedTypographyState {
  uiFontStack: string;
  uiFontScale: number;
  monoFontStack: string;
  monoFontScale: number;
}

const DEFAULT_TYPOGRAPHY: UnifiedTypographyState = {
  uiFontStack: FONTS.uiStack,
  uiFontScale: 1,
  monoFontStack: FONTS.monoStack,
  monoFontScale: 1,
};

const typographyState = signal<UnifiedTypographyState>(DEFAULT_TYPOGRAPHY);

/** Updates the shared reactive typography state from host font preferences. */
export function setUnifiedTypography(next: Partial<UnifiedTypographyState>): void {
  const prev = typographyState();
  const uiFontStack =
    typeof next.uiFontStack === "string" && next.uiFontStack.trim()
      ? next.uiFontStack.trim()
      : prev.uiFontStack;
  const uiFontScale =
    typeof next.uiFontScale === "number" && Number.isFinite(next.uiFontScale) && next.uiFontScale > 0
      ? next.uiFontScale
      : prev.uiFontScale;
  const monoFontStack =
    typeof next.monoFontStack === "string" && next.monoFontStack.trim()
      ? next.monoFontStack.trim()
      : prev.monoFontStack;
  const monoFontScale =
    typeof next.monoFontScale === "number" && Number.isFinite(next.monoFontScale) && next.monoFontScale > 0
      ? next.monoFontScale
      : prev.monoFontScale;
  if (
    prev.uiFontStack === uiFontStack &&
    prev.uiFontScale === uiFontScale &&
    prev.monoFontStack === monoFontStack &&
    prev.monoFontScale === monoFontScale
  ) {
    return;
  }
  typographyState.set({ uiFontStack, uiFontScale, monoFontStack, monoFontScale });
}

export function unifiedUiFontStack(): string {
  return typographyState().uiFontStack;
}

export function unifiedUiFontScale(): number {
  return typographyState().uiFontScale;
}

export function unifiedMonoFontStack(): string {
  return typographyState().monoFontStack;
}

export function unifiedMonoFontScale(): number {
  return typographyState().monoFontScale;
}

/** Scales a UI/prose text role with the active unified UI font stack and scale. */
export function scaleUiFont(
  baseSize: number,
  baseLineHeight: number,
  extra?: TextStyle,
): TextStyle {
  const { uiFontStack, uiFontScale } = typographyState();
  return {
    fontSize: baseSize * uiFontScale,
    lineHeight: baseLineHeight * uiFontScale,
    fontFamily: uiFontStack,
    ...extra,
  };
}

const MOBILE_ONLY_ROLES: ReadonlySet<keyof typeof TYPO> = new Set([
  "mobileBody",
  "mobileBarTitle",
  "mobileUi",
  "mobileMeta",
]);

/** Scales a named `TYPO` role with the active unified UI font stack and scale. */
export function scaleUiRole(
  role: keyof typeof TYPO,
  extra?: TextStyle,
): TextStyle {
  const metric = TYPO[role];
  const platformFactor = !platform.desktop && !MOBILE_ONLY_ROLES.has(role) ? 1.15 : 1;
  return scaleUiFont(metric.size * platformFactor, metric.lineHeight * platformFactor, extra);
}

/** Scales an inline/block monospace role in conversation reading with the active mono font stack and UI font scale (matching Rust `ui::text::markdown::reading_styles`). */
export function scaleMonoFont(
  baseSize: number,
  baseLineHeight: number,
  extra?: TextStyle,
): TextStyle {
  const { monoFontStack, uiFontScale } = typographyState();
  return {
    fontSize: baseSize * uiFontScale,
    lineHeight: baseLineHeight * uiFontScale,
    fontFamily: monoFontStack,
    ...extra,
  };
}
