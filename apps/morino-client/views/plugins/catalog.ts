import browserPlugin from "@morino/plugin-browser";
import filesPlugin from "@morino/plugin-files";
import gitPlugin from "@morino/plugin-git";
import samplePureTsxPlugin from "@morino/plugin-pure-tsx";
import sessionsPlugin from "@morino/plugin-sessions";
import settingsPlugin from "@morino/plugin-settings";
import terminalPlugin from "@morino/plugin-terminal";
import { installPlugins } from "@/plugins/registry";

let installed = false;

/** Sole L5 TSX composition root installing all built-in Tier 1, 2, and 3 plugins. */
export function installBuiltinPlugins() {
  if (installed) return;
  installed = true;
  installPlugins([
    sessionsPlugin,
    filesPlugin,
    gitPlugin,
    terminalPlugin,
    browserPlugin,
    settingsPlugin,
    samplePureTsxPlugin,
  ]);
}
