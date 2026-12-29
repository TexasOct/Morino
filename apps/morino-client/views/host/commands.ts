import type { CommandContribution } from "@morino/sdk";
import { effect, keymap, platform } from "nsh";
import { cancelClosePanel } from "@/surface/close/custody";
import { dismissConfirmation, hasConfirmation } from "@/surface/close/feedback";
import { isSurfaceBlocked } from "@/surface/guards/gates";
import { getTabDragState } from "@/surface/drag/coordinator";
import { activePanel, getFocusedLeafId, getMainPageId, getStages } from "@/surface/store";
import { collectLeaves } from "@/surface/model";
import { getPreferences, getSidebarSearch, resolveDrawerToShow, isDrawerOpen, isDrawerOverlay, isSidebarOpen, isSidebarOverlay, setSidebarSearchOpen } from "@/state";
import { dispatch } from "@/host/actions";
import { getHostContext } from "@/host/context";
import { t } from "@/state";
import { resolveEscape, applyEscapeResolution } from "@/surface/guards/escape";

export const shellCommands: CommandContribution[] = [
  { id: "shell.sidebar", get title() { return t("shell-show-sidebar"); }, shortcut: platform.os === "macos" ? "cmd+shift+b" : "ctrl+shift+b", run: () => { void dispatch({ type: "ToggleSidebar" }); } },
  { id: "shell.settings", get title() { return t("settings-title"); }, shortcut: platform.os === "macos" ? "cmd+," : "ctrl+,", run: () => {
    if (getMainPageId() === "settings") void dispatch({ type: "CloseSelf" });
    else void dispatch({ type: "OpenPanel", kind: "settings" });
  } },
  { id: "shell.inspector", get title() { return t("settings-shortcut-inspector"); }, shortcut: platform.os === "macos" ? "cmd+shift+i" : "ctrl+shift+i", run: () => {
    if (isDrawerOpen()) void dispatch({ type: "CloseDrawer" });
    else {
      const drawerId = resolveDrawerToShow();
      if (drawerId) void dispatch({ type: "ShowDrawer", drawerId });
    }
  } },
  { id: "shell.close", get title() { return t("workspace-close-tab"); }, shortcut: "mod+w", run: () => {
    if (getMainPageId()) {
      void dispatch({ type: "CloseSelf" });
      return;
    }
    const panel = activePanel();
    if (panel) {
      void dispatch({ type: "ClosePanel", resource: panel.id });
      return;
    }
    const found = getStages().find((stage) => collectLeaves(stage.root).some((leaf) => leaf.id === getFocusedLeafId()));
    if (found && collectLeaves(found.root).length > 1) {
      void dispatch({ type: "CloseLeaf", leaf: getFocusedLeafId() });
    }
  } },
  { id: "shell.save", get title() { return t("common-save"); }, shortcut: platform.os === "macos" ? "cmd+s" : "ctrl+s", run: () => {
    const panel = activePanel();
    if (panel && !getMainPageId()) void dispatch({ type: "SendToPanel", resource: panel.id, action: "save" });
  } },
  { id: "shell.escape", get title() { return t("common-cancel"); }, shortcut: "escape", run: () => {
    const resolution = resolveEscape();
    applyEscapeResolution(resolution, {
      cancelClosePanel,
      dismissConfirmation,
      cancelDrag: () => void dispatch({ type: "CancelTabDrag" }),
      clearSearch: () => {
        setSidebarSearchOpen(false);
        void dispatch({ type: "SetSidebarSearch", query: "" });
      },
      closeDrawer: () => void dispatch({ type: "CloseDrawer" }),
      closeSidebar: () => void dispatch({ type: "ToggleSidebar" }),
      closeMainPage: () => void dispatch({ type: "CloseSelf" }),
    });
  } },
];

export function runCommand(id: string) {
  return getHostContext().commands.execute(id);
}

export function effectiveShortcut(id: string, fallback?: string) {
  const prefs = getPreferences();
  switch (id) {
    case "shell.settings": return prefs.settingsShortcut ?? fallback;
    case "shell.sidebar": return prefs.sidebarShortcut ?? fallback;
    case "shell.inspector": return prefs.inspectorShortcut ?? fallback;
    case "shell.save": return prefs.saveShortcut ?? fallback;
    default: return fallback;
  }
}

export function bindCommands() {
  effect(() => {
    const bound = new Set<string>();
    const unbind = getHostContext().commands.list().flatMap(({ id, shortcut }) => {
      const stroke = effectiveShortcut(id, shortcut ?? undefined);
      if (!stroke || bound.has(stroke)) return [];
      bound.add(stroke);
      return [keymap.bind(stroke, () => {
        if (!isSurfaceBlocked() || id === "shell.escape") void runCommand(id);
      })];
    });
    return () => { for (const remove of unbind) remove(); };
  });
}
