import { trPlugin, type HostContext, type PanelRenderContext } from "@morino/sdk";
import { signal } from "nsh";
import { renderMockAddMenu } from "./mock-menu";
import {
  emptyDraftSnapshot,
  emptySessionSnapshot,
  emptySubagentSnapshot,
  emptyWorkspaceSessionsSnapshot,
  type DraftEmptySnapshotDto,
  type SessionBridgeCommand,
  type SessionConversationSnapshotDto,
  type SessionReaderHandle,
  type SessionsBridgeAdapter,
  type SessionTranscriptDeltaDto,
  type SubagentHeaderSummaryDto,
  type SubagentPanelSnapshotDto,
  type TranscriptRowDto,
  type VcsSummaryDto,
  type WorkspaceSessionsSnapshotDto,
} from "../../views/state/types";

export const TEST_WS_KEY = JSON.stringify({
  backend: "local",
  workspace: "00000000-0000-0000-0000-000000000001",
});

export const TEST_SESSION_KEY = JSON.stringify({
  workspace: {
    backend: "local",
    workspace: "00000000-0000-0000-0000-000000000001",
  },
  session: "session-1",
});

export const TEST_SUBAGENT_KEY = JSON.stringify({
  session: JSON.parse(TEST_SESSION_KEY),
  selector: {
    kind: "child",
    owner_session_uuid: "owner-1",
    provider_id: "claude",
    run_id: "run-1",
  },
});

export interface MockSessionsController {
  adapter: SessionsBridgeAdapter;
  commands: SessionBridgeCommand[];
  copied: string[];
  hostActions: unknown[];
  lastHostAction: () => string;
  setWorkspace(next: WorkspaceSessionsSnapshotDto): void;
  setSession(next: SessionConversationSnapshotDto): void;
  setHeader(next: VcsSummaryDto | null): void;
  setSubagents(next: SubagentHeaderSummaryDto | null): void;
  setSubagentSnapshot(next: SubagentPanelSnapshotDto): void;
  setDraft(next: DraftEmptySnapshotDto): void;
  setImage(sectionKey: string, uri: string): void;
  setLocale(next: string): void;
  setLinkState(connected: boolean, phase: "connected" | "connecting" | "reconnecting" | "syncing" | "disconnected"): void;
  createHost(): HostContext;
  createPanelContext(): PanelRenderContext;
  createSubagentPanelContext(subagentKeyJson?: string): PanelRenderContext;
}

const COMMON_EN: Record<string, string> = {
  "common-cancel": "Cancel",
  "common-close": "Close",
  "common-save": "Save",
  "settings-title": "Settings",
  "shell-back": "Back",
};

const COMMON_ZH: Record<string, string> = {
  "common-cancel": "取消",
  "common-close": "关闭",
  "common-save": "保存",
  "settings-title": "设置",
  "shell-back": "返回",
};

