import type { PanelInstance } from "@morino/sdk";
import type { HostSummary, ProjectSummary, WorkspaceBridgeSnapshot, WorkspaceSummary } from "morino-client/native";

export type SidebarActivity = "normal" | "done" | "running" | "error";
export type SidebarTone = "idle" | "running" | "done" | "warning" | "error";

export interface SidebarStatusRollup {
  activity: SidebarActivity;
  rank: number;
  tone: SidebarTone;
  waiting: boolean;
  unread: boolean;
  attention: boolean;
}

export interface SearchResult {
  kind: "workspace" | "panel";
  id: string;
  title: string;
  subtitle: string;
  workspaceKey: string | null;
  panelId: string | null;
}

export interface ActivityGroup {
  activity: SidebarActivity;
  labelKey: string;
  rows: WorkspaceSummary[];
}

export interface WorkspaceMetadata {
  branch: string | null;
  worktree: string | null;
  linkedWorktree: boolean;
  archived: boolean;
  waiting: boolean;
  unread: boolean;
  attention: boolean;
}

export function workspaceMetadata(ws: WorkspaceSummary): WorkspaceMetadata {
  const extra = ws as WorkspaceSummary & {
    branch?: string | null;
    worktree?: string | null;
    linkedWorktree?: boolean;
    archived?: boolean;
    waiting?: boolean;
    unread?: boolean;
    attention?: boolean;
  };
  return {
    branch: extra.branch ?? null,
    worktree: extra.worktree ?? null,
    linkedWorktree: extra.linkedWorktree === true,
    archived: extra.archived === true,
    waiting: extra.waiting === true,
    unread: extra.unread === true,
    attention: extra.attention === true,
  };
}

/** Rust `activity.rs` precedence: Normal < Done < Running < Error. */
export function rollupWorkspaceStatus(ws: WorkspaceSummary): SidebarStatusRollup {
  const meta = workspaceMetadata(ws);
  const rawLight = (ws as WorkspaceSummary & { statusLight?: string }).statusLight;
  if (rawLight === "error") {
    return { activity: "error", rank: 3, tone: "error", ...meta };
  }
  if (rawLight === "running") {
    return { activity: "running", rank: 2, tone: "running", ...meta };
  }
  if (rawLight === "done") {
    return { activity: "done", rank: 1, tone: "done", ...meta };
  }
  if (rawLight === "normal") {
    return { activity: "normal", rank: 0, tone: "idle", ...meta };
  }
  if (ws.activity === "error") {
    return { activity: "error", rank: 3, tone: "error", ...meta };
  }
  if (meta.waiting || ws.activity === "active" || ws.activity === "attention" || meta.attention) {
    return {
      activity: "running",
      rank: 2,
      tone: "running",
      ...meta,
    };
  }
  if (ws.activity === "completed" || meta.unread) {
    return { activity: "done", rank: 1, tone: "done", ...meta };
  }
  return { activity: "normal", rank: 0, tone: "idle", ...meta };
}

export function projectAll(snapshot: WorkspaceBridgeSnapshot): ProjectSummary[] {
  const active = snapshot.projects ?? [];
  const archived = snapshot.archivedProjects ?? [];
  const seen = new Set<string>();
  const all: ProjectSummary[] = [];
  for (const project of [...active, ...archived]) {
    if (seen.has(project.id)) continue;
    seen.add(project.id);
    all.push(project);
  }
  return all;
}

export function projectPath(project: ProjectSummary): string {
  const index = project.id.indexOf("::");
  return index >= 0 ? project.id.slice(index + 2) : project.id;
}

export function workspaceMatches(
  ws: WorkspaceSummary,
  query: string,
  snapshot?: WorkspaceBridgeSnapshot,
): boolean {
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  const meta = workspaceMetadata(ws);
  const hostName = snapshot ? workspaceHostLabel(snapshot, ws) : (ws.hostLabel ?? "");
  const haystack = [
    ws.title,
    ws.projectTitle,
    ws.rootPath,
    hostName,
    ws.hostLabel ?? "",
    meta.branch ?? "",
    meta.worktree ? meta.worktree.split(/[\\/]/).pop() ?? meta.worktree : "",
  ].join("\n").toLowerCase();
  return haystack.includes(needle);
}

export function projectMatches(snapshot: WorkspaceBridgeSnapshot, project: ProjectSummary, query: string): boolean {
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  if (project.title.toLowerCase().includes(needle)) return true;
  return (snapshot.workspaces ?? []).some(
    (ws) => ws.projectId === project.id && workspaceMatches(ws, query, snapshot),
  );
}

export function filterProjects(
  snapshot: WorkspaceBridgeSnapshot,
  hostFilter: string | null,
  query: string,
): ProjectSummary[] {
  return projectAll(snapshot).filter((project) => {
    if (hostFilter && project.hostKey !== hostFilter) return false;
    if (!projectMatches(snapshot, project, query)) return false;
    if (project.archived) {
      return (snapshot.workspaces ?? []).some((ws) => ws.projectId === project.id && !workspaceMetadata(ws).archived);
    }
    return true;
  });
}

export function workspacesForProject(
  snapshot: WorkspaceBridgeSnapshot,
  projectId: string,
  hostFilter: string | null,
  query: string,
  order: readonly string[] = [],
): WorkspaceSummary[] {
  const rows = (snapshot.workspaces ?? []).filter((ws) =>
    ws.projectId === projectId &&
    (!hostFilter || ws.hostKey === hostFilter) &&
    workspaceMatches(ws, query, snapshot),
  );
  if (order.length === 0) return rows;
  const rank = new Map(order.map((key, index) => [key, index]));
  return rows.slice().sort((a, b) => {
    const ra = rank.get(a.key) ?? Number.MAX_SAFE_INTEGER;
    const rb = rank.get(b.key) ?? Number.MAX_SAFE_INTEGER;
    return ra - rb;
  });
}

