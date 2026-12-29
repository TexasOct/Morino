import type {
  DrawerRenderContext,
  HostContext,
  PanelRenderContext,
} from "@morino/sdk";
import { signal } from "nsh";
import {
  emptyGitSnapshot,
  type GitActionPayload,
  type GitBridgeAdapter,
  type GitPanePatch,
  type GitSnapshotDto,
} from "../../views/state/types";

export const TEST_WS_KEY = JSON.stringify({
  backend: "local",
  workspace: "00000000-0000-0000-0000-000000000001",
});

// Only shared framework keys remain in the host mock; Git copy lives in `plugins/git/views/locales/`.
const FRAMEWORK_COPY: Record<string, string> = {
  "workspace-resize-pane": "Resize pane",
  "workspace-close-tab": "Close",
  "workspace-zoom-in": "Maximize",
  "workspace-zoom-out": "Restore",
  "navigator-host-connecting": "Connecting…",
  "navigator-host-reconnecting": "Reconnecting…",
  "shell-not-connected": "Disconnected",
};

export interface MockGitController {
  adapter: GitBridgeAdapter;
  actions: GitActionPayload[];
  patches: GitPanePatch[];
  demands: string[];
  setSnapshot(next: GitSnapshotDto): void;
  updateSnapshot(fn: (draft: GitSnapshotDto) => void): void;
}

export function createMockGit(initial?: Partial<GitSnapshotDto>): MockGitController {
  const rev = signal(1);
  let state: GitSnapshotDto = { ...emptyGitSnapshot(), ...initial };
  const actions: GitActionPayload[] = [];
  const patches: GitPanePatch[] = [];
  const demands: string[] = [];

  const applyPatch = (patch: GitPanePatch) => {
    const p = state.pane;
    if (patch.view !== undefined) p.view = patch.view;
    if (patch.selected !== undefined) p.selected = patch.selected;
    if (patch.topologyBranch !== undefined) p.topologyBranch = patch.topologyBranch;
    if (patch.graphFilter !== undefined) p.graphFilter = patch.graphFilter;
    if (patch.topologyRailRatio !== undefined) p.topologyRailRatio = patch.topologyRailRatio;
    if (patch.historyFile !== undefined) p.historyFile = patch.historyFile;
    if (patch.worktreeFile !== undefined) p.worktreeFile = patch.worktreeFile;
    if (patch.previewOpen !== undefined) p.previewOpen = patch.previewOpen;
    if (patch.worktreeClosed !== undefined) p.worktreeClosed = patch.worktreeClosed;
    if (patch.previewMaximized !== undefined) p.previewMaximized = patch.previewMaximized;
    if (patch.diffSplit !== undefined) p.diffSplit = patch.diffSplit;
    if (patch.diffWrap !== undefined) p.diffWrap = patch.diffWrap;
    if (patch.ignoreWhitespace !== undefined) p.ignoreWhitespace = patch.ignoreWhitespace;
    if (patch.diffHeight !== undefined) p.diffHeight = patch.diffHeight;
    if (patch.branchRailCollapsed !== undefined) p.branchRailCollapsed = patch.branchRailCollapsed;
    if (patch.inspectorOpen !== undefined) p.inspectorOpen = patch.inspectorOpen;
    if (patch.inspectorCollapsed !== undefined) p.inspectorCollapsed = patch.inspectorCollapsed;
    if (patch.branchRailWidth !== undefined) p.branchRailWidth = patch.branchRailWidth;
    if (patch.inspectorWidth !== undefined) p.inspectorWidth = patch.inspectorWidth;
    if (patch.detailsHeight !== undefined) p.detailsHeight = patch.detailsHeight;
    if (patch.toggleFoldPath) {
      const idx = p.foldedPaths.indexOf(patch.toggleFoldPath);
      if (idx >= 0) p.foldedPaths.splice(idx, 1);
      else p.foldedPaths.push(patch.toggleFoldPath);
    }
    if (patch.clearFoldedPaths) {
      p.foldedPaths = [];
    }
    if (patch.setFoldedPaths) {
      p.foldedPaths = [...patch.setFoldedPaths];
    }
    if (patch.clearStaleHistoryForSelected && p.selected && p.historyFile) {
      if (p.historyFile.target.commit.oid !== p.selected.commit.oid) {
        p.historyFile = null;
      }
    }
    rev.update((n) => n + 1);
  };

  const adapter: GitBridgeAdapter = {
    subscribe: () => rev(),
    acquireDemand: (token) => {
      demands.push(token);
      return true;
    },
    releaseDemand: (token) => {
      const idx = demands.indexOf(token);
      if (idx >= 0) demands.splice(idx, 1);
      return true;
    },
    snapshotJson: () => JSON.stringify(state),
    submitActionJson: (_ws, raw) => {
      const payload = JSON.parse(raw) as GitActionPayload;
      actions.push(payload);
      return JSON.stringify({ ok: true, error: null, requestKind: "background" });
    },
    updatePaneJson: (_ws, raw) => {
      const patch = JSON.parse(raw) as GitPanePatch;
      patches.push(patch);
      applyPatch(patch);
      return true;
    },
    prepareOpenTile: (wsKey) =>
      JSON.stringify({
        ok: true,
        filterCleared: false,
        resourceKey: `git:${wsKey}`,
        errorKey: null,
      }),
    seedWorktreeDefault: (root, branch) =>
      JSON.stringify({
        path: `${root}-${branch || "wt"}`,
        branch: branch || "project-wt",
      }),
    parsePatchJson: () => JSON.stringify({ rows: [], limited: false }),
  };

  return {
    adapter,
    actions,
    patches,
    demands,
    setSnapshot(next) {
      state = next;
      rev.update((n) => n + 1);
    },
    updateSnapshot(fn) {
      const clone = JSON.parse(JSON.stringify(state)) as GitSnapshotDto;
      fn(clone);
      state = clone;
      rev.update((n) => n + 1);
    },
  };
}

