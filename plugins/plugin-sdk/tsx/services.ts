import type {
  CommandInfo,
  HostSummary,
  PanelInstance,
  ProjectSummary,
  SettingsCategoryKind,
  WorkspaceSnapshot,
  WorkspaceSummary,
} from "morino-plugin-sdk/native";
import type { JSX } from "nsh";
import type { PlacementHint } from "./actions";
import type { PluginI18nDefinition } from "./i18n";

export type { CommandInfo, WorkspaceSnapshot };

/** Workspace summary defined in Rust and generated into the native bindings. */
export type WorkspaceHostSummary = WorkspaceSummary;

/** One daemon host defined in Rust and generated into the native bindings. */
export type WorkspaceHostSnapshot = HostSummary;

/** One registered project group defined in Rust and generated into the native bindings. */
export type WorkspaceProjectSnapshot = ProjectSummary;


/** Workspace navigation and observation service. */
export interface WorkspaceService {
  snapshot(): WorkspaceSnapshot;
  active(): WorkspaceHostSummary | null;
  select(workspaceKey: string): Promise<boolean>;
  refresh(): Promise<boolean>;
}

/** Host daemon link facts and clipboard utilities. */
export interface DaemonService {
  connected(): boolean;
  linkPhase(): string;
  copyText(text: string): void;
}

/** Surface navigation service for opening, focusing, and closing panels/drawers. */
export interface SurfaceService {
  snapshot(): {
    panels: readonly Readonly<PanelInstance>[];
    activePanelId: string;
    activeStageId: string;
    focusedLeafId: string;
    stages: readonly { id: string; leaves: readonly string[] }[];
    maximizedLeafId: string | null;
    mainPageId: string | null;
    drawerId: string | null;
  };
  openPanel(kind: string): void;
  openOrFocusPanel(kind: string): void;
  activatePanel(id: string): void;
  closePanel(id: string): void;
  openDrawer(drawerId: string): void;
}

/** Host-positioned `+` add menu for plugins that expose the standard creation menu. */
export interface AddMenuService {
  /** Renders the host's add-menu popup/sheet around `trigger`, invoking entries at `placement`. */
  render(options: {
    trigger: JSX.Element;
    testIdPrefix: string;
    placement?: PlacementHint;
  }): JSX.Element;
}

/** Host command dispatch service. */
export interface CommandService {
  execute(id: string): Promise<void>;
  intercept(id: string, handler: (next: () => Promise<void>) => void | Promise<void>): () => void;
  list(): CommandInfo[];
}

/** Scoped key-value storage service for plugin UI state. */
export interface StorageService {
  get<T>(key: string): T | null;
  set<T>(key: string, value: T): void;
  remove(key: string): void;
}

/** Localization service backed by the host locale catalog. */
export interface I18nService {
  locale(): string;
  tr(key: string): string;
  trArgs?(key: string, args: Record<string, string | number>): string;
  trPlugin?(pluginId: string, key: string, args?: Record<string, string | number>): string;
  register?(pluginId: string, definition: PluginI18nDefinition): boolean;
  registerFtl?(
    pluginId: string,
    defaultLocale: string,
    localesFtl: Record<string, string>,
  ): boolean;
  unregister?(pluginId: string): void;
}

/** Lightweight publish/subscribe bus across plugins and host. */
export interface SettingsService {
  category(): SettingsCategoryKind;
  setCategory(category: SettingsCategoryKind): void;
}

export interface EventBus {
  emit(topic: string, payload?: unknown): void;
  on(topic: string, handler: (payload: unknown) => void): () => void;
}

/** Host modal confirmation service. */
export interface DialogService {
  confirm(title: string, message: string): Promise<boolean>;
}
