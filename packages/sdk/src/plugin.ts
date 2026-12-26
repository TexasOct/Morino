import type { HostContext } from "./context";
import type {
  AddMenuContribution,
  CommandContribution,
  DrawerContribution,
  PanelContribution,
  StatusBarContribution,
} from "./contributions";

/** Optional Rust backend requirement for Tier 2 and Tier 3 hybrid plugins. */
export interface RustBackendRequirement {
  id: string;
  requiredCapabilities?: string[];
}

/** Unified, TS-primary plugin definition supporting Tier 1 (pure TS/TSX), Tier 2, and Tier 3 plugins. */
export interface MorinoPlugin {
  id: string;
  name: string;
  rustBackend?: RustBackendRequirement;
  panels?: PanelContribution[];
  drawers?: DrawerContribution[];
  addMenu?: AddMenuContribution[];
  commands?: CommandContribution[];
  actions?: import("./actions").ActionHandlers;
  statusBar?: StatusBarContribution[];
  i18n?: import("./i18n").PluginI18nDefinition;
  onActivate?(host: HostContext): void;
  onDeactivate?(): void;
}

/** Structured diagnostic produced when plugin validation finds an issue. */
export interface PluginDiagnostic {
  pluginId: string;
  level: "error" | "warning";
  message: string;
}

/** Defines a self-contained Morino plugin (pure TS/TSX or Rust-backed hybrid). */
export function definePlugin(plugin: MorinoPlugin): MorinoPlugin {
  return plugin;
}
