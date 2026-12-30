import { effect, signal } from "nsh";
import { getPendingClose, isCloseCustodyBusy } from "@/surface/close/custody";
import { hasConfirmation } from "@/surface/close/feedback";
import { getMainPageId, isFocusOccludedFor, visiblePanelIds } from "@/surface/store";
import { isWindowForeground, isWindowOpen } from "@/host/window";
import { addProjectDialogOpen, archivesDialogOpen, projectActionDialog } from "@/state/dialogs";
import { isDialogModalOpen } from "@/surface/guards/occlusion";

/** Rust `workspace.rs`: pending close/modal custody disables surface controls. */
export const isSurfaceBlocked = () =>
  getPendingClose() !== null ||
  isCloseCustodyBusy() ||
  hasConfirmation() ||
  addProjectDialogOpen() ||
  archivesDialogOpen() ||
  projectActionDialog() !== null ||
  isDialogModalOpen();

/** Controlled menu open state that auto-closes when blocked without losing OpenState sync. */
export function createGuardedMenuOpen(blocked: () => boolean = isSurfaceBlocked) {
  const open = signal(false);
  effect(() => {
    if (!blocked()) return;
    queueMicrotask(() => {
      if (blocked() && open()) open.set(false);
    });
  });
  return {
    open,
    setOpen: (next: boolean) => open.set(next && !blocked()),
    onOpenChange: (event: { open: boolean }) => open.set(event.open && !blocked()),
    close: () => open.set(false),
  };
}

/** Blocking conditions that also prevent modal-submitted registry actions from running. */
export const isModalActionBlocked = () =>
  getPendingClose() !== null ||
  isCloseCustodyBusy() ||
  hasConfirmation();

/** Rust `focus::boundary` gating: visible, foreground, unoccluded, not blocked. */
export function canFocusContent(resource: string): boolean {
  if (!isWindowOpen() || !isWindowForeground()) return false;
  if (isSurfaceBlocked()) return false;
  if (getMainPageId() !== null) return false;
  if (!visiblePanelIds().has(resource)) return false;
  if (isFocusOccludedFor(resource)) return false;
  return true;
}
