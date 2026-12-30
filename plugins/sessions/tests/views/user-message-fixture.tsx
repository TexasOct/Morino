import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { setSessionsBridgeAdapter, useSessionSnapshot } from "../../views/state/store";
import { TranscriptView } from "../../views/transcript/TranscriptView";
import { createMockSessions, TEST_SESSION_KEY } from "./harness";
import type { SectionDto, TranscriptRowDto } from "../../views/state/types";

const mock = createMockSessions();
setSessionsBridgeAdapter(mock.adapter);

function plainSection(key: string, text: string): SectionDto {
  return {
    key,
    presentation: "body",
    streaming: false,
    label: "",
    text,
    kind: "plain",
    codeLanguage: null,
    formatted: null,
    hasImage: false,
    imageLabel: null,
    imageMime: null,
    file: null,
  };
}

function markdownSection(key: string, text: string): SectionDto {
  return {
    key,
    presentation: "body",
    streaming: false,
    label: "",
    text,
    kind: "markdown",
    codeLanguage: null,
    formatted: null,
    hasImage: false,
    imageLabel: null,
    imageMime: null,
    file: null,
  };
}

function userRow(id: string, text: string): TranscriptRowDto {
  return {
    id,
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
    accessibilityLabel: "You",
    sentAtText: "14:02",
    workStartedAtMs: null,
    workFooter: false,
    executionDurationText: null,
    turnBreakAfter: true,
    replyCopyText: null,
    replyTimestamp: null,
    sections: [plainSection(`${id}:0`, text)],
    children: [],
  };
}

function assistantRow(id: string, text: string): TranscriptRowDto {
  return {
    id,
    presentation: "assistant",
    activityVisual: "other",
    activityState: "succeeded",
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
    sections: [markdownSection(`${id}:0`, text)],
    children: [],
  };
}

const wideAsciiTable = [
  "┌────────────────────────┬────────────────────────┬────────────────────────┬────────────────────────┐",
  "│ Host state             │ Pill appearance        │ Click action           │ Fallback description   │",
  "├────────────────────────┼────────────────────────┼────────────────────────┼────────────────────────┤",
  "│ Connected remote host  │ Hidden when healthy    │ None                   │ Quiet background sync  │",
  "│ Disconnected host      │ Offline status badge   │ Trigger reconnect      │ Keep other hosts live  │",
  "└────────────────────────┴────────────────────────┴────────────────────────┴────────────────────────┘",
].join("\n");

const longUrl =
  "https://example.invalid/very/long/unbreakable/segment/" +
  "A_VERY_LONG_UNBREAKABLE_TOKEN_".repeat(8);

const cjkParagraphs = Array.from(
  { length: 28 },
  (_, i) =>
    `第 ${i + 1} 段：断联不再等同于整页不可用，主机管理页和设置页保持本地状态可用，长用户消息默认限制最高高度并可展开查看全部内容。`,
).join("\n\n");

const narrowTallLines = Array.from({ length: 35 }, (_, i) => `L${i + 1}`).join("\n");

const longAssistantText = Array.from(
  { length: 28 },
  (_, i) =>
    `Assistant paragraph ${i + 1}: Assistant replies remain uncollapsed inside the reading lane while user prompt bubbles clamp tall content.`,
).join("\n\n");

mock.setSession({
  status: "ready",
  statusMessage: null,
  sessionKeyJson: TEST_SESSION_KEY,
  title: "User Message Fixture",
  runtimeState: "idle",
  agentMarkKey: "claude-code",
  readingNamespace: 1,
  incarnation: 1,
  publication: 1,
  vcs: { branch: "main", worktree: null, linkedWorktree: false },
  history: {
    load: "idle",
    errorCode: null,
    stale: false,
    hasEarlier: false,
    hasNewer: false,
    detached: false,
    pages: 1,
    requestGeneration: 1,
  },
  navigation: { canJumpLatest: false, following: true },
  composer: null,
  rows: [
    userRow("short-1", "Hi"),
    userRow("long-1", `${wideAsciiTable}\n\n${longUrl}\n\n${cjkParagraphs}`),
    userRow("tall-narrow-1", narrowTallLines),
    assistantRow("asst-1", longAssistantText),
  ],
});

const host = mock.createHost();

function UserMessageFixture() {
  const snapshot = useSessionSnapshot(() => TEST_SESSION_KEY);
  return (
    <View class="flex-1 flex-col bg-pane">
      <TranscriptView snapshot={snapshot} host={host} />
    </View>
  );
}

mount(() => (
  <Window
    id="sessions-user-message-fixture"
    title="User Message Fixture"
    defaultSize={{ width: 1480, height: 980 }}
  >
    <UserMessageFixture />
  </Window>
));
