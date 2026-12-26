import type { SettingsCategoryKind } from "morino-plugin-sdk/native";
import type {
  HostSummary,
  ProjectSummary,
  WorkspaceBridgeSnapshot,
  WorkspaceSummary,
} from "morino-client/native";

/** Workspace summary defined in Rust and generated into the native bindings. */
export type WorkspaceHostSummary = WorkspaceSummary;

/** One daemon host defined in Rust and generated into the native bindings. */
export type WorkspaceHostSnapshot = HostSummary;

/** One registered project group defined in Rust and generated into the native bindings. */
export type WorkspaceProjectSnapshot = ProjectSummary;

/** Reactive workspace subset defined in Rust and projected to plugins. */
export type WorkspaceSnapshot = Pick<
  WorkspaceBridgeSnapshot,
  | "connected"
  | "linkPhase"
  | "status"
  | "serverHostname"
  | "selectedWorkspaceKey"
  | "error"
  | "hosts"
  | "projects"
  | "workspaces"
>;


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
    panels: readonly Readonly<import("./context").PanelInstance>[];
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

/** Summary of a registered command. */
export interface CommandInfo {
  id: string;
  title: string;
  shortcut?: string;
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