export function createMockSessions(initialLocale = "en-US"): MockSessionsController {
  const rev = signal(1);
  const localeSig = signal(initialLocale);
  const connectedSig = signal(true);
  const linkPhaseSig = signal<"connected" | "connecting" | "reconnecting" | "syncing" | "disconnected">("connected");
  let ws = emptyWorkspaceSessionsSnapshot();
  let session = emptySessionSnapshot(TEST_SESSION_KEY);
  let header: VcsSummaryDto | null = {
    branch: "main",
    worktree: "feature-tsx",
    linkedWorktree: true,
  };
  let subagents: SubagentHeaderSummaryDto | null = null;
  let subagentPanel = emptySubagentSnapshot(TEST_SUBAGENT_KEY);
  let draft = emptyDraftSnapshot(TEST_WS_KEY);
  const images = new Map<string, string>();
  const commands: SessionBridgeCommand[] = [];
  const copied: string[] = [];
  const hostActions: unknown[] = [];
  const lastHostAction = signal("");
  const activePanelId = signal<string>(TEST_SESSION_KEY);

  const bump = () => rev.update((n) => n + 1);

  const buildDelta = (
    prev: TranscriptRowDto[] | null,
    next: TranscriptRowDto[],
    revNum: number,
  ): SessionTranscriptDeltaDto => {
    if (!prev) {
      return {
        unchanged: false,
        reset: true,
        rev: revNum,
        total: next.length,
        patchStart: 0,
        prependRows: [],
        tailRows: next.slice(),
        patches: [],
      };
    }
    if (prev.length === next.length && prev.every((r, i) => r.id === next[i]!.id)) {
      const patches = [];
      for (let i = 0; i < prev.length; i += 1) {
        if (prev[i] !== next[i]) patches.push({ index: i, row: next[i]! });
      }
      return {
        unchanged: patches.length === 0,
        reset: false,
        rev: revNum,
        total: next.length,
        patchStart: next.length,
        prependRows: [],
        tailRows: [],
        patches,
      };
    }
    if (next.length > prev.length && prev.every((r, i) => r.id === next[i]!.id)) {
      const patches = [];
      for (let i = 0; i < prev.length; i += 1) {
        if (prev[i] !== next[i]) patches.push({ index: i, row: next[i]! });
      }
      return {
        unchanged: false,
        reset: false,
        rev: revNum,
        total: next.length,
        patchStart: prev.length,
        prependRows: [],
        tailRows: next.slice(prev.length),
        patches,
      };
    }
    if (next.length > prev.length && prev.length > 0) {
      const prefix = next.length - prev.length;
      if (prev.every((r, i) => r.id === next[prefix + i]!.id)) {
        const patches = [];
        for (let i = 0; i < prev.length; i += 1) {
          if (prev[i] !== next[prefix + i]) {
            patches.push({ index: prefix + i, row: next[prefix + i]! });
          }
        }
        return {
          unchanged: false,
          reset: false,
          rev: revNum,
          total: next.length,
          patchStart: prev.length,
          prependRows: next.slice(0, prefix),
          tailRows: [],
          patches,
        };
      }
    }
    return {
      unchanged: false,
      reset: true,
      rev: revNum,
      total: next.length,
      patchStart: 0,
      prependRows: [],
      tailRows: next.slice(),
      patches: [],
    };
  };

  let transcriptRev = 1;

  const adapter: SessionsBridgeAdapter = {
    subscribe: () => rev(),
    acquireReadingDemand: () => true,
    releaseReadingDemand: () => true,
    setReadingVisible: () => true,
    workspaceSnapshot: () => ws,
    sessionHeader: () => header,
    sessionSubagents: () => subagents,
    subagentSnapshot: () => subagentPanel,
    openSession: (): SessionReaderHandle => {
      let lastRows: TranscriptRowDto[] | null = null;
      let lastRev = 0;
      return {
        meta: () => ({
          status: session.status,
          statusMessage: session.statusMessage,
          sessionKeyJson: session.sessionKeyJson,
          title: session.title,
          runtimeState: session.runtimeState,
          agentMarkKey: session.agentMarkKey,
          readingNamespace: session.readingNamespace,
          incarnation: session.incarnation,
          publication: session.publication,
          transcriptRev,
          rowCount: session.rows.length,
          vcs: session.vcs,
          history: session.history,
          navigation: session.navigation,
          composer: session.composer,
        }),
        pullTranscriptDelta: () => {
          if (lastRows && lastRev === transcriptRev) {
            return {
              unchanged: true,
              reset: false,
              rev: lastRev,
              total: lastRows.length,
              patchStart: lastRows.length,
              prependRows: [],
              tailRows: [],
              patches: [],
            };
          }
          const delta = buildDelta(lastRows, session.rows, transcriptRev);
          lastRows = session.rows.slice();
          lastRev = transcriptRev;
          return delta;
        },
        rowCount: () => session.rows.length,
        rowAt: (index) => session.rows[index] ?? null,
        dispose: () => {
          lastRows = null;
        },
      };
    },
    draftSnapshot: () => draft,
    imageDataUri: (_key, sectionKey) => images.get(sectionKey) ?? null,
    composerAttachmentDataUri: () => null,
    dispatch: (raw) => {
      const cmd = JSON.parse(raw) as SessionBridgeCommand;
      commands.push(cmd);
      if (cmd.type === "draftSubmit") {
        draft = {
          ...draft,
          resetSeq: draft.resetSeq + 1,
          resetWorkspaceKey: cmd.workspaceKeyJson,
        };
        bump();
      } else if (cmd.type === "renameSession") {
        ws = {
          ...ws,
          sessions: ws.sessions.map((s) =>
            s.sessionKeyJson === cmd.sessionKeyJson ? { ...s, title: cmd.name } : s,
          ),
          renameStatus: {
            sessionKeyJson: cmd.sessionKeyJson,
            pending: false,
            completed: true,
            error: null,
          },
        };
        bump();
      } else if (cmd.type === "clearRenameStatus") {
        ws = { ...ws, renameStatus: null };
        bump();
      }
      return { ok: true, error: null };
    },
  };

  const createHost = (): HostContext => ({
    workspace: {
      snapshot: () => ({
        connected: true,
        linkPhase: "connected",
        status: "observing",
        serverHostname: "test",
        selectedWorkspaceKey: TEST_WS_KEY,
        error: null,
        hosts: [],
        projects: [],
        workspaces: [],
      }),
      active: () => ({
        key: TEST_WS_KEY,
        hostKey: ":primary",
        projectId: "proj-1",
        title: "Alpha",
        projectTitle: "Alpha",
        rootPath: "/repo",
        activity: "active",
        statusLight: "running",
        selected: true,
        hostLabel: "Local",
        waiting: false,
        unread: false,
        attention: false,
        archived: false,
        branch: "main",
        worktree: null,
        linkedWorktree: false,
      }),
      select: async () => true,
      refresh: async () => true,
    },
    daemon: {
      connected: () => connectedSig(),
      linkPhase: () => linkPhaseSig(),
      copyText: (text) => {
        copied.push(text);
        return true;
      },
    },
    surface: {
      snapshot: () => ({
        panels: [],
        activePanelId: activePanelId(),
        activeStageId: "stage-1",
        focusedLeafId: "leaf-1",
        stages: [],
        maximizedLeafId: null,
        mainPageId: null,
        drawerId: null,
      }),
      openPanel: () => {},
      openOrFocusPanel: () => {},
      activatePanel: (id) => activePanelId.set(id),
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
        hostActions.push(action);
        lastHostAction.set(JSON.stringify(action));
        return true;
      },
      register: () => () => {},
    },
    storage: {
      get: () => null,
      set: () => {},
      remove: () => {},
    },
    i18n: {
      locale: () => localeSig(),
      tr: (key) => {
        const locale = localeSig();
        const common = locale.startsWith("zh") ? COMMON_ZH : COMMON_EN;
        if (key in common) return common[key]!;
        return trPlugin(locale, "sessions", key);
      },
      trArgs: (key, args) => trPlugin(localeSig(), "sessions", key, args),
      trPlugin: (pluginId, key, args) => trPlugin(localeSig(), pluginId, key, args),
    },
    events: {
      on: () => () => {},
      emit: () => {},
    },
    dialog: {
      confirm: async () => true,
    },
    settings: {
      category: () => "appearance",
      setCategory: () => {},
    },
    addMenu: {
      render: (options) => renderMockAddMenu(options),
    },
  });

  const createPanelContext = (): PanelRenderContext => ({
    host: createHost(),
    instance: () => ({
      id: `session:${TEST_SESSION_KEY}`,
      resourceKey: `session:${TEST_SESSION_KEY}`,
      kind: "session",
      pluginId: "sessions",
      title: "Hello",
      workspaceKey: TEST_WS_KEY,
      mountMode: "retained",
      dirty: false,
      status: "running",
    }),
    dispatch: async (action) => {
      hostActions.push(action);
      return true;
    },
    active: () => true,
    workspace: () => createHost().workspace.active(),
    invoke: () => ({ ok: true, dataJson: "null", error: null }),
    setTitle: () => {},
    setDirty: () => {},
  });

  const createSubagentPanelContext = (
    subagentKeyJson = TEST_SUBAGENT_KEY,
  ): PanelRenderContext => ({
    host: createHost(),
    instance: () => ({
      id: `subagent:${subagentKeyJson}`,
      resourceKey: `subagent:${subagentKeyJson}`,
      kind: "subagent",
      pluginId: "sessions",
      title: subagentPanel.title || "Subagent",
      workspaceKey: TEST_WS_KEY,
      mountMode: "retained",
      dirty: false,
      status: subagentPanel.state === "running" ? "running" : "idle",
    }),
    dispatch: async (action) => {
      hostActions.push(action);
      lastHostAction.set(JSON.stringify(action));
      return true;
    },
    active: () => true,
    workspace: () => createHost().workspace.active(),
    invoke: () => ({ ok: true, dataJson: "null", error: null }),
    setTitle: () => {},
    setDirty: () => {},
  });

  return {
    adapter,
    commands,
    copied,
    hostActions,
    lastHostAction: () => lastHostAction(),
    setWorkspace: (next) => {
      ws = next;
      bump();
    },
    setSession: (next) => {
      session = next;
      transcriptRev += 1;
      bump();
    },
    setHeader: (next) => {
      header = next;
      bump();
    },
    setSubagents: (next) => {
      subagents = next;
      bump();
    },
    setSubagentSnapshot: (next) => {
      subagentPanel = next;
      bump();
    },
    setDraft: (next) => {
      draft = next;
      bump();
    },
    setImage: (sectionKey, uri) => {
      images.set(sectionKey, uri);
      bump();
    },
    setLocale: (next) => {
      localeSig.set(next);
    },
    setLinkState: (connected, phase) => {
      connectedSig.set(connected);
      linkPhaseSig.set(phase);
    },
    createHost,
    createPanelContext,
    createSubagentPanelContext,
  };
}