export function createMockHost(dispatched?: unknown[]): HostContext {
  const storage = new Map<string, unknown>();
  return {
    workspace: {
      snapshot: () => ({
        connected: true,
        linkPhase: "connected",
        status: "ready",
        serverHostname: "local",
        selectedWorkspaceKey: TEST_WS_KEY,
        error: null,
        hosts: [],
        projects: [],
        workspaces: [],
      }),
      active: () => null,
      select: async () => true,
      refresh: async () => true,
    },
    daemon: {
      connected: () => true,
      linkPhase: () => "connected",
      copyText: () => {},
    },
    surface: {
      snapshot: () => ({
        panels: [],
        activePanelId: "git-1",
        activeStageId: "stage-1",
        focusedLeafId: "leaf-1",
        stages: [],
        maximizedLeafId: null,
        mainPageId: null,
        drawerId: "git-drawer",
      }),
      openPanel: () => {},
      openOrFocusPanel: () => {},
      activatePanel: () => {},
      closePanel: () => {},
      openDrawer: () => {},
    },
    commands: {
      execute: async () => {},
      intercept: () => () => {},
      list: () => [],
    },
    actions: {
      dispatch: async (action) => {
        dispatched?.push(action);
        return true;
      },
      register: () => () => {},
    },
    storage: {
      get: <T,>(k: string) => (storage.has(k) ? (storage.get(k) as T) : null),
      set: (k, v) => {
        storage.set(k, v);
      },
      remove: (k) => {
        storage.delete(k);
      },
    },
    i18n: {
      locale: () => "en-US",
      tr: (k) => FRAMEWORK_COPY[k] ?? k,
      trArgs: (k, args) => {
        let s = FRAMEWORK_COPY[k] ?? k;
        for (const [name, value] of Object.entries(args)) {
          s = s.replace(`{${name}}`, String(value));
        }
        return s;
      },
    },
    events: {
      emit: () => {},
      on: () => () => {},
    },
    dialog: {
      confirm: async () => true,
    },
    settings: {
      category: () => "appearance",
      setCategory: () => {},
    },
    addMenu: {
      render: (options) => options.trigger,
    },
  };
}

function sampleWorkspaceSummary() {
  return {
    key: TEST_WS_KEY,
    hostKey: "local",
    projectId: "proj-1",
    title: "Octarium",
    projectTitle: "Octarium",
    rootPath: "/repo",
    activity: "idle",
    hostLabel: "local",
    selected: true,
    waiting: false,
    unread: false,
    attention: false,
    archived: false,
    branch: "main",
    worktree: "/repo",
    linkedWorktree: false,
    statusLight: "normal",
  };
}

export function createMockDrawerCtx(host: HostContext): DrawerRenderContext {
  return {
    host,
    workspace: () => sampleWorkspaceSummary(),
    openPanel: () => {},
  };
}

export function createMockPanelCtx(host: HostContext): PanelRenderContext {
  return {
    host,
    instance: () => ({
      id: "git-1",
      pluginId: "git",
      kind: "git",
      resourceKey: `git:${TEST_WS_KEY}`,
      title: "Git",
      icon: "git",
      workspaceKey: TEST_WS_KEY,
      mountMode: "inline",
      dirty: false,
      status: "idle",
    }),
    dispatch: (action) => host.actions.dispatch(action),
    active: () => true,
    workspace: () => sampleWorkspaceSummary(),
    invoke: () => ({ ok: true, dataJson: "{}", error: null }),
    setTitle: () => {},
    setDirty: () => {},
  };
}

export function sampleRepository() {
  return {
    commonDirectory: "/repo/.git",
    gitDirectory: "/repo/.git",
    worktreeRoot: "/repo",
    workspaceRoot: "/repo",
  };
}

export function sampleTarget(oid: string, subject: string) {
  return {
    service: { backend: "local", epoch: "1" },
    workspaceKey: TEST_WS_KEY,
    repository: sampleRepository(),
    commit: {
      oid,
      parents: [],
      author: "Ada Lovelace",
      committedAt: 1_700_000_000,
      subject,
    },
    rangeBase: null,
  };
}
