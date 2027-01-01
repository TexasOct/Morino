import type { AppAction, HostAction, ShellAction } from "@morino/sdk";
import { cancelRetiredClose, requestCloseLeaf, requestCloseOtherPanels, requestClosePanel } from "@/surface/close/custody";
import { cancelTabDrag, commitTabDrop, startTabDrag, updateTabDragPointer } from "@/surface/drag/coordinator";
import { executeFeedbackAction } from "@/surface/close/feedback";
import { chooseAutoTileSplit, collectLeaves, findLeaf } from "@/surface/model";
import * as frame from "@/surface/store";
import { getMenuContribution, getPanelContribution, getPanelSpec, isPluginBlocked } from "@/plugins/registry";
import {
  dismissSidebarOverlay,
  isDrawerOpen,
  isDrawerOverlay,
  isSidebarFullscreen,
  isSidebarOpen,
  isSidebarOverlay,
  refreshWorkspaces,
  selectWorkspace,
  workspace,
} from "@/state";
import { dispatch } from "@/host/actions";
import { getHostContext } from "@/host/context";
import { executeShellAction } from "@/host/shellDefaults";
import { dispatchFrontendAction } from "@/state/registry";
import { canFocusContent, isModalActionBlocked, isSurfaceBlocked } from "@/surface/guards/gates";

const SHELL_ACTION_TYPES = new Set<string>([
  "ToggleSidebar", "SetSidebarOpen", "SetNavigatorMode", "SetSidebarSearch", "SetHostFilter",
  "ToggleProject", "SetSettingsCategory", "SetAppearance", "SetThemePreset", "SetLocale",
  "SetMaterial", "SetFonts", "SetSyntaxThemes", "ToggleQuickAppearance",
  "RequestAddProject", "RequestArchives", "RequestManageHosts", "CreateWorkspace", "RenameProject", "RenameWorkspace",
  "ArchiveWorkspace", "RestoreWorkspace", "RemoveProject", "RequestWindowClose",
  "ConfirmWindowClose", "CancelWindowClose", "FinishWindowClose",
]);

const MODAL_CONFIRM_SHELL_ACTIONS = new Set<string>([
  "RenameWorkspace",
  "RenameProject",
  "RemoveProject",
  "CreateWorkspace",
  "RestoreWorkspace",
]);

export function executeDefaultAction(action: AppAction, source?: string): Promise<boolean> {
  if (isSurfaceBlocked()) {
    const allowedHost = new Set(["CancelTabDrag", "FinishCloseDrawer", "RequestModal", "ShowToast"]);
    const allowedShell = new Set([
      "RequestWindowClose",
      "ConfirmWindowClose",
      "CancelWindowClose",
      "FinishWindowClose",
    ]);
    if (SHELL_ACTION_TYPES.has(action.type)) {
      const allowedModalConfirm =
        MODAL_CONFIRM_SHELL_ACTIONS.has(action.type) && !isModalActionBlocked();
      if (!allowedShell.has(action.type) && !allowedModalConfirm) return Promise.resolve(false);
    } else if (!allowedHost.has(action.type)) {
      return Promise.resolve(false);
    }
  }
  if (dispatchFrontendAction(action.type, action)) return Promise.resolve(true);
  if (SHELL_ACTION_TYPES.has(action.type)) {
    return executeShellAction(action as ShellAction, source);
  }
  return executeHostAction(action as HostAction, source);
}

function resolve(resource: string) {
  return frame.getPanelById(resource) ?? frame.getOpenPanels().find(p => p.resourceKey === resource);
}

