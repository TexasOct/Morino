import type { ShellAction } from "@morino/sdk";
import { colorScheme } from "nsh";
import { MorinoPreferences, MorinoRuntime } from "morino-client/native";
import {
  cancelClosePanel,
  confirmClosePanel,
  finishWindowClose,
  requestWindowClose,
} from "@/surface/close/custody";
import * as app from "@/state";
import { dispatch } from "@/host/actions";
import { isWindowOpen } from "@/host/window";
import { closeArchivesDialog, closeAddProjectDialog, openAddProjectDialog, openArchivesDialog, openHostManagerDialog } from "@/state/dialogs";
import { projectAll } from "@/shell/sidebar/model";

let windowCloseInFlight = false;

export async function executeShellAction(action: ShellAction, source?: string): Promise<boolean> {
  switch (action.type) {
    case "ToggleSidebar":
      app.toggleSidebar();
      return true;
    case "SetSidebarOpen":
      app.setSidebarOpen(action.open);
      return true;
    case "SetNavigatorMode":
      if (action.mode !== "projects" && action.mode !== "activity") return false;
      app.setNavigatorMode(action.mode);
      return true;
    case "SetSidebarSearch":
      app.setSidebarSearch(String(action.query ?? ""));
      return true;
    case "SetHostFilter":
      app.setHostFilter(action.hostKey);
      return true;
    case "ToggleProject":
      if (!projectAll(app.workspace()).some((project) => project.id === action.projectId)) return false;
      app.toggleProject(action.projectId);
      return true;
    case "SetSettingsCategory":
      app.setSettingsCategory(action.category);
      return true;
    case "SetAppearance":
      try {
        await app.setAppearance(action.appearance);
        return true;
      } catch { return false; }
    case "SetThemePreset":
      try {
        await app.setPreset(action.preset as Parameters<typeof app.setPreset>[0]);
        return true;
      } catch { return false; }
    case "SetLocale":
      try {
        await app.setLocale(action.locale);
        return true;
      } catch { return false; }
    case "SetMaterial":
      if (!Number.isFinite(action.intensity)) return false;
      await app.setMaterial(action.enabled, action.intensity);
      return true;
    case "SetFonts": {
      if (!Number.isFinite(action.uiSize) || !Number.isFinite(action.monoSize)) return false;
      const next = await MorinoPreferences.setFonts(action.uiFamily, action.uiSize, action.monoFamily, action.monoSize);
      if (!next) return false;
      app.syncPreferencesSnapshot(next);
      return true;
    }
    case "SetSyntaxThemes": {
      const next = await MorinoPreferences.setSyntaxThemes(action.light, action.dark);
      if (!next) return false;
      app.syncPreferencesSnapshot(next);
      return true;
    }
    case "ToggleQuickAppearance":
      return dispatch({
        type: "SetAppearance",
        appearance: colorScheme() === "dark" ? "light" : "dark",
      }, source);
    case "RequestAddProject":
      openAddProjectDialog();
      return true;
    case "RequestArchives":
      openArchivesDialog();
      return true;
    case "RequestManageHosts":
      openHostManagerDialog();
      return true;
    case "CreateWorkspace": {
      const title = action.title.trim();
      if (!title) return false;
      if (!projectAll(app.workspace()).some((project) => project.id === action.projectId)) return false;
      return await MorinoRuntime.createWorkspace(
        action.projectId,
        title,
        action.worktreeBase ?? null,
        action.placeholderName === true,
      );
    }
    case "RenameProject":
      if (!action.title.trim()) return false;
      return await MorinoRuntime.renameProject(action.projectId, action.title.trim());
    case "RenameWorkspace":
      if (!action.title.trim()) return false;
      return await MorinoRuntime.renameWorkspace(action.workspaceKey, action.title.trim());
    case "ArchiveWorkspace":
      return await MorinoRuntime.archiveWorkspace(action.workspaceKey, true);
    case "RestoreWorkspace": {
      const ok = await MorinoRuntime.archiveWorkspace(action.workspaceKey, false);
      if (ok) MorinoRuntime.refreshArchives();
      return ok;
    }
    case "RemoveProject":
      return MorinoRuntime.removeProject(action.projectId);
    case "ConfirmWindowClose":
      if (action.choice === "keepOpen") cancelClosePanel();
      else confirmClosePanel(action.choice ?? "save");
      return true;
    case "CancelWindowClose":
      cancelClosePanel();
      return true;
    case "FinishWindowClose":
      return finishWindowClose(action.kind);
    case "RequestWindowClose": {
      if (!isWindowOpen() || windowCloseInFlight) return false;
      windowCloseInFlight = true;
      try {
        if (!await requestWindowClose(action.kind)) return false;
        if (!isWindowOpen()) return false;
        return dispatch({ type: "FinishWindowClose", kind: action.kind }, source);
      } finally {
        windowCloseInFlight = false;
      }
    }
    default:
      return action satisfies never;
  }
}