export function activityRows(
  snapshot: WorkspaceBridgeSnapshot,
  hostFilter: string | null,
  query: string,
  projectOrder: readonly string[] = [],
  workspaceOrder: Record<string, readonly string[]> = {},
): WorkspaceSummary[] {
  const projectRank = new Map(projectOrder.map((id, index) => [id, index]));
  const rows = (snapshot.workspaces ?? []).filter((ws) => {
    if (hostFilter && ws.hostKey !== hostFilter) return false;
    const meta = workspaceMetadata(ws);
    if (meta.archived) return false;
    if (!workspaceMatches(ws, query, snapshot)) return false;
    const project = projectAll(snapshot).find((entry) => entry.id === ws.projectId);
    return !project?.archived;
  });
  return rows.slice().sort((a, b) => {
    const ra = rollupWorkspaceStatus(a).rank;
    const rb = rollupWorkspaceStatus(b).rank;
    if (ra !== rb) return rb - ra;
    const pa = projectRank.get(a.projectId) ?? Number.MAX_SAFE_INTEGER;
    const pb = projectRank.get(b.projectId) ?? Number.MAX_SAFE_INTEGER;
    if (pa !== pb) return pa - pb;
    const wa = (workspaceOrder[a.projectId] ?? []).indexOf(a.key);
    const wb = (workspaceOrder[b.projectId] ?? []).indexOf(b.key);
    const aa = wa < 0 ? Number.MAX_SAFE_INTEGER : wa;
    const bb = wb < 0 ? Number.MAX_SAFE_INTEGER : wb;
    if (aa !== bb) return aa - bb;
    return a.title.localeCompare(b.title);
  });
}

export function activityGroups(
  snapshot: WorkspaceBridgeSnapshot,
  hostFilter: string | null,
  query: string,
  projectOrder: readonly string[] = [],
  workspaceOrder: Record<string, readonly string[]> = {},
): ActivityGroup[] {
  const rows = activityRows(snapshot, hostFilter, query, projectOrder, workspaceOrder);
  const groups: ActivityGroup[] = [
    { activity: "error", labelKey: "navigator-status-error", rows: [] },
    { activity: "running", labelKey: "navigator-status-running", rows: [] },
    { activity: "done", labelKey: "navigator-status-done", rows: [] },
    { activity: "normal", labelKey: "navigator-status-normal", rows: [] },
  ];
  for (const row of rows) {
    const group = groups.find((entry) => entry.activity === rollupWorkspaceStatus(row).activity);
    group?.rows.push(row);
  }
  return groups.filter((group) => group.rows.length > 0);
}

export function searchSidebarResults(
  snapshot: WorkspaceBridgeSnapshot,
  query: string,
  panels: readonly PanelInstance[],
): { workspaces: WorkspaceSummary[]; panels: SearchResult[] } {
  const needle = query.trim().toLowerCase();
  const workspaces = (snapshot.workspaces ?? []).filter((ws) => workspaceMatches(ws, needle, snapshot));
  const panelResults: SearchResult[] = [];
  if (needle) {
    for (const panel of panels) {
      const title = panel.title.toLowerCase();
      const key = panel.resourceKey.toLowerCase();
      if (!title.includes(needle) && !key.includes(needle)) continue;
      panelResults.push({
        kind: "panel",
        id: panel.id,
        title: panel.title,
        subtitle: panel.kind,
        workspaceKey: panel.workspaceKey ?? null,
        panelId: panel.id,
      });
    }
  }
  return { workspaces, panels: panelResults };
}

export function flattenSearchResults(
  snapshot: WorkspaceBridgeSnapshot,
  query: string,
  panels: readonly PanelInstance[],
): SearchResult[] {
  const results = searchSidebarResults(snapshot, query, panels);
  return [
    ...results.workspaces.map((ws) => ({
      kind: "workspace" as const,
      id: ws.key,
      title: ws.title,
      subtitle: ws.projectTitle,
      workspaceKey: ws.key,
      panelId: null,
    })),
    ...results.panels,
  ];
}

export function hostForKey(snapshot: WorkspaceBridgeSnapshot, hostKey: string): HostSummary | null {
  return (snapshot.hosts ?? []).find((host) => host.key === hostKey) ?? null;
}

export function workspaceHostLabel(snapshot: WorkspaceBridgeSnapshot, ws: WorkspaceSummary): string {
  const host = hostForKey(snapshot, ws.hostKey);
  return host?.hostname?.trim() || ws.hostLabel?.trim() || host?.label?.trim() || "";
}

export function isHostConnected(snapshot: WorkspaceBridgeSnapshot, hostKey: string): boolean {
  const hosts = snapshot.hosts ?? [];
  if (hosts.length === 0) return snapshot.connected;
  return hosts.find((host) => host.key === hostKey)?.connected ?? false;
}

export function isLocalHost(snapshot: WorkspaceBridgeSnapshot, hostKey: string): boolean {
  const hosts = snapshot.hosts ?? [];
  if (hosts.length === 0) return true;
  const host = hosts.find((entry) => entry.key === hostKey);
  if (!host) return false;
  return host.isLocal || host.endpointKind === "local";
}

export function reorderKeys(keys: readonly string[], moving: string, target: string, after: boolean): string[] {
  if (moving === target || !keys.includes(moving) || !keys.includes(target)) return [...keys];
  const rest = keys.filter((key) => key !== moving);
  const targetIndex = rest.indexOf(target);
  if (targetIndex < 0) return [...keys];
  const insert = targetIndex + (after ? 1 : 0);
  return [...rest.slice(0, insert), moving, ...rest.slice(insert)];
}
