import browserPlugin from "@morino/plugin-browser";
import filesPlugin from "@morino/plugin-files";
import gitPlugin from "@morino/plugin-git";
import samplePureTsxPlugin from "@morino/plugin-pure-tsx";
import sessionsPlugin from "@morino/plugin-sessions";
import settingsPlugin from "@morino/plugin-settings";
import terminalPlugin from "@morino/plugin-terminal";
import { installRustPlugins, installTsxPlugins } from "@/plugins/registry";

let installed = false;

/**
 * Boots the single plugin registry through its two entries:
 * - TSX entry: hybrid and pure-TSX plugins;
 * - Rust entry: pure-Rust plugins exposed by `MorinoPlugins.listBackends()`.
 */
export function installBuiltinPlugins() {
  if (installed) return;
  installed = true;
  installTsxPlugins([
    sessionsPlugin,
    filesPlugin,
    gitPlugin,
    terminalPlugin,
    browserPlugin,
    settingsPlugin,
    samplePureTsxPlugin,
  ]);
  installRustPlugins();
}
