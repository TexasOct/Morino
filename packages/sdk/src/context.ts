import type {
  PanelMountMode,
  PanelSlot,
  PanelStatus,
  PluginInvokeResult,
} from "morino-plugin-sdk/native";

import type {
  CommandService,
  DaemonService,
  DialogService,
  EventBus,
  I18nService,
  SettingsService,
  StorageService,
  SurfaceService,
  WorkspaceHostSummary,
  WorkspaceService,
} from "./services";

export type { PanelMountMode, PanelSlot, PanelStatus };

/** One live panel instance managed by the host Surface frame. */
export interface PanelInstance {
  id: string;
  pluginId: string;
  kind: string;
  resourceKey: string;
  title: string;
  icon?: string;
  workspaceKey: string | null;
  mountMode: PanelMountMode;
  dirty: boolean;
  status: PanelStatus;
  /** True when the panel instance is backed by a Rust provider with native chrome pieces. */
  nativeChrome?: boolean;
  /** True while the provider's inline tab editor is active. */
  inlineEditorActive?: boolean;
}

/** Result returned by optional host-routed synchronous Rust plugin actions. */
export type PluginInvokeOutcome = PluginInvokeResult;

/** Unified host service surface injected into plugins. */
export interface HostContext {
  workspace: WorkspaceService;
  daemon: DaemonService;
  surface: SurfaceService;
  commands: CommandService;
  actions: import("./actions").ActionService;
  storage: StorageService;
  i18n: I18nService;
  events: EventBus;
  dialog: DialogService;
  settings: SettingsService;
}

/** Reactive render context passed to a plugin panel renderer. */
export interface PanelRenderContext {
  host: HostContext;
  instance: () => PanelInstance;
  dispatch: (action: import("./actions").AppAction) => Promise<boolean>;
  active: () => boolean;
  workspace: () => WorkspaceHostSummary | null;
  invoke: (action: string, payload?: unknown) => PluginInvokeOutcome;
  setTitle: (title: string) => void;
  setDirty: (dirty: boolean) => void;
}

/** Reactive render context passed to a plugin right-drawer renderer. */
export interface DrawerRenderContext {
  host: HostContext;
  workspace: () => WorkspaceHostSummary | null;
  openPanel: (kind: string) => void;
}
