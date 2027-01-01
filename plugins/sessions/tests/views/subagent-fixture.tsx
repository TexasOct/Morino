import { mount, signal, Text, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Window } from "nsh/desktop";
import { SubagentHeaderBadges } from "../../views/header/SubagentPaneHeader";
import { setSessionsBridgeAdapter } from "../../views/state/store";
import type { SubagentPanelSnapshotDto, TranscriptRowDto } from "../../views/state/types";
import { SubagentPane } from "../../views/SubagentPane";
import { createMockSessions, TEST_SESSION_KEY, TEST_SUBAGENT_KEY } from "./harness";

const mock = createMockSessions();
setSessionsBridgeAdapter(mock.adapter);

const lastCmd = signal("");
const inspectCount = signal(0);
const uninspectCount = signal(0);
const origDispatch = mock.adapter.dispatch.bind(mock.adapter);
mock.adapter.dispatch = (raw) => {
  const cmd = JSON.parse(raw) as { type: string; message?: string; requestId?: string };
  if (cmd.type === "steerSubagent") {
    lastCmd.set(`steer:${cmd.message ?? ""}`);
  } else if (cmd.type === "probeSubagentSteerReceipt") {
    lastCmd.set(`probe:${cmd.requestId ?? ""}`);
  } else if (cmd.type === "inspectSubagent") {
    inspectCount.update((n) => n + 1);
    lastCmd.set("inspect");
  } else if (cmd.type === "uninspectSubagent") {
    uninspectCount.update((n) => n + 1);
    lastCmd.set("uninspect");
  }
  return origDispatch(raw);
};

