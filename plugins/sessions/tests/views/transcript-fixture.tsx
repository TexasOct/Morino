import { mount, signal, Text, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Window } from "nsh/desktop";
import { setSessionsBridgeAdapter, useSessionSnapshot } from "../../views/state/store";
import { TranscriptView } from "../../views/transcript/TranscriptView";
import { createMockSessions, TEST_SESSION_KEY } from "./harness";

const lastNavAction = signal("none");
const mock = createMockSessions();
const baseDispatch = mock.adapter.dispatch;
mock.adapter.dispatch = (raw) => {
  const cmd = JSON.parse(raw) as { type?: string; action?: string };
  if (cmd.type === "navigateMessages" && cmd.action) {
    lastNavAction.set(`nav:${cmd.action}`);
  }
  return baseDispatch(raw);
};
setSessionsBridgeAdapter(mock.adapter);

mock.setSession({
  status: "ready",
  statusMessage: null,
  sessionKeyJson: TEST_SESSION_KEY,
  title: "TSX Transcript Test",
  runtimeState: "idle",
  agentMarkKey: "claude-code",
  readingNamespace: 1,
  incarnation: 1,
  publication: 1,
  vcs: { branch: "main", worktree: null, linkedWorktree: false },
  history: {
    load: "failed",
    errorCode: "Timeout",
    stale: false,
    hasEarlier: true,
    hasNewer: false,
    detached: false,
    pages: 1,
    requestGeneration: 4,
  },
  navigation: {
    canJumpLatest: false,
    following: true,
  },
  composer: null,
  rows: [
    {
      id: "1:1",
      presentation: "user",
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
      sentAtText: "14:02",
      workStartedAtMs: null,
      workFooter: false,
      executionDurationText: null,
      turnBreakAfter: true,
      replyCopyText: null,
      replyTimestamp: null,
      sections: [
        {
          key: "1:1:none:0:0",
          presentation: "body",
          streaming: false,
          label: "",
          text: "Explain the plugin architecture.",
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
    },
    {
      id: "1:2",
      presentation: "assistant",
      activityVisual: "group",
      activityState: "succeeded",
      alertTone: null,
      group: true,
      disclosure: true,
      expandable: true,
      error: false,
      repeatCount: 1,
      title: "Explored 2 files",
      summary: "plugins/sessions",
      status: "2 operations",
      activityStatus: "",
      accessibilityLabel: "Explored 2 files",
      sentAtText: null,
      workStartedAtMs: null,
      workFooter: false,
      executionDurationText: "1.2s",
      turnBreakAfter: false,
      replyCopyText: null,
      replyTimestamp: null,
      sections: [],
      children: [
        {
          id: "1:3",
          presentation: "assistant",
          activityVisual: "tool",
          activityState: "succeeded",
          alertTone: null,
          group: false,
          disclosure: true,
          expandable: true,
          error: false,
          repeatCount: 1,
          title: "read_file",
          summary: "Cargo.toml",
          status: "",
          activityStatus: "",
          accessibilityLabel: "read_file Cargo.toml",
          sentAtText: "14:02",
          workStartedAtMs: null,
          workFooter: false,
          executionDurationText: "0.3s",
          turnBreakAfter: false,
          replyCopyText: null,
          replyTimestamp: null,
          sections: [
            {
              key: "1:3:none:0:0",
              presentation: "code",
              streaming: false,
              label: "Output",
              text: "[package]\nname = \"morino-ui-sessions\"",
              kind: "code",
              codeLanguage: "toml",
              formatted: null,
              hasImage: false,
              imageLabel: null,
              imageMime: null,
              file: null,
            },
          ],
          children: [],
        },
      ],
    },
    {
      id: "1:4",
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
      sentAtText: "14:03",
      workStartedAtMs: null,
      workFooter: true,
      executionDurationText: null,
      turnBreakAfter: false,
      replyCopyText: "Rust owns state and TSX owns views.",
      replyTimestamp: "14:03",
      sections: [
        {
          key: "1:4:none:0:0",
          presentation: "body",
          streaming: false,
          label: "",
          text: "Rust owns **state** and TSX owns *views*.",
          kind: "markdown",
          codeLanguage: null,
          formatted: null,
          hasImage: false,
          imageLabel: null,
          imageMime: null,
          file: null,
        },
      ],
      children: [],
    },
  ],
});

const host = mock.createHost();

function addOverflowRows() {
  const fillers = Array.from({ length: 45 }, (_, idx) => ({
    id: `0:${idx + 1}`,
    presentation: "assistant" as const,
    activityVisual: "other" as const,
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
    sentAtText: "14:00",
    workStartedAtMs: null,
    workFooter: false,
    executionDurationText: null,
    turnBreakAfter: false,
    replyCopyText: null,
    replyTimestamp: null,
    sections: [
      {
        key: `0:${idx + 1}:none:0:0`,
        presentation: "body" as const,
        streaming: false,
        label: "",
        text: `History message #${idx + 1} with enough vertical spacing to overflow the transcript viewport.`,
        kind: "plain" as const,
        codeLanguage: null,
        formatted: null,
        hasImage: false,
        imageLabel: null,
        imageMime: null,
        file: null,
      },
    ],
    children: [],
  }));
  mock.setSession({
    status: "ready",
    statusMessage: null,
    sessionKeyJson: TEST_SESSION_KEY,
    title: "TSX Transcript Test",
    runtimeState: "idle",
    agentMarkKey: "claude-code",
    readingNamespace: 1,
    incarnation: 1,
    publication: 2,
    vcs: { branch: "main", worktree: null, linkedWorktree: false },
    history: {
      load: "idle",
      errorCode: null,
      stale: false,
      hasEarlier: true,
      hasNewer: false,
      detached: false,
      pages: 1,
      requestGeneration: 4,
    },
    navigation: {
      canJumpLatest: false,
      following: true,
    },
    composer: null,
    rows: fillers,
  });
}

function setDetached(detached: boolean) {
  mock.setSession({
    status: "ready",
    statusMessage: null,
    sessionKeyJson: TEST_SESSION_KEY,
    title: "TSX Transcript Test",
    runtimeState: "idle",
    agentMarkKey: "claude-code",
    readingNamespace: 1,
    incarnation: 1,
    publication: detached ? 3 : 1,
    vcs: { branch: "main", worktree: null, linkedWorktree: false },
    history: {
      load: "failed",
      errorCode: "Timeout",
      stale: false,
      hasEarlier: true,
      hasNewer: false,
      detached,
      pages: 1,
      requestGeneration: 4,
    },
    navigation: {
      canJumpLatest: detached,
      following: !detached,
    },
    composer: null,
    rows: [],
  });
}

function TranscriptFixture() {
  const snapshot = useSessionSnapshot(() => TEST_SESSION_KEY);
  return (
    <View class="flex-1 flex-col bg-pane">
      <View class="flex-row items-center gap-2 px-2 py-1 border-b border-border/30">
        <Text testID="transcript-last-nav">{lastNavAction()}</Text>
        <BaseButton testID="transcript-add-overflow" onPress={addOverflowRows}>
          <Text>Overflow</Text>
        </BaseButton>
        <BaseButton testID="transcript-toggle-detach" onPress={() => setDetached(true)}>
          <Text>Detach</Text>
        </BaseButton>
      </View>
      <TranscriptView snapshot={snapshot} host={host} />
    </View>
  );
}

mount(() => (
  <Window id="sessions-transcript-fixture" title="Transcript Fixture" defaultSize={{ width: 900, height: 720 }}>
    <TranscriptFixture />
  </Window>
));
