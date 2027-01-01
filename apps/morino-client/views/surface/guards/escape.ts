import { getPendingClose } from "@/surface/close/custody";
import { dismissConfirmation, hasConfirmation } from "@/surface/close/feedback";
import { getTabDragState } from "@/surface/drag/coordinator";
import { getMainPageId } from "@/surface/store";
import { isDialogModalOpen } from "@/surface/guards/occlusion";
import {
  archivesDialogOpen,
  addProjectDialogOpen,
  closeAddProjectDialog,
  closeArchivesDialog,
  closeNotificationCenter,
  closeProjectActionDialog,
  dismissHostManagerViaEscape,
  hostManagerOpen,
  notificationCenterOpen,
  projectActionDialog,
} from "@/state/dialogs";
import {
  getSidebarSearch,
  isDrawerOpen,
  isDrawerOverlay,
  isSidebarOpen,
  isSidebarOverlay,
  isSidebarSearchOpen,
} from "@/state";

export type EscapeResolution =
  | "dismiss-window-close"
  | "dismiss-tab-close"
  | "dismiss-modal"
  | "cancel-drag"
  | "clear-sidebar-search"
  | "close-drawer"
  | "close-sidebar"
  | "close-main-page"
  | "ignored";

/** Single Escape priority list aligned with `frame/arbitration.rs` and shell overlays. */
export function resolveEscape(): EscapeResolution {
  const pending = getPendingClose();
  if (pending?.intent === "window") return "dismiss-window-close";
  if (pending !== null) return "dismiss-tab-close";
  if (
    addProjectDialogOpen() ||
    archivesDialogOpen() ||
    projectActionDialog() !== null ||
    hostManagerOpen() ||
    notificationCenterOpen() ||
    hasConfirmation() ||
    isDialogModalOpen()
  ) {
    return "dismiss-modal";
  }
  if (getTabDragState()) return "cancel-drag";
  if (getSidebarSearch().length > 0 || isSidebarSearchOpen()) return "clear-sidebar-search";
  if (isDrawerOpen() && isDrawerOverlay()) return "close-drawer";
  if (isSidebarOpen() && isSidebarOverlay()) return "close-sidebar";
  if (getMainPageId() !== null) return "close-main-page";
  return "ignored";
}

export function applyEscapeResolution(
  resolution: EscapeResolution,
  actions: {
    cancelClosePanel(): void;
    dismissConfirmation(): void;
    cancelDrag(): void;
    clearSearch(): void;
    closeDrawer(): void;
    closeSidebar(): void;
    closeMainPage(): void;
  },
) {
  switch (resolution) {
    case "dismiss-window-close":
    case "dismiss-tab-close":
      actions.cancelClosePanel();
      return true;
    case "dismiss-modal":
      if (addProjectDialogOpen()) closeAddProjectDialog();
      else if (archivesDialogOpen()) closeArchivesDialog();
      else if (projectActionDialog() !== null) closeProjectActionDialog();
      else if (hostManagerOpen()) dismissHostManagerViaEscape();
      else if (notificationCenterOpen()) closeNotificationCenter();
      else if (hasConfirmation()) actions.dismissConfirmation();
      return true;
    case "cancel-drag":
      actions.cancelDrag();
      return true;
    case "clear-sidebar-search":
      actions.clearSearch();
      return true;
    case "close-drawer":
      actions.closeDrawer();
      return true;
    case "close-sidebar":
      actions.closeSidebar();
      return true;
    case "close-main-page":
      actions.closeMainPage();
      return true;
    default:
      return false;
  }
}
