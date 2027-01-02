import { FONTS, setUnifiedTypography, TYPO, type AppearanceMode, type ThemePresetId } from "@morino/kit";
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

function resolveUiStack(next: Partial<PreferencesSnapshot>): string {
  const stack = (next.uiFontStack ?? "").trim();
  if (stack) return stack;
  const family = (next.uiFontFamily ?? "").trim();
  if (!family || family === "system-ui") return FONTS.uiStack;
  return family.includes("system-ui") ? family : `${family}, ${FONTS.uiStack}`;
}

function resolveMonoStack(
  stackField: string | undefined,
  familyField: string | undefined,
): string {
  const stack = (stackField ?? "").trim();
  if (stack) return stack;
  const family = (familyField ?? "").trim();
  if (!family || family.toLowerCase() === "monospace") return FONTS.monoStack;
  return family.toLowerCase().includes("monospace") ? family : `${family}, ${FONTS.monoStack}`;
}

function syncUnifiedTypography(next: PreferencesSnapshot) {
  const uiFontStack = resolveUiStack(next);
  const uiFontScale =
    typeof next.uiFontScale === "number" && Number.isFinite(next.uiFontScale) && next.uiFontScale > 0
      ? next.uiFontScale
      : 1;
  const monoFontStack = resolveMonoStack(
    next.fileFontStack || next.terminalFontStack,
    next.fileFontFamily || next.terminalFontFamily,
  );
  const monoFontScale = (next.fileFontSize > 0 ? next.fileFontSize : FONTS.codeSize) / FONTS.codeSize;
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
const liveSettingsNav = signal<Accessor<SettingsNavSnapshot> | null>(null);

export function attachLiveSettingsNav(accessor: Accessor<SettingsNavSnapshot> | null) {
  liveSettingsNav.set(accessor);
}

export function settingsNavState(): SettingsNavSnapshot {
  const live = liveSettingsNav();
  if (!live) return fallbackSettingsNav();
  return live();
}

export function toggleSettingsSearch() {
  try {
    void MorinoPreferences.toggleSettingsSearch();
  } catch {
    // Isolated previews without the native core ignore this safely.
  }
}

const livePreferences = signal<Accessor<PreferencesSnapshot> | null>(null);
let preferencesBound = false;

const liveLocale = signal<Accessor<string> | null>(null);
let localeBound = false;

let appliedThemeKey: string | null = null;

export function uiFontStack(): string {
  return resolveUiStack(getPreferences());
}

export function fileFontStack(): string {
  const prefs = getPreferences();
  return resolveMonoStack(prefs.fileFontStack, prefs.fileFontFamily);
}

export function terminalFontStack(): string {
  const prefs = getPreferences();
  return resolveMonoStack(prefs.terminalFontStack, prefs.terminalFontFamily);
}

export function monoFontStack(): string {
  const prefs = getPreferences();
  return resolveMonoStack(
    prefs.fileFontStack || prefs.terminalFontStack,
    prefs.fileFontFamily || prefs.terminalFontFamily,
  );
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
    selectionColor: token("text-selection"),
    ...extra,
  };
}

export function applyRustTheme(next: PreferencesSnapshot) {
  syncUnifiedTypography(next);
  const uiStack = resolveUiStack(next);
  const terminalStack = resolveMonoStack(next.terminalFontStack, next.terminalFontFamily);
  const fileStack = resolveMonoStack(next.fileFontStack, next.fileFontFamily);
  const key = [
    next.preset,
    String(next.themeIntensity ?? 5),
    uiStack,
    String(next.uiFontScale ?? 1),
    fileStack,
    String(next.fileFontSize ?? FONTS.codeSize),
    terminalStack,
    String(next.terminalFontSize ?? FONTS.terminalSize),
  ].join("|");
  if (key === appliedThemeKey) return;
  const snapshot = MorinoPreferences.themeTokensWithIntensity(next.preset, next.themeIntensity ?? 5);
  const light: Record<string, string> = { radius: snapshot.radius };
  const dark: Record<string, string> = { radius: snapshot.radius };
  for (const color of snapshot.colors) {
    light[color.name] = color.light;
    dark[color.name] = color.dark;
  }
  const theme: Record<string, string | number> = {
    "font-ui": uiStack,
    "font-file": fileStack,
    "font-terminal": terminalStack,
    "font-sans": uiStack,
    "font-mono": terminalStack,
    "syntax-comment-italic": 0,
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
  livePreferences.set(accessor);
  if (accessor) applyPreferencesSnapshot(accessor());
}

export function attachLiveLocale(accessor: Accessor<string> | null) {
  liveLocale.set(accessor);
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
    const live = livePreferences();
    if (live) {
      const next = live();
      queueMicrotask(() => applyPreferencesSnapshot(next));
    }
  });
}

/** Subscribes TSX locale rendering to the shared Rust locale signal. */
export function bindLocaleState() {
  if (localeBound) return;
  localeBound = true;
  effect(() => {
    const live = liveLocale();
    if (live) {
      live();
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
  const live = liveLocale();
  if (live) live();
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