function open(action: Extract<HostAction, { type: "OpenPanel" }>) {
  const { kind, resource, placement = "activePane" } = action;
  if (kind === "settings") {
    if (action.slot && action.slot !== "mainPage") return false;
    frame.openMainPage("settings");
    if (isSidebarFullscreen()) {
      dismissSidebarOverlay();
    }
    return true;
  }
  const spec = getPanelSpec(kind);
  if (!spec || (action.slot && spec.slot !== action.slot)) return false;
  if (spec.slot === "rightDrawer") return dispatch({ type: "ShowDrawer", drawerId: kind });
  if (spec.slot === "mainPage") {
    frame.openMainPage(kind);
    if (isSidebarFullscreen()) {
      dismissSidebarOverlay();
    }
    return true;
  }
  const key = workspace().selectedWorkspaceKey ?? null;
  const compact = frame.isFrameCompact();
  const stages = frame.getStages();
  const currentStage = stages.find((stage) => stage.id === frame.getActiveStageId()) ?? stages[0] ?? null;
  const activeLeaf = frame.getFocusedLeafId();
  const activeNode = currentStage ? findLeaf(currentStage.root, activeLeaf) : null;
  const activeEmpty = activeNode ? activeNode.tabIds.length === 0 : true;
  const singlePane = compact || Boolean(currentStage?.maximizedLeafId) || frame.isStageNarrowFolded();
  const splitRight = () => {
    if (!frame.splitLeaf(activeLeaf, "horizontal", kind, key, "second", resource, 0.5)) return false;
    frame.closeMainPage();
    return true;
  };
  const appendAutoTile = () => {
    if (!currentStage) return splitRight();
    const pick = chooseAutoTileSplit(
      currentStage.root,
      activeLeaf,
      frame.getFrameLaneSize(),
      frame.leafMinSize,
    );
    if (!frame.splitLeaf(pick.leafId, pick.axis, kind, key, "second", resource, 0.5, true)) {
      return false;
    }
    frame.closeMainPage();
    return true;
  };

  const splitDown = () => {
    if (!frame.splitLeaf(activeLeaf, "vertical", kind, key, "second", resource, 0.5)) return false;
    frame.closeMainPage();
    return true;
  };
  const existing = resource ? resolve(resource) : null;
  if (existing) {
    if (existing.kind !== kind) return false;
    if (typeof placement === "object") {
      const allStages = frame.getStages();
      const target = allStages.flatMap((stage) => collectLeaves(stage.root))
        .find((leaf) => leaf.id === placement.leaf);
      if (!target) {
        // Rust relocation ignores a missing target leaf and only focuses the existing tab.
      } else if (target.tabIds.length === 0) {
        frame.moveTab(existing.id, target.id);
      }
    } else if (placement === "appendToStage" && !singlePane) {
      const inActiveStage = currentStage
        ? collectLeaves(currentStage.root).some((leaf) => leaf.tabIds.includes(existing.id))
        : false;
      if (!inActiveStage) {
        if (activeEmpty) {
          frame.moveTab(existing.id, activeLeaf);
        } else if (currentStage) {
          const pick = chooseAutoTileSplit(
            currentStage.root,
            activeLeaf,
            frame.getFrameLaneSize(),
            frame.leafMinSize,
          );
          if (frame.splitLeaf(pick.leafId, pick.axis, undefined, key, "second", undefined, 0.5, true)) {
            frame.moveTab(existing.id, frame.getFocusedLeafId());
          }
        } else if (frame.splitEmptyLeaf(activeLeaf, "horizontal")) {
          frame.moveTab(existing.id, frame.getFocusedLeafId());
        }
      }
    }
    frame.activatePanel(existing.id);
    frame.closeMainPage();
    return true;
  }

  // No ResourceKey/merge match: every placement creates a new tab instance.
  const openInto = (leafId: string) => {
    const panel = frame.openPanel(kind, key, leafId, resource);
    frame.closeMainPage();
    return Boolean(panel);
  };

  if (typeof placement === "object") {
    const target = stages.flatMap((stage) => collectLeaves(stage.root))
      .find((leaf) => leaf.id === placement.leaf);
    if (target) return openInto(target.id);
    return !!frame.openStagePanel(kind, key, resource);
  }

  switch (placement) {
    case "activePane":
    case "reuseOrActive":
      return openInto(activeLeaf);
    case "newStage":
      return !!frame.openStagePanel(kind, key, resource);
    case "splitRight":
      return splitRight();
    case "splitDown":
      return splitDown();
    case "appendToStage":
      if (singlePane) return !!frame.openStagePanel(kind, key, resource);
      if (activeEmpty) return openInto(activeLeaf);
      return appendAutoTile();
    case "companion": {
      if (singlePane) return openInto(activeLeaf);
      if (!currentStage) return openInto(activeLeaf);
      const leaves = collectLeaves(currentStage.root);
      if (leaves.length <= 1) {
        if (!frame.splitLeaf(activeLeaf, "horizontal", kind, key, "second", resource, 0.44)) return false;
        frame.closeMainPage();
        return true;
      }
      if (leaves.length > 2) return openInto(activeLeaf);
      const other = leaves.find((leaf) => leaf.id !== activeLeaf);
      if (!other) return openInto(activeLeaf);
      const otherPanelId = other.activeTabId ?? other.tabIds[0] ?? null;
      const otherPanel = otherPanelId ? frame.getPanelById(otherPanelId) : null;
      const otherSpec = otherPanel ? getPanelSpec(otherPanel.kind) : null;
      const replaceable = other.tabIds.length === 0 || Boolean(otherSpec?.primaryCandidate);
      if (!replaceable) return openInto(activeLeaf);
      if (other.tabIds.length > 0) {
        frame.promoteLeafItemsToStages(currentStage.id, other.id);
      }
      return openInto(other.id);
    }
    default:
      return false;
  }
}

