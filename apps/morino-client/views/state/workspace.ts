import { computed, signal } from "nsh";
import {
  type Accessor,
  MorinoRuntime,
  MorinoStorage,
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
  routeSyncSeq: 0,
};

const SIDEBAR_COLLAPSED_KEY = "morino.sidebar.collapsedProjects";

interface StoredCollapsedProjects {
  schema_version: number;
  collapsed?: Record<string, boolean>;
}

function loadCollapsedProjects(): Record<string, boolean> {
  try {
    const raw = MorinoStorage.get(SIDEBAR_COLLAPSED_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Partial<StoredCollapsedProjects>;
    if (parsed.schema_version !== 1 || !parsed.collapsed || typeof parsed.collapsed !== "object") {
      return {};
    }
    const out: Record<string, boolean> = {};
    for (const [id, value] of Object.entries(parsed.collapsed)) {
      if (value === true) out[id] = true;
    }
    return out;
  } catch {
    return {};
  }
}

function saveCollapsedProjects(next: Record<string, boolean>) {
  try {
    const payload: StoredCollapsedProjects = { schema_version: 1, collapsed: next };
    MorinoStorage.set(SIDEBAR_COLLAPSED_KEY, JSON.stringify(payload));
  } catch {
    // Isolated previews without native storage still keep in-memory state.
  }
}

export const selectedHostFilter = signal<string | null>(null);
export const collapsedProjects = signal<Record<string, boolean>>(loadCollapsedProjects());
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
  collapsedProjects.update((prev) => {
    const next = { ...prev, [projectId]: !prev[projectId] };
    saveCollapsedProjects(next);
    return next;
  });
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
