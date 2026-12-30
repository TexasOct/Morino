import { mount, signal, Text, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Window } from "nsh/desktop";
import { ComposerPanel } from "../../../../../plugins/sessions/views/composer/ComposerPanel";
import { sessionsPlugin } from "../../../../../plugins/sessions/views";
import { SessionSidebarSection } from "../../../../../plugins/sessions/views/sidebar/SessionSidebarSection";
import {
  setSessionsBridgeAdapter,
  useSessionSnapshot,
} from "../../../../../plugins/sessions/views/state/store";
import { TranscriptView } from "../../../../../plugins/sessions/views/transcript/TranscriptView";
import {
  createMockSessions,
  TEST_SESSION_KEY,
  TEST_WS_KEY,
} from "../../../../../plugins/sessions/tests/views/harness";
import type { ComposerSnapshotDto, TranscriptRowDto } from "../../../../../plugins/sessions/views/state/types";

const mock = createMockSessions();
const disposedReaders = signal(0);
const openedReaders = signal(0);
const focusSentCount = signal(0);
const openPanelCount = signal(0);
const baseOpenSession = mock.adapter.openSession.bind(mock.adapter);
const baseDispatch = mock.adapter.dispatch.bind(mock.adapter);
mock.adapter.openSession = (key) => {
  openedReaders.update((n) => n + 1);
  const handle = baseOpenSession(key);
  return {
    ...handle,
    dispose: () => {
      disposedReaders.update((n) => n + 1);
      handle.dispose();
    },
  };
};
mock.adapter.dispatch = (raw) => {
  try {
    const cmd = JSON.parse(raw) as { type?: string };
    if (cmd.type === "focusSession") focusSentCount.update((n) => n + 1);
  } catch {
    // Ignore malformed test payloads.
  }
  return baseDispatch(raw);
};
setSessionsBridgeAdapter(mock.adapter);
mock.setLinkState(false, "disconnected");

const offlineComposer: ComposerSnapshotDto = {
  incarnation: 1,
  proposalJson: JSON.stringify({
    source: {
      key: JSON.parse(TEST_SESSION_KEY),
      slot: "prompt",
      binding: 1,
      restoration: 1,
    },
    authority_request: 7,
    predecessor: null,
    request: {
      request_id: 1,
      text: "saved offline draft",
      selection: { anchor: 0, head: 0 },
      completion_precondition: null,
      editable: false,
      status: "Draft saved locally.",
      accessibility_label: "Ask anything…",
    },
  }),
  completionPolicyJson: null,
  sendShortcut: null,
  placeholder: "Ask anything…",
  attachDisabled: true,
  sendDisabled: true,
  sendPending: false,
  queueMode: "prompt",
  stopVisible: false,
  stopDisabled: true,
  stopUnavailable: true,
  stopClearsQueue: false,
  composing: false,
  submissionSequence: 0,
  deliveryHint: "Draft saved locally.",
  deferredHint: false,
  attachments: [],
  completion: { items: [], warning: null, acceptDisabled: true },
  permissions: [],
  extension: null,
  queue: {
    paused: false,
    pauseReason: null,
    resumable: false,
    clearable: false,
    busy: false,
    steering: false,
    statusText: "",
    statusLevel: "info",
    cards: [],
  },
  selectors: {
    agent: null,
    model: null,
    thinking: null,
    options: null,
    connect: null,
    enabled: false,
    agentSwitchPending: false,
    status: "",
  },
  contextUsage: null,
  notices: [],
};

mock.setWorkspace({
  connected: false,
  hasWorkspace: true,
  hasService: false,
  workspaceKey: TEST_WS_KEY,
  createDisabled: true,
  sessions: [
    {
      sessionKeyJson: TEST_SESSION_KEY,
      resourceKey: TEST_SESSION_KEY,
      title: "Cached offline session",
      agentMarkKey: "claude-code",
      statusLight: "idle",
      attention: false,
      unread: false,
      running: false,
      canRename: false,
      closeKind: "direct",
      lastActivityMs: 1700000000000,
    },
  ],
  vcs: null,
  renameStatus: null,
});

