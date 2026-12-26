/** Plugin-owned localization bundle contract. */
export type PluginLocaleBundle = Readonly<Record<string, string>>;

/** Validated plugin localization catalog containing at least one language. */
export interface PluginI18nDefinition<K extends string = string> {
  readonly defaultLocale: string;
  readonly locales: Readonly<Record<string, Readonly<Partial<Record<K, string>>>>>;
}

/** Runtime translator produced by `definePluginI18n` and attachable to `definePlugin({ i18n })`. */
export interface PluginTranslator<K extends string = string>
  extends PluginI18nDefinition<K> {
  has(key: string): key is K;
  t(
    locale: string,
    key: K,
    args?: Record<string, string | number>,
  ): string;
}

/** Validates that a plugin i18n definition declares at least one language with entries. */
export function validatePluginI18n(
  i18n: PluginI18nDefinition,
): string | null {
  const localeKeys = Object.keys(i18n.locales);
  if (localeKeys.length === 0) {
    return "Plugin i18n must define at least one locale";
  }
  const defaultBundle = i18n.locales[i18n.defaultLocale];
  if (!defaultBundle) {
    return `Plugin i18n defaultLocale '${i18n.defaultLocale}' is missing from locales`;
  }
  const entries = Object.values(defaultBundle);
  if (entries.length === 0 || entries.every((value) => typeof value !== "string" || !value.trim())) {
    return `Plugin i18n defaultLocale '${i18n.defaultLocale}' must define at least one non-empty message`;
  }
  return null;
}

function interpolate(
  template: string,
  args?: Record<string, string | number>,
): string {
  if (!args) return template;
  return template.replace(
    /\{\s*\$?([a-zA-Z0-9_]+)\s*\}/g,
    (match, name: string) =>
      Object.prototype.hasOwnProperty.call(args, name)
        ? String(args[name])
        : match,
  );
}

function resolveBundleKey(
  locale: string,
  defaultLocale: string,
  localeKeys: string[],
  locales: Readonly<Record<string, Readonly<Partial<Record<string, string>>>>>,
): string[] {
  const candidates: string[] = [];
  const push = (candidate: string | undefined) => {
    if (candidate && locales[candidate] && !candidates.includes(candidate)) {
      candidates.push(candidate);
    }
  };
  push(locale);
  const lower = locale.toLowerCase();
  push(localeKeys.find((k) => k.toLowerCase() === lower));
  const base = lower.split(/[-_]/)[0];
  if (base) {
    push(localeKeys.find((k) => k.toLowerCase() === base));
    push(localeKeys.find((k) => k.toLowerCase().split(/[-_]/)[0] === base));
  }
  push(defaultLocale);
  push(localeKeys[0]);
  return candidates;
}

/**
 * Defines an isolated, plugin-owned localization catalog.
 *
 * Requires at least one language (with at least one non-empty entry) so a
 * plugin can ship with a single language or multiple languages without adding
 * keys to the central `morino-i18n` crate.
 */
export function definePluginI18n<
  const L extends Record<string, Record<string, string>>,
  D extends keyof L & string,
>(def: {
  defaultLocale: D;
  locales: L;
}): PluginTranslator<keyof L[D] & string> {
  const error = validatePluginI18n(def);
  if (error) {
    throw new Error(error);
  }
  const localeKeys = Object.keys(def.locales);
  const allKeys = new Set<string>();
  for (const bundle of Object.values(def.locales)) {
    for (const key of Object.keys(bundle)) {
      allKeys.add(key);
    }
  }
  return {
    defaultLocale: def.defaultLocale,
    locales: def.locales as unknown as Readonly<Record<string, Readonly<Partial<Record<keyof L[D] & string, string>>>>>,
    has(key: string): key is keyof L[D] & string {
      return allKeys.has(key);
    },
    t(
      locale: string,
      key: keyof L[D] & string,
      args?: Record<string, string | number>,
    ): string {
      const order = resolveBundleKey(
        locale,
        def.defaultLocale,
        localeKeys,
        def.locales,
      );
      for (const candidate of order) {
        const value = def.locales[candidate]?.[key];
        if (typeof value === "string" && value.trim().length > 0) {
          return interpolate(value, args);
        }
      }
      return key;
    },
  };
}