const sampleRows: TranscriptRowDto[] = [
  {
    id: "sub:1",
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
    accessibilityLabel: "Task prompt",
    sentAtText: "09:12",
    workStartedAtMs: null,
    workFooter: false,
    executionDurationText: null,
    turnBreakAfter: true,
    replyCopyText: null,
    replyTimestamp: null,
    sections: [
      {
        key: "sub:1:0",
        presentation: "body",
        streaming: false,
        label: "",
        text: "Audit authentication flow.",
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
    id: "sub:2",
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
    accessibilityLabel: "Assistant reply",
    sentAtText: "09:13",
    workStartedAtMs: null,
    workFooter: false,
    executionDurationText: null,
    turnBreakAfter: false,
    replyCopyText: "Found 2 token checks.",
    replyTimestamp: "09:13",
    sections: [
      {
        key: "sub:2:0",
        presentation: "body",
        streaming: false,
        label: "",
        text: "Found 2 token checks.",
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
];

function makeSnapshot(overrides: Partial<SubagentPanelSnapshotDto>): SubagentPanelSnapshotDto {
  return {
    status: "ready",
    subagentKeyJson: TEST_SUBAGENT_KEY,
    parentSessionKeyJson: TEST_SESSION_KEY,
    parentTitle: "Main Session",
    title: "Scout: Audit auth",
    state: "running",
    stateLabel: "Running",
    kindLabel: "Agent",
    role: "scout",
    model: "claude-sonnet-4",
    provider: "anthropic",
    thinking: null,
    currentTool: "read",
    turnCount: 2,
    toolCount: 3,
    elapsedText: null,
    freshness: "live",
    observationConnected: true,
    observationRevision: 1,
    targetEpoch: "ep-1",
    subscribed: false,
    readingStatus: "canonical",
    readingNotice: null,
    readingLastGood: false,
    inspecting: false,
    canInspect: true,
    inspectionError: null,
    publication: 1,
    rows: sampleRows,
    evidence: null,
    steer: {
      supported: false,
      visible: false,
      canSend: false,
      sending: false,
      maxBytes: 8192,
      disabledReason: null,
      receipt: null,
    },
    ...overrides,
  };
}

function makeScrollableSubagentRows(extra: number): TranscriptRowDto[] {
  const rows: TranscriptRowDto[] = [
    {
      id: "sub-group",
      presentation: "assistant",
      activityVisual: "tool",
      activityState: "succeeded",
      alertTone: null,
      group: true,
      disclosure: true,
      expandable: true,
      error: false,
      repeatCount: 1,
      title: "Ran 1 tool",
      summary: "Bash · ls",
      status: "",
      activityStatus: "done",
      accessibilityLabel: "Tool group",
      sentAtText: null,
      workStartedAtMs: null,
      workFooter: false,
      executionDurationText: null,
      turnBreakAfter: false,
      replyCopyText: null,
      replyTimestamp: null,
      sections: [],
      children: [
        {
          id: "sub-tool",
          presentation: "assistant",
          activityVisual: "tool",
          activityState: "succeeded",
          alertTone: null,
          group: false,
          disclosure: true,
          expandable: true,
          error: false,
          repeatCount: 1,
          title: "Bash",
          summary: "ls",
          status: "",
          activityStatus: "done",
          accessibilityLabel: "Bash",
          sentAtText: null,
          workStartedAtMs: null,
          workFooter: false,
          executionDurationText: null,
          turnBreakAfter: false,
          replyCopyText: null,
          replyTimestamp: null,
          sections: [
            {
              key: "sub-tool:out",
              presentation: "code",
              streaming: false,
              label: "Output",
              text: "Cargo.toml\nREADME.md",
              kind: "code",
              codeLanguage: "text",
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
  ];
  for (let i = 1; i <= 24 + extra; i += 1) {
    rows.push({
      id: `sub-long-${i}`,
      presentation: i % 2 === 0 ? "assistant" : "user",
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
      accessibilityLabel: `Message ${i}`,
      sentAtText: null,
      workStartedAtMs: null,
      workFooter: false,
      executionDurationText: null,
      turnBreakAfter: false,
      replyCopyText: null,
      replyTimestamp: null,
      sections: [
        {
          key: `sub-long-${i}:0`,
          presentation: "body",
          streaming: false,
          label: "",
          text: `Subagent finding ${i}: verified architecture boundary line ${i}.`,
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
    });
  }
  return rows;
}

mock.setSubagentSnapshot(makeSnapshot({}));
const ctx = mock.createSubagentPanelContext();
const ctx2 = mock.createSubagentPanelContext();
const narrowHeader = signal(false);
const showPrimary = signal(true);
const showSecondary = signal(false);

function SubagentFixture() {
  const lastHostSummary = () => {
    const raw = mock.lastHostAction();
    if (!raw) return "";
    const parsed = JSON.parse(raw) as {
      type?: string;
      kind?: string;
      placement?: string;
      resource?: string;
    };
    const prefix = parsed.resource?.split(":", 1)[0] ?? "";
    return `${parsed.type ?? ""}:${parsed.kind ?? ""}:${parsed.placement ?? ""}:${prefix}`;
  };
  return (
    <View class="relative flex-1 flex-row bg-shell">
      <View class="w-[180px] flex-col border-r border-border/45 bg-sidebar p-2 gap-1.5">
        <BaseButton
          testID="subagent-mode-non-steerable"
          onPress={() => mock.setSubagentSnapshot(makeSnapshot({}))}
        >
          <Text>Non-Steerable</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-mode-steerable"
          onPress={() =>
            mock.setSubagentSnapshot(
              makeSnapshot({
                steer: {
                  supported: true,
                  visible: true,
                  canSend: true,
                  sending: false,
                  maxBytes: 8192,
                  disabledReason: null,
                  receipt: null,
                },
              }),
            )
          }
        >
          <Text>Steerable</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-mode-steerable-small-limit"
          onPress={() =>
            mock.setSubagentSnapshot(
              makeSnapshot({
                steer: {
                  supported: true,
                  visible: true,
                  canSend: true,
                  sending: false,
                  maxBytes: 8,
                  disabledReason: null,
                  receipt: null,
                },
              }),
            )
          }
        >
          <Text>Small Limit</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-mode-disconnected"
          onPress={() =>
            mock.setSubagentSnapshot(
              makeSnapshot({
                observationConnected: false,
                freshness: "disconnected",
                canInspect: false,
                steer: {
                  supported: true,
                  visible: true,
                  canSend: false,
                  sending: false,
                  maxBytes: 8192,
                  disabledReason: "Connection lost; draft saved locally",
                  receipt: null,
                },
              }),
            )
          }
        >
          <Text>Disconnected</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-mode-unknown-receipt"
          onPress={() =>
            mock.setSubagentSnapshot(
              makeSnapshot({
                steer: {
                  supported: true,
                  visible: true,
                  canSend: true,
                  sending: false,
                  maxBytes: 8192,
                  disabledReason: null,
                  receipt: {
                    requestId: "req-7",
                    phase: "unknown",
                    reason: "timeout",
                    canProbeReceipt: true,
                    messagePreview: "focus auth",
                  },
                },
              }),
            )
          }
        >
          <Text>Unknown Receipt</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-mode-terminal"
          onPress={() =>
            mock.setSubagentSnapshot(
              makeSnapshot({
                state: "complete",
                stateLabel: "Complete",
                currentTool: null,
                elapsedText: "5s",
                steer: {
                  supported: false,
                  visible: false,
                  canSend: false,
                  sending: false,
                  maxBytes: 8192,
                  disabledReason: null,
                  receipt: null,
                },
              }),
            )
          }
        >
          <Text>Terminal</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-mode-evidence"
          onPress={() =>
            mock.setSubagentSnapshot(
              makeSnapshot({
                rows: [],
                readingStatus: "evidence",
                evidence: {
                  isSaved: false,
                  facts: "Model: claude",
                  task: "Check JWT expiry",
                  transcript: "Bounded preview transcript",
                  output: "All checks green",
                  source: "{}",
                },
              }),
            )
          }
        >
          <Text>Evidence</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-mode-cold-open"
          onPress={() => {
            narrowHeader.set(false);
            mock.setSubagentSnapshot(
              makeSnapshot({
                rows: [],
                readingStatus: "empty",
                canInspect: true,
                inspecting: false,
                subscribed: false,
                evidence: null,
              }),
            );
          }}
        >
          <Text>Cold Open</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-mode-live-delta"
          onPress={() => {
            mock.setSubagentSnapshot(
              makeSnapshot({
                observationRevision: 4,
                toolCount: 9,
                turnCount: 4,
                subscribed: true,
                inspecting: false,
              }),
            );
          }}
        >
          <Text>Live Delta</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-mode-rotate-epoch"
          onPress={() => {
            mock.setSubagentSnapshot(
              makeSnapshot({
                targetEpoch: "ep-2",
                observationConnected: true,
                subscribed: false,
                inspecting: false,
                canInspect: true,
              }),
            );
          }}
        >
          <Text>Rotate Epoch</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-mode-reconnect"
          onPress={() => {
            mock.setSubagentSnapshot(
              makeSnapshot({
                targetEpoch: "ep-2",
                observationConnected: true,
                subscribed: false,
                inspecting: false,
                canInspect: true,
              }),
            );
          }}
        >
          <Text>Reconnect</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-toggle-primary"
          onPress={() => showPrimary.update((v) => !v)}
        >
          <Text>Toggle Primary</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-toggle-secondary"
          onPress={() => showSecondary.update((v) => !v)}
        >
          <Text>Toggle Secondary</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-mode-free-browse"
          onPress={() =>
            mock.setSubagentSnapshot(
              makeSnapshot({
                observationRevision: 10,
                publication: 10,
                subscribed: true,
                rows: makeScrollableSubagentRows(0),
              }),
            )
          }
        >
          <Text>Free Browse</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-mode-free-browse-append"
          onPress={() =>
            mock.setSubagentSnapshot(
              makeSnapshot({
                observationRevision: 11,
                publication: 11,
                subscribed: true,
                rows: makeScrollableSubagentRows(2),
              }),
            )
          }
        >
          <Text>Free Browse Append</Text>
        </BaseButton>
        <BaseButton
          testID="subagent-mode-overflow-stress"
          onPress={() => {
            narrowHeader.set(true);
            mock.setSubagentSnapshot(
              makeSnapshot({
                state: "running",
                stateLabel: "运行中",
                toolCount: 33,
                model: "auto/deepseek-v4.1-flash-ultra-long-provider-slug",
                parentTitle: "Very Long Parent Session Title That Must Truncate",
                rows: [],
                readingStatus: "evidence",
                evidence: {
                  isSaved: false,
                  facts: "Model: deepseek",
                  task: "unbroken_task_token_".repeat(12),
                  transcript: "unbroken_transcript_token_".repeat(12),
                  output: "unbroken_output_token_".repeat(12),
                  source: "{}",
                },
              }),
            );
          }}
        >
          <Text>Overflow Stress</Text>
        </BaseButton>
        <Text testID="subagent-inspect-count">{`inspectCount:${inspectCount()}`}</Text>
        <Text testID="subagent-uninspect-count">{`uninspectCount:${uninspectCount()}`}</Text>
        <Text testID="subagent-last-cmd">{lastCmd()}</Text>
        <Text testID="subagent-last-host">{lastHostSummary()}</Text>
      </View>
      <View class="flex-1 flex-col bg-pane min-w-0 min-h-0">
        <View
          testID="subagent-fixture-header"
          class="h-[40px] flex-row items-center justify-between gap-2 px-3 min-w-0 overflow-hidden"
          style={{ width: narrowHeader() ? 340 : undefined }}
        >
          <Text
            class="min-w-0 shrink truncate text-[12px] text-foreground"
            style={{ numberOfLines: 1, textOverflow: "ellipsis" }}
          >
            {narrowHeader()
              ? "scout: Task: In the current repo, verify three suspected issues"
              : "Subagent"}
          </Text>
          <SubagentHeaderBadges ctx={ctx} />
        </View>
        <If when={showPrimary()}>
          <SubagentPane ctx={ctx} />
        </If>
        <If when={showSecondary()}>
          <SubagentPane ctx={ctx2} />
        </If>
      </View>
    </View>
  );
}

mount(() => (
  <Window id="subagent-fixture" title="Subagent Fixture" defaultSize={{ width: 920, height: 700 }}>
    <SubagentFixture />
  </Window>
));
