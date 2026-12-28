import { appInfo } from "nsh";
import { BUILTIN_CLIENT_PLUGINS } from "./catalog.generated";
import { installClientPlugins, type ClientPluginManifestEntry } from "@/plugins/registry";

let installed = false;

/**
 * Selects built-in client plugins for the active build profile.
 * Release builds exclude `devOnly` entries even if present in a catalog.
 */
export function selectBuiltinPlugins(
  entries: readonly ClientPluginManifestEntry[] = BUILTIN_CLIENT_PLUGINS,
  isDevelopment: boolean = appInfo().development,
): readonly ClientPluginManifestEntry[] {
  return isDevelopment ? entries : entries.filter((entry) => !entry.devOnly);
}

/**
 * Boots the single client plugin registry from the generated manifest table.
 */
export function installBuiltinPlugins() {
  if (installed) return;
  installed = true;
  installClientPlugins(selectBuiltinPlugins());
}
