import { trPlugin, type HostContext } from "@morino/sdk";

const SESSIONS_PLUGIN_ID = "sessions";

/**
 * Resolves a Sessions localization key directly from the Rust-registered
 * `plugins/sessions/locales/{en-US,zh-CN}.ftl` catalog via `@morino/sdk`.
 */
export function trSession(
  key: string,
  args?: Record<string, string | number>,
  host?: HostContext,
): string {
  const locale = host ? host.i18n.locale() : "en-US";
  if (host) {
    if (host.i18n.trPlugin) {
      const fromPlugin = host.i18n.trPlugin(SESSIONS_PLUGIN_ID, key, args);
      if (fromPlugin !== key) return fromPlugin;
    }
    if (args && host.i18n.trArgs) {
      return host.i18n.trArgs(key, args);
    }
    return host.i18n.tr(key);
  }
  const translated = trPlugin(locale, SESSIONS_PLUGIN_ID, key, args);
  if (translated !== key) return translated;
  return key;
}

/** Resolves a host-shared common key (e.g. `common-cancel`, `common-save`) when a HostContext is available. */
export function trCommon(host: HostContext | undefined, key: string, fallback: string): string {
  if (host) {
    host.i18n.locale();
    const out = host.i18n.tr(key);
    if (out !== key) return out;
  }
  return fallback;
}