function row(): TranscriptRowDto {
  return {
    id: "disconnected-row",
    presentation: "assistant",
    activityVisual: "other",
    activityState: null,
    alertTone: null,
    group: false,
    disclosure: false,
    expandable: false,
    error: false,
    repeatCount: 1,
    title: "",
    summary: "",
    status: "",
    activityStatus: "",
    accessibilityLabel: "",
    sentAtText: null,
    workStartedAtMs: null,
    workFooter: false,
    executionDurationText: null,
    turnBreakAfter: false,
    replyCopyText: null,
    replyTimestamp: null,
    sections: [
      {
        key: "disconnected-row:none:0:0",
        presentation: "body",
        streaming: false,
        label: "",
        text: "Cached transcript row stays visible.",
        kind: "plain",
        codeLanguage: null,
        formatted: null,
        hasImage: false,
        imageLabel: null,
        imageMime: null,
        file: null,
      },
    ],
    children: [],
  };
}

function setDisconnected(withRows: boolean) {
  mock.setSession({
    status: "disconnected",
    statusMessage: "The daemon lane failed: transport io failed",
    sessionKeyJson: TEST_SESSION_KEY,
    title: "Disconnected session",
    runtimeState: "idle",
    agentMarkKey: "claude-code",
    readingNamespace: 1,
    incarnation: 1,
    publication: withRows ? 1 : 2,
    vcs: null,
    history: {
      load: "idle",
      errorCode: null,
      stale: false,
      hasEarlier: false,
      hasNewer: false,
      detached: false,
      pages: 0,
      requestGeneration: 0,
    },
    navigation: { canJumpLatest: false, following: true },
    composer: offlineComposer,
    rows: withRows ? [row()] : [],
  });
}

setDisconnected(true);
const host = mock.createHost();
const baseHostDispatch = host.actions.dispatch.bind(host.actions);
host.actions.dispatch = async (action) => {
  if ((action as { type?: string }).type === "OpenPanel") {
    openPanelCount.update((n) => n + 1);
  }
  return baseHostDispatch(action);
};
const panelCtx = mock.createPanelContext();
const revision = signal(0);
const readerLeakDelta = () => openedReaders() - disposedReaders();

function Fixture() {
  const snapshot = useSessionSnapshot(() => TEST_SESSION_KEY);
  return (
    <View class="flex-1 flex-row bg-pane">
      <View class="w-[220px] border-r border-border/40 p-2">
        <SessionSidebarSection host={host} />
      </View>
      <View class="flex-1 flex-col min-w-0">
        <View class="flex-row items-center gap-2 p-1">
          <BaseButton testID="disconnected-with-rows" onPress={() => setDisconnected(true)}>
            <Text>with rows</Text>
          </BaseButton>
          <BaseButton testID="disconnected-empty" onPress={() => setDisconnected(false)}>
            <Text>empty</Text>
          </BaseButton>
          <BaseButton
            testID="disconnected-refresh-action"
            onPress={() => {
              const spec = sessionsPlugin.panels?.[0];
              spec?.handleAction?.(panelCtx, "refresh", undefined);
              revision.update((n) => n + 1);
            }}
          >
            <Text>refresh</Text>
          </BaseButton>
          <Text testID="disconnected-rev">{String(revision())}</Text>
          <Text testID="disconnected-reader-delta">{String(readerLeakDelta())}</Text>
          <Text testID="disconnected-focus-count">{String(focusSentCount())}</Text>
          <Text testID="disconnected-open-count">{String(openPanelCount())}</Text>
        </View>
        <TranscriptView snapshot={snapshot} host={host} />
        <ComposerPanel
          sessionKeyJson={() => TEST_SESSION_KEY}
          composer={() => snapshot().composer}
          agentMarkKey={() => "claude-code"}
          host={host}
        />
      </View>
    </View>
  );
}

mount(() => (
  <Window id="disconnected-session" title="Disconnected session" defaultSize={{ width: 900, height: 700 }}>
    <Fixture />
  </Window>
));
