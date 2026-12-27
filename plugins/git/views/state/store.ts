import type { HostContext } from "@morino/sdk";
import { MorinoGit } from "morino-ui-git/native";
import { cleanup, computed, effect, signal, type Accessor, type Signal } from "nsh";
import {
  emptyGitSnapshot,
  type ActionResultDto,
  type CommitTargetDto,
  type GitActionPayload,
  type GitBridgeAdapter,
  type GitPanePatch,
  type GitSnapshotDto,
  type OpenTileResultDto,
  type PatchDto,
  type SnapshotOptions,
} from "./types";

const liveNativeRev = signal<Accessor<number> | null>(null);
let nativeSubscribeStarted = false;

function readNativeRev(): number {
  if (!nativeSubscribeStarted) {
    nativeSubscribeStarted = true;
    void MorinoGit.subscribe()
      .then((accessor) => {
        liveNativeRev.set(typeof accessor === "function" ? accessor : null);
      })
      .catch(() => liveNativeRev.set(null));
  }
  const accessor = liveNativeRev();
  return accessor ? accessor() : 0;
}

function flushGitBridge() {
  try {
    MorinoGit.flush();
  } catch {
    // Headless mocks or isolated runs may omit the live native module.
  }
}

const defaultAdapter: GitBridgeAdapter = {
  subscribe: readNativeRev,
  acquireDemand: (token) => {
    const ok = MorinoGit.acquireDemand(token);
    flushGitBridge();
    return ok;
  },
  releaseDemand: (token) => {
    const ok = MorinoGit.releaseDemand(token);
    flushGitBridge();
    return ok;
  },
  snapshotJson: (workspaceKey, optionsJson) =>
    MorinoGit.snapshotJson(workspaceKey, optionsJson),
  submitActionJson: (workspaceKey, actionJson) => {
    const res = MorinoGit.submitActionJson(workspaceKey, actionJson);
    flushGitBridge();
    return res;
  },
  updatePaneJson: (workspaceKey, patchJson) => {
    const ok = MorinoGit.updatePaneJson(workspaceKey, patchJson);
    flushGitBridge();
    return ok;
  },
  prepareOpenTile: (workspaceKey, targetJson, sourceResource) => {
    const res = MorinoGit.prepareOpenTile(workspaceKey, targetJson, sourceResource);
    flushGitBridge();
    return res;
  },
  seedWorktreeDefault: (root, branch) =>
    MorinoGit.seedWorktreeDefault(root, branch),
  parsePatchJson: (patch, expanded) =>
    MorinoGit.parsePatchJson(patch, expanded),
};

let activeAdapter: GitBridgeAdapter = defaultAdapter;

/** Injects a mock adapter in isolated TSX view tests. */
export function setGitBridgeAdapter(adapter: GitBridgeAdapter | null) {
  activeAdapter = adapter ?? defaultAdapter;
}

export function getGitBridge(): GitBridgeAdapter {
  return activeAdapter;
}

const localRev = signal(0);
const MAX_PANE_WIDTH_ENTRIES = 32;
const paneWidths = new Map<string, Signal<number>>();

function bumpLocal() {
  localRev.update((n) => n + 1);
}

/** Shared measured pane width per workspace key so header chrome tracks the exact tile width. */
export function getPaneWidthSignal(workspaceKey: string): Signal<number> {
  const existing = paneWidths.get(workspaceKey);
  if (existing) {
    paneWidths.delete(workspaceKey);
    paneWidths.set(workspaceKey, existing);
    return existing;
  }
  if (paneWidths.size >= MAX_PANE_WIDTH_ENTRIES) {
    const oldest = paneWidths.keys().next().value;
    if (oldest !== undefined) paneWidths.delete(oldest);
  }
  const created = signal(0);
  paneWidths.set(workspaceKey, created);
  return created;
}

/** Keeps the live `git_overview` daemon stream warm while a Git surface is mounted. */
export function useGitDemand(token: string) {
  const adapter = getGitBridge();
  adapter.acquireDemand(token);
  cleanup(() => {
    adapter.releaseDemand(token);
  });
}

