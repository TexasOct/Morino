import type {
  ActionKind,
  CloseChoice,
  PanelSlot,
  PreferenceAppearance,
  SettingsCategoryKind,
  SplitEdge,
  ToastLevel,
  WindowCloseKind,
} from "morino-plugin-sdk/native";

import type { HostContext } from "./plugin";

export type PlacementHint = "activePane" | "newStage" | "companion" | "splitRight" |
  "splitDown" | { leaf: string } | "appendToStage" | "reuseOrActive";
export type { SplitEdge, ToastLevel };

/** Resource addresses accept a panel instance id or its resourceKey. */
export type HostAction =
  | { type: "OpenPanel"; kind: string; slot?: PanelSlot; resource?: string; placement?: PlacementHint }
  | { type: "SendToPanel"; resource: string; action: string; payload?: unknown }
  | { type: "FocusPanel"; resource: string }
  | { type: "ContentFocus"; resource: string }
  | { type: "ClosePanel"; resource: string }
  | { type: "RetirePanel"; resource: string }
  | { type: "RetirePanels"; resources: string[] }
  | { type: "SplitLeaf"; leaf: string; axis: "horizontal" | "vertical" }
  | { type: "ToggleMaximizeLeaf"; leaf: string }
  | { type: "RestoreTucked"; resource: string }
  | { type: "ActivateStage"; stage: string }
  | { type: "FocusStageLeaf"; stage: string; leaf: string }
  | { type: "CombineIntoSplit"; source: string; target: string; edge: SplitEdge }
  | { type: "DetachLeafToStage"; leaf: string }
  | { type: "DetachLeafToStageNear"; leaf: string; targetStage: string; after: boolean }
  | { type: "ReorderStages"; stage: string; toIndex: number }
  | { type: "SwapStageLeaves"; stage: string; first: string; second: string }
  | { type: "ReorderSplitLeaf"; stage: string; source: string; target: string; after: boolean }
  | { type: "CloseOtherPanels"; resource: string }
  | { type: "CloseLeaf"; leaf: string }
  | { type: "FocusLeaf"; leaf: string }
  | { type: "InvokeAddMenu"; kind: string; id: string; placement?: PlacementHint }
  | { type: "ResizeSplit"; index: number; ratio: number }
  | { type: "ResetSplit"; index: number }
  | { type: "FlipSplitAxis"; index: number }
  | { type: "SwapSplitChildren"; index: number }
  | { type: "EqualizeSplits" }
  | { type: "BeginTabDrag"; resource: string }
  | { type: "UpdateTabDrag"; point: { x: number; y: number } }
  | { type: "FinishTabDrag" }
  | { type: "CancelTabDrag" }
  | { type: "ShowDrawer"; drawerId: string }
  | { type: "CloseDrawer" }
  | { type: "FinishCloseDrawer" }
  | { type: "ResizeDrawer"; width: number }
  | { type: "ToggleMaximizeSelf" }
  | { type: "CloseSelf" }
  | { type: "SwitchWorkspace"; workspaceKey: string }
  | { type: "ShowToast"; message: string; level: ToastLevel }
  | { type: "RequestModal"; title: string; message?: string; confirmLabel?: string; cancelLabel?: string }
  | { type: "RequestReconnect" };

export type SettingsCategory = SettingsCategoryKind;
export type { WindowCloseKind };
export type { PreferenceAppearance };
export type { CloseChoice };

/** Shell, preference and window operations register in the same chain as HostAction. */
export type ShellAction =
  | { type: "ToggleSidebar" }
  | { type: "SetSidebarOpen"; open: boolean }
  | { type: "SetNavigatorMode"; mode: "projects" | "activity" }
  | { type: "SetSidebarSearch"; query: string }
  | { type: "SetHostFilter"; hostKey: string | null }
  | { type: "ToggleProject"; projectId: string }
  | { type: "SetSettingsCategory"; category: SettingsCategory }
  | { type: "SetAppearance"; appearance: PreferenceAppearance }
  | { type: "SetThemePreset"; preset: string }
  | { type: "SetLocale"; locale: string }
  | { type: "SetMaterial"; enabled: boolean; intensity: number }
  | { type: "SetFonts"; uiFamily: string; uiSize: number; monoFamily: string; monoSize: number }
  | { type: "SetSyntaxThemes"; light: string; dark: string }
  | { type: "ToggleQuickAppearance" }
  | { type: "RequestAddProject" }
  | { type: "RequestArchives" }
  | { type: "RequestManageHosts" }
  | {
      type: "CreateWorkspace";
      projectId: string;
      title: string;
      worktreeBase?: string | null;
      placeholderName?: boolean;
    }
  | { type: "RenameProject"; projectId: string; title: string }
  | { type: "RenameWorkspace"; workspaceKey: string; title: string }
  | { type: "ArchiveWorkspace"; workspaceKey: string }
  | { type: "RestoreWorkspace"; workspaceKey: string }
  | { type: "RemoveProject"; projectId: string }
  | { type: "RequestWindowClose"; kind: WindowCloseKind }
  | { type: "ConfirmWindowClose"; choice?: CloseChoice }
  | { type: "CancelWindowClose" }
  | { type: "FinishWindowClose"; kind: WindowCloseKind };

export type AppAction = HostAction | ShellAction;
export type ActionType = ActionKind;
export type ShellActionType = ShellAction["type"];
export type ActionHandler<K extends ActionType = ActionType> = (
  action: Extract<AppAction, { type: K }>,
  context: { host: HostContext; source: string | undefined; next(): Promise<boolean> },
) => boolean | Promise<boolean>;
export type ActionHandlers = { [K in ActionType]?: ActionHandler<K> };
export interface ActionService {
  dispatch(action: AppAction, source?: string): Promise<boolean>;
  /** Last registered runs first. Return next() to delegate to the previous handler. */
  register<K extends ActionType>(type: K, handler: ActionHandler<K>): () => void;
}
