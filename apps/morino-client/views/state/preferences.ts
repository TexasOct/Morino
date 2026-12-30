import { setUnifiedTypography, TYPO, type AppearanceMode, type ThemePresetId } from "@morino/kit";
import { effect, platform, setTheme, signal, token, type InputStyle, type TextStyle } from "nsh";
import {
  type Accessor,
  type LocaleEntry,
  MorinoI18n,
  MorinoPreferences,
  type PreferencesSnapshot,
  type SettingsNavSnapshot,
} from "morino-client/native";
import { dispatch } from "@/host/actions";
import { emitHostEvent } from "@/host/events";

function syncUnifiedTypography(next: PreferencesSnapshot) {
  const uiFontStack = (next.uiFontStack || next.uiFontFamily || "system-ui").trim() || "system-ui";
  const uiFontScale =
    typeof next.uiFontScale === "number" && Number.isFinite(next.uiFontScale) && next.uiFontScale > 0
      ? next.uiFontScale
      : 1;
  const rawMono = (next.fileFontFamily || next.terminalFontFamily || "monospace").trim() || "monospace";
  const monoFontStack = rawMono.toLowerCase().includes("monospace") ? rawMono : `${rawMono}, monospace`;
  const monoFontScale = (next.fileFontSize > 0 ? next.fileFontSize : 12) / 12;
  setUnifiedTypography({ uiFontStack, uiFontScale, monoFontStack, monoFontScale });
}

export const preferences = signal<PreferencesSnapshot>(MorinoPreferences.snapshot());
syncUnifiedTypography(preferences());
export const locales = signal<LocaleEntry[]>(MorinoI18n.supportedLocales());
export const localeVersion = signal(0);

const fallbackSettingsNav: Accessor<SettingsNavSnapshot> = () => ({
  activeGroup: "",
  activeTitle: "",
  searchOpen: false,
});
let liveSettingsNav: Accessor<SettingsNavSnapshot> | null = null;
const settingsNavReady = signal(false);

export function attachLiveSettingsNav(accessor: Accessor<SettingsNavSnapshot> | null) {
  liveSettingsNav = accessor;
  settingsNavReady.set(accessor !== null);
}

export function settingsNavState(): SettingsNavSnapshot {
  if (!settingsNavReady() || !liveSettingsNav) return fallbackSettingsNav();
  return liveSettingsNav();
}

export function toggleSettingsSearch() {
  try {
    void MorinoPreferences.toggleSettingsSearch();
  } catch {
    // Isolated previews without the native core ignore this safely.
  }
}

let livePreferences: Accessor<PreferencesSnapshot> | null = null;
const preferencesReady = signal(false);
let preferencesBound = false;

let liveLocale: Accessor<string> | null = null;
const localeReady = signal(false);
let localeBound = false;

let appliedThemeKey: string | null = null;

export function uiFontStack(): string {
  const prefs = getPreferences();
  const stack = (prefs.uiFontStack ?? "").trim();
  if (stack) return stack;
  const family = (prefs.uiFontFamily ?? "").trim();
  if (!family || family === "system-ui") return "system-ui";
  return family.includes("system-ui") ? family : `${family}, system-ui`;
}

export function monoFontStack(): string {
  const prefs = getPreferences();
  const family = (prefs.fileFontFamily || prefs.terminalFontFamily || "monospace").trim();
  if (!family) return "monospace";
  return family.toLowerCase().includes("monospace") ? family : `${family}, monospace`;
}

export function uiFontScale(): number {
  const scale = getPreferences().uiFontScale;
  return typeof scale === "number" && Number.isFinite(scale) && scale > 0 ? scale : 1;
}

export function uiTypeStyle(role: keyof typeof TYPO, extra?: TextStyle): TextStyle {
  const metric = TYPO[role];
  const scale = uiFontScale() * (platform.desktop ? 1 : 1.15);
  return {
    fontSize: metric.size * scale,
    lineHeight: metric.lineHeight * scale,
    fontFamily: uiFontStack(),
    ...extra,
  };
}

export function uiInputStyle(role: keyof typeof TYPO, extra?: InputStyle): InputStyle {
  return {
    ...uiTypeStyle(role),
    placeholderColor: token("muted-foreground"),
    caretColor: token("primary"),
    ...extra,
  };
}