/** Reads the reactive Git snapshot projected from Rust `morino-ui-git/native`. */
export function useGitSnapshot(
  workspaceKey: () => string | null,
  options?: () => SnapshotOptions,
): Accessor<GitSnapshotDto> {
  return computed(() => {
    const adapter = getGitBridge();
    adapter.subscribe();
    localRev();
    const key = workspaceKey();
    const opts = options ? options() : {};
    const raw = adapter.snapshotJson(key, JSON.stringify(opts));
    try {
      return JSON.parse(raw) as GitSnapshotDto;
    } catch {
      return emptyGitSnapshot();
    }
  });
}

export function submitGitAction(
  workspaceKey: string | null,
  action: GitActionPayload,
  host?: HostContext,
): ActionResultDto {
  const adapter = getGitBridge();
  const raw = adapter.submitActionJson(workspaceKey, JSON.stringify(action));
  let result: ActionResultDto;
  try {
    result = JSON.parse(raw) as ActionResultDto;
  } catch {
    result = { ok: false, error: "Invalid Git action response", requestKind: "background" };
  }
  if (!result.ok && result.error && host) {
    handleActionError(host, result.requestKind, result.error);
  }
  return result;
}

function isLinkFailureText(error: string): boolean {
  const lower = error.toLowerCase();
  return (
    lower.includes("disconnected") ||
    lower.includes("connection") ||
    lower.includes("unavailable") ||
    lower.includes("not connected") ||
    lower.includes("closed") ||
    lower.includes("broken pipe")
  );
}

function handleActionError(host: HostContext, requestKind: string, error: string) {
  const phase = host.daemon.linkPhase();
  if (isLinkFailureText(error) || phase !== "connected") {
    if (requestKind === "background") return;
    void host.workspace.refresh();
    return;
  }
  host.events.emit("toast", { message: error, level: "error" });
}

export function updateGitPane(workspaceKey: string | null, patch: GitPanePatch): boolean {
  const ok = getGitBridge().updatePaneJson(workspaceKey, JSON.stringify(patch));
  if (ok) bumpLocal();
  return ok;
}

export function prepareOpenGitTile(
  workspaceKey: string,
  target: CommitTargetDto | null,
  sourceResource: string | null,
): OpenTileResultDto {
  const raw = getGitBridge().prepareOpenTile(
    workspaceKey,
    target ? JSON.stringify(target) : null,
    sourceResource,
  );
  bumpLocal();
  try {
    return JSON.parse(raw) as OpenTileResultDto;
  } catch {
    return { ok: false, filterCleared: false, resourceKey: null, errorKey: "git-stale" };
  }
}

export function seedWorktreeDefault(root: string, branch: string): { path: string; branch: string } {
  const raw = getGitBridge().seedWorktreeDefault(root, branch);
  try {
    return JSON.parse(raw) as { path: string; branch: string };
  } catch {
    return { path: "", branch: branch || "wt" };
  }
}

export function parsePatch(patch: string, expanded: boolean): PatchDto {
  const raw = getGitBridge().parsePatchJson(patch, expanded);
  try {
    return JSON.parse(raw) as PatchDto;
  } catch {
    return { rows: [], limited: false };
  }
}

/** Reports new non-link errors once without spamming on unrelated reactive ticks. */
export function useGitErrorObserver(host: HostContext, read: () => string | null) {
  let last: string | null = null;
  effect(() => {
    const next = read();
    if (!next) {
      last = null;
      return;
    }
    if (last === next) return;
    last = next;
    if (isLinkFailureText(next)) {
      if (host.daemon.linkPhase() !== "connected") return;
      void host.workspace.refresh();
      return;
    }
    host.events.emit("toast", { message: next, level: "error" });
  });
}

export function sameCommitTarget(
  a: CommitTargetDto | null | undefined,
  b: CommitTargetDto | null | undefined,
): boolean {
  if (!a || !b) return false;
  return (
    a.commit.oid === b.commit.oid &&
    a.rangeBase === b.rangeBase &&
    a.workspaceKey === b.workspaceKey &&
    a.service.backend === b.service.backend &&
    a.service.epoch === b.service.epoch &&
    a.repository.gitDirectory === b.repository.gitDirectory
  );
}

export function shortOid(oid: string | null | undefined): string {
  return oid ? oid.slice(0, 8) : "";
}
