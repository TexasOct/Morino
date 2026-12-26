import type { JSX } from "nsh";
import type {
  AddMenuSection,
  PaneHeaderDividerMode,
  PanelDragPolicy,
} from "morino-plugin-sdk/native";
import type {
  DrawerRenderContext,
  HostContext,
  PanelMountMode,
  PanelRenderContext,
  PanelSlot,
} from "./context";
import type { CloseDecision } from "./lifecycle";

export type { AddMenuSection, PaneHeaderDividerMode, PanelDragPolicy };

export interface PanelMinSize {
  minWidth?: number;
  minHeight?: number;
}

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
  dragPolicy?: PanelDragPolicy;
  minSize?: PanelMinSize;
  persisted?: boolean;
  acceptsPersisted?(resourceKey: string, workspaceKey: string | null, label: string | null): boolean;
  closeSummary?(ctx: PanelRenderContext): string | null;
  tabInlineEditor?(ctx: PanelRenderContext): TabInlineEditor | null;
  render(ctx: PanelRenderContext): JSX.Element;
  onLifecycle?(ctx: PanelRenderContext, event: import("./lifecycle").LifecycleEvent): void;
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
  invoke?(host: HostContext, placement: import("./actions").PlacementHint): boolean | Promise<boolean>;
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
