import { mount, signal, Text, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Window } from "nsh/desktop";
import {
  setSessionsBridgeAdapter,
  useSessionSnapshot,
} from "../../../../../plugins/sessions/views/state/store";
import { TranscriptView } from "../../../../../plugins/sessions/views/transcript/TranscriptView";
import {
  createMockSessions,
  TEST_SESSION_KEY,
} from "../../../../../plugins/sessions/tests/views/harness";
import type { TranscriptRowDto } from "../../../../../plugins/sessions/views/state/types";

const mock = createMockSessions();
setSessionsBridgeAdapter(mock.adapter);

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
    composer: null,
    rows: withRows ? [row()] : [],
  });
}

setDisconnected(true);
const host = mock.createHost();
const revision = signal(0);

function Fixture() {
  const snapshot = useSessionSnapshot(() => TEST_SESSION_KEY);
  return (
    <View class="flex-1 flex-col bg-pane">
      <View class="flex-row gap-2 p-1">
        <BaseButton testID="disconnected-with-rows" onPress={() => setDisconnected(true)}>
          <Text>with rows</Text>
        </BaseButton>
        <BaseButton testID="disconnected-empty" onPress={() => setDisconnected(false)}>
          <Text>empty</Text>
        </BaseButton>
        <Text testID="disconnected-rev">{String(revision())}</Text>
      </View>
      <TranscriptView snapshot={snapshot} host={host} />
    </View>
  );
}

mount(() => (
  <Window id="disconnected-session" title="Disconnected session" defaultSize={{ width: 900, height: 700 }}>
    <Fixture />
  </Window>
));
