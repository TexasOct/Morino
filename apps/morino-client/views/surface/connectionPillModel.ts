import type { PanelInstance } from "@morino/sdk";
import type { HostSummary, WorkspaceBridgeSnapshot } from "morino-client/native";
import { getPanelSpec } from "@/plugins/registry";

export type ConnectionPillPhase = "connecting" | "reconnecting" | "syncing" | "disconnected";

export type ConnectionPillScope =
  | { kind: "panel"; panel: () => PanelInstance }
  | { kind: "empty-canvas" };

export interface ResolvedPanelHostState {
  hostKey: string | null;
  hostLabel: string | null;
  phase: ConnectionPillPhase | null;
}

/** True when the panel kind declares a daemon backend dependency. */
export function panelRequiresBackend(kind: string): boolean {
  return getPanelSpec(kind)?.requiresBackend === true;
}

/** Extracts the serialized `backend` identifier from a `WorkspaceKey` JSON string. */
export function parseWorkspaceBackendId(
  workspaceKey: string | null | undefined,
): string | null {
  if (!workspaceKey) return null;
  try {
    const parsed = JSON.parse(workspaceKey) as { backend?: unknown };
    return typeof parsed?.backend === "string" && parsed.backend.trim().length > 0
      ? parsed.backend.trim()
      : null;
  } catch {
    return null;
  }
}

/** Maps a host or link phase string to the visible pill phase (`null` when connected). */
export function normalizePillPhase(
  rawPhase: string,
  connected: boolean,
  connecting: boolean,
): ConnectionPillPhase | null {
  switch (rawPhase) {
    case "connected":
      return connected ? null : "disconnected";
    case "syncing":
      return "syncing";
    case "reconnecting":
      return "reconnecting";
    case "connecting":
      return "connecting";
    case "disconnected":
    case "unsupported":
      return "disconnected";
    default:
      if (connected) return null;
      return connecting ? "connecting" : "disconnected";
  }
}

function readHostBackendId(host: HostSummary): string | null {
  const extra = host as HostSummary & { backendId?: string | null };
  return typeof extra.backendId === "string" && extra.backendId.trim().length > 0
    ? extra.backendId.trim()
    : null;
}

function pickDefaultHost(hosts: readonly HostSummary[]): HostSummary | undefined {
  return (
    hosts.find((host) => host.primary) ??
    hosts.find((host) => host.isLocal) ??
    hosts[0]
  );
}

/**
 * Resolves the owning host and connection phase for one panel (or empty-canvas
 * fallback) without letting unrelated offline hosts affect online panels.
 */
export function resolvePanelHostState(
  scope: ConnectionPillScope,
  snap: WorkspaceBridgeSnapshot,
  activeWorkspaceKey: string | null,
  hostFilter: string | null,
): ResolvedPanelHostState {
  const hosts = snap.hosts ?? [];
  const wsKey =
    scope.kind === "panel"
      ? (scope.panel().workspaceKey ?? snap.selectedWorkspaceKey ?? activeWorkspaceKey)
      : (snap.selectedWorkspaceKey ?? activeWorkspaceKey);

  let host: HostSummary | undefined;
  if (hosts.length > 0) {
    if (wsKey) {
      const wsRow = (snap.workspaces ?? []).find((entry) => entry.key === wsKey);
      if (wsRow?.hostKey) {
        host = hosts.find((entry) => entry.key === wsRow.hostKey);
      }
      if (!host) {
        const backendId = parseWorkspaceBackendId(wsKey);
        if (backendId) {
          host = hosts.find((entry) => readHostBackendId(entry) === backendId);
        }
      }
    }
    if (!host && hostFilter) {
      host = hosts.find((entry) => entry.key === hostFilter);
    }
    if (!host) {
      host = pickDefaultHost(hosts);
    }
  }

  if (host) {
    const selectedOfflineMismatch =
      Boolean(wsKey) &&
      wsKey === snap.selectedWorkspaceKey &&
      host.connected &&
      !snap.connected;
    return {
      hostKey: host.key,
      hostLabel: host.hostname || host.label || host.key,
      phase: selectedOfflineMismatch
        ? normalizePillPhase(
            snap.linkPhase,
            snap.connected,
            snap.linkPhase === "connecting",
          )
        : normalizePillPhase(host.phase, host.connected, host.connecting),
    };
  }

  return {
    hostKey: hostFilter,
    hostLabel: snap.serverHostname ?? null,
    phase: normalizePillPhase(
      snap.linkPhase,
      snap.connected,
      snap.linkPhase === "connecting",
    ),
  };
}