export async function executeHostAction(action: HostAction, source?: string): Promise<boolean> {
  switch (action.type) {
    case "OpenPanel": return open(action);
    case "InvokeAddMenu": {
      const placement = action.placement ?? "activePane";
      const rustEntry = frame.readRustAddMenuEntries().find(
        (item) => item.panelKind === action.kind && item.id === action.id,
      );
      if (rustEntry) {
        if (rustEntry.disabled) return false;
        const placementName = typeof placement === "string" ? placement : "activePane";
        frame.invokeRustAddMenuEntry(rustEntry.panelKind, rustEntry.id, placementName);
        return true;
      }
      const entry = getMenuContribution(action.kind, action.id);
      if (!entry || entry.disabled) return false;
      return entry.invoke ? entry.invoke(getHostContext(), placement) :
        dispatch({ type: "OpenPanel", kind: entry.panelKind, placement }, source);
    }
    case "SendToPanel": {
      const panel = resolve(action.resource);
      if (!panel || isPluginBlocked(panel.pluginId)) return false;
      const handler = getPanelContribution(panel.kind)?.handleAction;
      if (handler) {
        const ctx = frame.createPanelRenderContext(() => frame.getPanelById(panel.id) ?? panel);
        return handler(ctx, action.action, action.payload);
      }
      if (panel.nativeChrome) {
        frame.sendToRustPanel(panel.id, action.action, action.payload);
        return true;
      }
      return false;
    }
    case "FocusPanel": case "ContentFocus": case "ClosePanel": case "CloseOtherPanels":
    case "RestoreTucked": case "BeginTabDrag": {
      if (action.type === "ClosePanel" && action.resource.startsWith("morino.settings:")) {
        frame.closeMainPage();
        return true;
      }
      const panel = resolve(action.resource);
      if (!panel) return false;
      if (action.type === "ClosePanel") return requestClosePanel(panel.id);
      if (action.type === "CloseOtherPanels") return requestCloseOtherPanels(panel.id);
      if (action.type === "RestoreTucked") return frame.executeLayoutAction({ ...action, resource: panel.id });
      if (action.type === "BeginTabDrag") {
        if (getPanelSpec(panel.kind)?.dragPolicy === "fixed") return false;
        const leaf = frame.getLeafForPanel(panel.id);
        if (!leaf) return false;
        startTabDrag(panel.id, leaf.id);
        return true;
      }
      if (action.type === "ContentFocus" && !canFocusContent(panel.id)) return false;
      frame.activatePanel(panel.id);
      return true;
    }
    case "RetirePanel": case "RetirePanels": {
      const keys = action.type === "RetirePanel" ? [action.resource] : action.resources;
      const ids = new Set(keys.flatMap(key => { const panel = resolve(key); return panel ? [panel.id] : []; }));
      cancelRetiredClose([...ids]);
      let changed = false;
      for (const id of ids) changed = frame.retirePanel(id) || changed;
      return changed;
    }
    case "SplitLeaf":
      return frame.splitEmptyLeaf(action.leaf, action.axis);
    case "CloseLeaf": return requestCloseLeaf(action.leaf);
    case "FocusLeaf":
      if (!findLeaf(frame.getTilingRoot(), action.leaf)) return false;
      frame.focusLeaf(action.leaf);
      return true;
    case "CombineIntoSplit": {
      const from = resolve(action.source), to = resolve(action.target);
      if (!from || !to || getPanelSpec(from.kind)?.dragPolicy === "fixed") return false;
      return frame.executeLayoutAction({ ...action, source: from.id, target: to.id });
    }
    case "ToggleMaximizeLeaf": case "ActivateStage": case "FocusStageLeaf":
    case "DetachLeafToStage": case "DetachLeafToStageNear": case "ReorderStages":
    case "SwapStageLeaves": case "ReorderSplitLeaf": case "ResizeSplit": case "ResetSplit":
    case "FlipSplitAxis": case "SwapSplitChildren": case "EqualizeSplits":
      return frame.executeLayoutAction(action);
    case "UpdateTabDrag": return updateTabDragPointer(action.point);
    case "FinishTabDrag": return commitTabDrop();
    case "CancelTabDrag": cancelTabDrag(); return true;
    case "ShowDrawer": case "CloseDrawer": case "FinishCloseDrawer": case "ResizeDrawer":
    case "ShowToast": case "RequestModal": return executeFeedbackAction(action);
    case "ToggleMaximizeSelf": case "CloseSelf": {
      const page = frame.getMainPageId();
      if (action.type === "CloseSelf" && page && (!source || source === `main:${page}`)) {
        frame.closeMainPage();
        return true;
      }
      const panel = source ? resolve(source) : frame.activePanel();
      if (!panel) return false;
      if (action.type === "CloseSelf") return dispatch({ type: "ClosePanel", resource: panel.id }, source);
      const leaf = frame.getLeafForPanel(panel.id);
      return !!leaf && dispatch({ type: "ToggleMaximizeLeaf", leaf: leaf.id }, source);
    }
    case "SwitchWorkspace":
      if (!selectWorkspace(action.workspaceKey)) return false;
      if (isDrawerOpen() && isDrawerOverlay()) await dispatch({ type: "CloseDrawer" });
      if (isSidebarOpen() && isSidebarOverlay()) {
        await dispatch({ type: "SetSidebarOpen", open: false });
      }
      return true;
    case "RequestReconnect": return refreshWorkspaces();
    default: return action satisfies never;
  }
}
