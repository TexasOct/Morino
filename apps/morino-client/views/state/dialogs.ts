import { signal } from "nsh";

export const addProjectDialogOpen = signal(false);
export const addProjectHostKey = signal<string | null>(null);
export const archivesDialogOpen = signal(false);
export const archiveQuery = signal("");
export const archiveHostFilter = signal<string | null>(null);

export type ProjectActionDialog =
  | { kind: "rename-project"; projectId: string; title: string }
  | { kind: "rename-workspace"; workspaceKey: string; title: string }
  | { kind: "remove-project"; projectId: string; title: string }
  | { kind: "create-workspace"; projectId: string; title: string }
  | null;

export const projectActionDialog = signal<ProjectActionDialog>(null);
export const hostManagerOpen = signal(false);
export const hostPairingHostKey = signal<string | null>(null);
export const notificationCenterOpen = signal(false);
export const notificationCenterClosing = signal(false);
let hostManagerEscapeHandler: (() => boolean) | null = null;

export function registerHostManagerEscapeHandler(handler: (() => boolean) | null) {
  hostManagerEscapeHandler = handler;
}

export function dismissHostManagerViaEscape(): boolean {
  if (!hostManagerOpen()) return false;
  if (hostManagerEscapeHandler) return hostManagerEscapeHandler();
  hostManagerOpen.set(false);
  return true;
}

export function openAddProjectDialog(hostKey?: string | null) {
  addProjectHostKey.set(hostKey ?? null);
  addProjectDialogOpen.set(true);
}

export function closeAddProjectDialog() {
  addProjectDialogOpen.set(false);
  addProjectHostKey.set(null);
}

export function openArchivesDialog() {
  archiveQuery.set("");
  archiveHostFilter.set(null);
  archivesDialogOpen.set(true);
}

export function closeArchivesDialog() {
  archiveQuery.set("");
  archiveHostFilter.set(null);
  archivesDialogOpen.set(false);
}

export function openProjectActionDialog(dialog: NonNullable<ProjectActionDialog>) {
  projectActionDialog.set(dialog);
}

export function closeProjectActionDialog() {
  projectActionDialog.set(null);
}

export function openHostManagerDialog() {
  hostManagerOpen.set(true);
}

export function closeHostManagerDialog() {
  hostManagerOpen.set(false);
}

export function openHostPairingDialog(hostKey: string) {
  hostPairingHostKey.set(hostKey);
}

export function closeHostPairingDialog() {
  hostPairingHostKey.set(null);
}

export function openNotificationCenter() {
  notificationCenterClosing.set(false);
  notificationCenterOpen.set(true);
}

export function closeNotificationCenter() {
  if (!notificationCenterOpen()) return;
  notificationCenterClosing.set(true);
  notificationCenterOpen.set(false);
}

export function finishNotificationCenterClose() {
  notificationCenterClosing.set(false);
}

export function toggleNotificationCenter() {
  if (notificationCenterOpen()) {
    closeNotificationCenter();
  } else {
    openNotificationCenter();
  }
}
