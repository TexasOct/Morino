/** Shared shell material policy exported directly from Rust `morino-ui-kit/native`. */

import {
  KitMaterial,
  type MaterialHost,
  type MaterialWindowMode,
} from "morino-ui-kit/native";

export type { MaterialHost, MaterialWindowMode };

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
