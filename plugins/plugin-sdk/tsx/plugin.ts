import type {
  AddMenuSection,
  CloseChoice,
  LifecycleEvent,
  PaneHeaderDividerMode,
  PanelDragPolicy,
  PanelInstance,
  PanelMinSize,
  PanelMountMode,
  PanelSlot,
  PanelStatus,
  PluginInvokeResult,
  RustBackendRequirement,
} from "morino-plugin-sdk/native";
import type { JSX } from "nsh";
import type { ActionHandlers, AppAction, PlacementHint } from "./actions";
import type { PluginI18nDefinition } from "./i18n";
import type {
  AddMenuService,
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

export type {
  AddMenuSection,
  LifecycleEvent,
  PaneHeaderDividerMode,
  PanelDragPolicy,
  PanelMountMode,
  PanelSlot,
  PanelStatus,
};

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
  addMenu: AddMenuService;
}

/** Reactive render context passed to a plugin panel renderer. */
export interface PanelRenderContext {
  host: HostContext;
  instance: () => PanelInstance;
  dispatch: (action: AppAction) => Promise<boolean>;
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

/** Decision returned before closing a plugin panel instance. */
export type CloseDecision =
  | { kind: "direct" }
  | { kind: "confirm"; prompt: string }
  | {
      kind: "decide";
      prompt: string;
      /** False or a rejected save keeps the panel open. */
      decide(choice: CloseChoice): boolean | Promise<boolean>;
    };

/** Inline tab rename editor mounted in place of the pane header tab. */
export interface TabInlineEditor {
  active: boolean | (() => boolean);
  render(ctx: PanelRenderContext): JSX.Element;
}

/** Entry contributed to a panel tab's context menu. */
export interface TabMenuEntry {
  id: string;
  label: string;
  icon?: string;
  disabled?: () => boolean;
  onSelect(ctx: PanelRenderContext): void;
}

/** Panel UI contribution declared by a plugin. */
export interface PanelContribution {
  kind: string;
  slot: PanelSlot;
  mountMode: PanelMountMode;
  title: string;
  icon: string;
  closeOrderWeight?: number;
  primaryCandidate?: boolean;
  singleton?: boolean;
  requiresBackend?: boolean;
  occludesNative?: boolean;
  headerDivider?: PaneHeaderDividerMode;
  /** Hide the pane-header icon and title chip (for custom full-width headers). */
  hideHeaderIdentity?: boolean;
  /** Let `renderHeaderLeading` expand into the remaining pane-header width. */
  headerLeadingExpands?: boolean;
  dragPolicy?: PanelDragPolicy;
  minSize?: PanelMinSize;
  persisted?: boolean;
  acceptsPersisted?(resourceKey: string, workspaceKey: string | null, label: string | null): boolean;
  closeSummary?(ctx: PanelRenderContext): string | null;
  tabInlineEditor?(ctx: PanelRenderContext): TabInlineEditor | null;
  render(ctx: PanelRenderContext): JSX.Element;
  onLifecycle?(ctx: PanelRenderContext, event: LifecycleEvent): void;
  handleAction?(ctx: PanelRenderContext, action: string, payload: unknown): boolean | Promise<boolean>;
  renderHeaderLeading?(ctx: PanelRenderContext): JSX.Element;
  renderHeaderActions?(ctx: PanelRenderContext): JSX.Element;
  tabMenuEntries?(ctx: PanelRenderContext): readonly TabMenuEntry[];
  hideCompactHeader?(ctx: PanelRenderContext): boolean;
  canClose?(ctx: PanelRenderContext): CloseDecision | Promise<CloseDecision>;
}

/** Right-drawer segment contribution declared by a plugin. */
export interface DrawerContribution {
  id: string;
  title: string;
  icon: string;
  order: number;
  defaultWidth?: number;
  minWidth?: number;
  maxWidth?: number;
  render(ctx: DrawerRenderContext): JSX.Element;
}

/** Entry contributed to the titlebar `+` menu. */
export interface AddMenuContribution {
  id: string;
  panelKind: string;
  section: AddMenuSection;
  order: number;
  icon: string;
  label: string;
  disabled?: boolean;
  invoke?(host: HostContext, placement: PlacementHint): boolean | Promise<boolean>;
}

/** Action registered in the host command palette/service. */
export interface CommandContribution {
  id: string;
  title: string;
  shortcut?: string;
  run(host: HostContext): void | Promise<void>;
}

/** Optional status-bar item contributed by a plugin. */
export interface StatusBarContribution {
  id: string;
  order: number;
  render(host: HostContext): JSX.Element;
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
  actions?: ActionHandlers;
  statusBar?: StatusBarContribution[];
  i18n?: PluginI18nDefinition;
  renderEmpty?(host: HostContext): JSX.Element;
  renderSidebarSection?(host: HostContext): JSX.Element;
  renderShellOverlay?(host: HostContext): JSX.Element;
  onActivate?(host: HostContext): void;
  onDeactivate?(): void;
}

/** Defines a self-contained Morino plugin (pure TS/TSX or Rust-backed hybrid). */
export function definePlugin(plugin: MorinoPlugin): MorinoPlugin {
  return plugin;
}
