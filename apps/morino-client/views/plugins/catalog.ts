import { BUILTIN_CLIENT_PLUGINS } from "./catalog.generated";
import { installClientPlugins } from "@/plugins/registry";

let installed = false;

/**
 * Boots the single client plugin registry from the generated manifest table.
 */
export function installBuiltinPlugins() {
  if (installed) return;
  installed = true;
  installClientPlugins(BUILTIN_CLIENT_PLUGINS);
}
