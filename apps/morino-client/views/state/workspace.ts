import { computed, signal } from "nsh";
import {
  type Accessor,
  MorinoRuntime,
  type RuntimeInfo,
  type WorkspaceBridgeSnapshot,
} from "morino-client/native";
import { dispatch } from "@/host/actions";
import { selectFrontend } from "@/state/registry";
import { animateDisclosure } from "@/surface/motion";
import { closeMainPage } from "@/surface/store";

const DEFAULT_WORKSPACE: WorkspaceBridgeSnapshot = {
  connected: false,
  linkPhase: "connecting",
  status: "connecting",
  serverHostname: null,
  selectedWorkspaceKey: null,
  error: null,
  hosts: [],
  projects: [],
  workspaces: [],
  archivedProjects: [],
  archivedWorkspaces: [],
  archiveLoading: false,
  archiveError: null,
  archiveChips: [],
  archiveEntries: [],
};

export const selectedHostFilter = signal<string | null>(null);
export const collapsedProjects = signal<Record<string, boolean>>({});
export const runtimeInfo = signal<RuntimeInfo>(MorinoRuntime.info());
export const workspaceReady = signal(false);
export const workspaceOverride = signal<WorkspaceBridgeSnapshot | null>(null);
let liveWorkspace: Accessor<WorkspaceBridgeSnapshot> | null = null;

type ProjectionSlice = {
  workspaceOverride: typeof workspaceOverride;
  workspaceReady: typeof workspaceReady;
};

function projectionSlice(): ProjectionSlice | null {
  return (selectFrontend((slices) => slices.get("projection")) as ProjectionSlice | undefined) ?? null;
}

export const workspace = computed<WorkspaceBridgeSnapshot>(() => {
  const slice = projectionSlice();
  const override = (slice?.workspaceOverride ?? workspaceOverride)();
  if (override) return override;
  const ready = (slice?.workspaceReady ?? workspaceReady)();
  if (!ready || !liveWorkspace) return DEFAULT_WORKSPACE;
  return liveWorkspace() ?? DEFAULT_WORKSPACE;
});

/** Test seam for projecting a host workspace snapshot without a live daemon. */
export function setWorkspaceSnapshotForTest(snapshot: WorkspaceBridgeSnapshot | null) {
  workspaceOverride.set(snapshot);
}

export function attachLiveWorkspace(accessor: Accessor<WorkspaceBridgeSnapshot> | null) {
  liveWorkspace = accessor;
  workspaceReady.set(accessor !== null);
}

export const activeWorkspace = computed(() => {
  const snap = workspace();
  if (!snap.selectedWorkspaceKey) return null;
  return snap.workspaces.find((ws) => ws.key === snap.selectedWorkspaceKey) ?? null;
});

export const getRuntimeInfo = () => runtimeInfo();
export const getHostFilter = () => selectedHostFilter();

export function setHostFilter(hostKey: string | null) {
  selectedHostFilter.set(hostKey);
}

export const isProjectCollapsed = (projectId: string) =>
  !!collapsedProjects()[projectId];

export function toggleProject(projectId: string) {
  animateDisclosure();
  collapsedProjects.update((prev) => ({
    ...prev,
    [projectId]: !prev[projectId],
  }));
}

export function selectWorkspace(workspaceKey: string) {
  if (workspace().selectedWorkspaceKey === workspaceKey) {
    closeMainPage();
    return true;
  }
  if (!MorinoRuntime.selectWorkspace(workspaceKey)) return false;
  closeMainPage();
  return true;
}

export function refreshWorkspaces() {
  return MorinoRuntime.refreshWorkspaces();
}

export function openPluginTab(kind: string) {
  closeMainPage();
  void dispatch({ type: "OpenPanel", kind });
}