export function applyRustTheme(next: PreferencesSnapshot) {
  syncUnifiedTypography(next);
  const uiStack = (next.uiFontStack || next.uiFontFamily || "system-ui").trim() || "system-ui";
  const key = [
    next.preset,
    String(next.themeIntensity ?? 5),
    uiStack,
    String(next.uiFontScale ?? 1),
    next.fileFontFamily,
    String(next.fileFontSize ?? 12),
    next.terminalFontFamily,
  ].join("|");
  if (key === appliedThemeKey) return;
  const snapshot = MorinoPreferences.themeTokensWithIntensity(next.preset, next.themeIntensity ?? 5);
  const light: Record<string, string> = { radius: snapshot.radius };
  const dark: Record<string, string> = { radius: snapshot.radius };
  for (const color of snapshot.colors) {
    light[color.name] = color.light;
    dark[color.name] = color.dark;
  }
  const theme: Record<string, string> = {
    "font-ui": uiStack,
    "font-file": next.fileFontFamily,
    "font-terminal": next.terminalFontFamily,
    "font-sans": uiStack,
    "font-mono": next.terminalFontFamily || next.fileFontFamily,
  };
  setTheme({ cssVars: { theme, light, dark } });
  appliedThemeKey = key;
}

function applyPreferencesToStore(next: PreferencesSnapshot, emit: boolean) {
  applyRustTheme(next);
  preferences.set(next);
  locales.set(MorinoI18n.supportedLocales());
  localeVersion.update((v) => v + 1);
  if (emit) emitHostEvent("preferences.changed", next);
}

export function attachLivePreferences(accessor: Accessor<PreferencesSnapshot> | null) {
  livePreferences = accessor;
  preferencesReady.set(accessor !== null);
  if (accessor) applyPreferencesSnapshot(accessor());
}

export function attachLiveLocale(accessor: Accessor<string> | null) {
  liveLocale = accessor;
  localeReady.set(accessor !== null);
  if (accessor) {
    void MorinoI18n.refreshLocale();
    locales.set(MorinoI18n.supportedLocales());
    localeVersion.update((v) => v + 1);
  }
}

/** Subscribes the TSX store to the shared Rust preference snapshot signal. */
export function bindPreferencesState() {
  if (preferencesBound) return;
  preferencesBound = true;
  effect(() => {
    preferencesReady();
    if (livePreferences) {
      const next = livePreferences();
      queueMicrotask(() => applyPreferencesSnapshot(next));
    }
  });
}

/** Subscribes TSX locale rendering to the shared Rust locale signal. */
export function bindLocaleState() {
  if (localeBound) return;
  localeBound = true;
  effect(() => {
    localeReady();
    if (liveLocale) {
      liveLocale();
      const nextLocales = MorinoI18n.supportedLocales();
      queueMicrotask(() => {
        locales.set(nextLocales);
        localeVersion.update((v) => v + 1);
      });
    }
  });
}

export const getPreferences = () => preferences();
export const getLocales = () => locales();

/** Reactive translation lookup backed by `morino-i18n`. */
export function t(key: string, args?: Record<string, string | number>): string {
  localeReady();
  liveLocale?.();
  localeVersion();
  if (args && Object.keys(args).length > 0) {
    return MorinoI18n.trArgs(key, JSON.stringify(args));
  }
  return MorinoI18n.tr(key);
}

export function syncPreferencesSnapshot(next: PreferencesSnapshot) {
  applyPreferencesToStore(next, true);
}

/** Applies a change already broadcast by a plugin/settings surface without echoing it. */
export function applyPreferencesSnapshot(next: PreferencesSnapshot) {
  applyPreferencesToStore(next, false);
}

export function refreshLocaleCatalog() {
  void MorinoI18n.refreshLocale();
  locales.set(MorinoI18n.supportedLocales());
  localeVersion.update((v) => v + 1);
}

export async function setAppearance(mode: AppearanceMode) {
  const next = await MorinoPreferences.setAppearance(mode);
  if (next) syncPreferencesSnapshot(next);
}

export async function setPreset(preset: ThemePresetId) {
  const next = await MorinoPreferences.setPreset(preset);
  if (next) syncPreferencesSnapshot(next);
}

export async function setLocale(code: string) {
  const next = await MorinoPreferences.setLocale(code);
  if (next) syncPreferencesSnapshot(next);
}

export async function setMaterial(enabled: boolean, intensity: number) {
  const next = await MorinoPreferences.setMaterial(enabled, intensity);
  if (next) syncPreferencesSnapshot(next);
}

export async function setShortcuts(settings: string, sidebar: string, inspector: string, save: string) {
  const next = await MorinoPreferences.setShortcuts(settings, sidebar, inspector, save);
  if (!next) return false;
  syncPreferencesSnapshot(next);
  return true;
}

export function toggleQuickAppearance() {
  void dispatch({ type: "ToggleQuickAppearance" });
}
