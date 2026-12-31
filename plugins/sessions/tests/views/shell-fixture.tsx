import { mount, signal, Text, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Window } from "nsh/desktop";
import { SessionDraftEmpty } from "../../views/draft/SessionDraftEmpty";
import { SessionHeaderBadges } from "../../views/header/SessionPaneHeader";
import { SessionRenameOverlay } from "../../views/overlays/SessionRenameOverlay";
import { SessionSidebarSection } from "../../views/sidebar/SessionSidebarSection";
import { openSessionRename, setSessionsBridgeAdapter } from "../../views/state/store";
import { resolveRowVisual } from "../../views/message/styles";
import type { TranscriptRowDto } from "../../views/state/types";
import { createMockSessions, TEST_SESSION_KEY, TEST_WS_KEY } from "./harness";

const mock = createMockSessions();
setSessionsBridgeAdapter(mock.adapter);

const lastCmd = signal("");
const origDispatch = mock.adapter.dispatch.bind(mock.adapter);
mock.adapter.dispatch = (raw) => {
  const cmd = JSON.parse(raw) as { type: string; text?: string; name?: string };
  if (cmd.type === "draftSubmit") lastCmd.set(`draftSubmit:${cmd.text ?? ""}`);
  else if (cmd.type === "renameSession") lastCmd.set(`renameSession:${cmd.name ?? ""}`);
  return origDispatch(raw);
};

mock.setWorkspace({
  connected: true,
  hasWorkspace: true,
  hasService: true,
  workspaceKey: TEST_WS_KEY,
  createDisabled: false,
  sessions: [
    {
      sessionKeyJson: TEST_SESSION_KEY,
      resourceKey: TEST_SESSION_KEY,
      title: "Migrate Sessions UI",
      agentMarkKey: "claude-code",
      statusLight: "running",
      attention: false,
      unread: false,
      running: true,
      canRename: true,
      closeKind: "confirm",
      lastActivityMs: 1700000000000,
    },
  ],
  vcs: { branch: "main", worktree: "feature-tsx", linkedWorktree: true },
  renameStatus: null,
});

mock.setDraft({
  workspaceKey: TEST_WS_KEY,
  connected: true,
  busy: false,
  resetSeq: 0,
  resetWorkspaceKey: null,
});

const host = mock.createHost();
const panelCtx = mock.createPanelContext();

function baseRow(overrides: Partial<TranscriptRowDto>): TranscriptRowDto {
  return {
    id: "1:1",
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
    sections: [],
    children: [],
    ...overrides,
  };
}

function visualCheckSummary(): string {
  const groupErr = resolveRowVisual(
    baseRow({
      activityVisual: "group",
      activityState: "succeeded",
      group: true,
      disclosure: true,
      expandable: true,
      error: true,
      status: "19 ops",
    }),
    false,
  );
  const childFail = resolveRowVisual(
    baseRow({
      activityVisual: "tool",
      activityState: "failed",
      error: true,
      status: "Failed",
      statusIsActivity: true,
    }),
    true,
  );
  const cmdGroup = resolveRowVisual(
    baseRow({ activityVisual: "group", group: true, commandGroup: true }),
    false,
  );
  const folded = resolveRowVisual(baseRow({ statusOnly: true }), false);
  const ok =
    groupErr.iconTone !== "error" &&
    groupErr.statusTone !== "error" &&
    groupErr.outcomeIcon === null &&
    childFail.iconTone === "error" &&
    childFail.visibleStatus === "" &&
    childFail.outcomeIcon === "circle-x" &&
    cmdGroup.icon === "square-terminal" &&
    folded.icon === "fold" &&
    folded.surface === "statusOnly";
  return ok ? "visual-ok" : "visual-fail";
}

function ShellFixture() {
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
      <View class="w-[260px] flex-col border-r border-border/45 bg-sidebar p-2 gap-2">
        <SessionSidebarSection host={host} />
        <BaseButton
          testID="shell-open-rename"
          onPress={() => openSessionRename(TEST_SESSION_KEY, "Migrate Sessions UI", host)}
        >
          <Text>Open Rename</Text>
        </BaseButton>
        <BaseButton
          testID="shell-subagents-running"
          onPress={() =>
            mock.setSubagents({
              totalCount: 2,
              runningCount: 1,
              failedCount: 0,
              attentionCount: 0,
              status: "running",
              connected: true,
              omittedCount: 1,
              error: null,
              items: [
                {
                  key: "root-1",
                  label: "Protocol Researcher",
                  state: "running",
                  stateLabel: "Running",
                  kindLabel: "Agent",
                  depth: 0,
                  currentTool: "read",
                  turnCount: 2,
                  toolCount: 3,
                  elapsedText: null,
                  freshness: "live",
                  panelResourceKey: `subagent:${JSON.stringify({ session: JSON.parse(TEST_SESSION_KEY), selector: { kind: "child", owner_session_uuid: "owner-1", provider_id: "claude", run_id: "root-1" } })}`,
                  canSteer: true,
                },
                {
                  key: "child-2",
                  label: "Schema Helper",
                  state: "complete",
                  stateLabel: "Complete",
                  kindLabel: "Agent",
                  depth: 1,
                  currentTool: null,
                  turnCount: 1,
                  toolCount: 1,
                  elapsedText: "4s",
                  freshness: "live",
                  panelResourceKey: `subagent:${JSON.stringify({ session: JSON.parse(TEST_SESSION_KEY), selector: { kind: "child", owner_session_uuid: "owner-1", provider_id: "claude", run_id: "child-2" } })}`,
                  canSteer: false,
                },
              ],
            })
          }
        >
          <Text>Subagents Running</Text>
        </BaseButton>
        <BaseButton
          testID="shell-subagents-done"
          onPress={() =>
            mock.setSubagents({
              totalCount: 1,
              runningCount: 0,
              failedCount: 0,
              attentionCount: 0,
              status: "done",
              connected: false,
              omittedCount: 0,
              error: null,
              items: [
                {
                  key: "root-1",
                  label: "Protocol Researcher",
                  state: "complete",
                  stateLabel: "Complete",
                  kindLabel: "Agent",
                  depth: 0,
                  currentTool: null,
                  turnCount: 2,
                  toolCount: 4,
                  elapsedText: "9s",
                  freshness: "disconnected",
                  panelResourceKey: `subagent:${JSON.stringify({ session: JSON.parse(TEST_SESSION_KEY), selector: { kind: "child", owner_session_uuid: "owner-1", provider_id: "claude", run_id: "root-1" } })}`,
                  canSteer: false,
                },
              ],
            })
          }
        >
          <Text>Subagents Done</Text>
        </BaseButton>
        <BaseButton testID="shell-subagents-none" onPress={() => mock.setSubagents(null)}>
          <Text>Subagents None</Text>
        </BaseButton>
        <BaseButton
          testID="shell-subagents-archivable"
          onPress={() =>
            mock.setSubagents({
              totalCount: 4,
              runningCount: 1,
              failedCount: 1,
              attentionCount: 1,
              status: "running",
              connected: true,
              omittedCount: 0,
              error: null,
              items: [
                {
                  key: "run-1",
                  label: "Scout: Active scan",
                  state: "running",
                  stateLabel: "Running",
                  kindLabel: "Agent",
                  depth: 0,
                  currentTool: "read",
                  turnCount: 1,
                  toolCount: 2,
                  elapsedText: null,
                  freshness: "live",
                  panelResourceKey: `subagent:${JSON.stringify({ session: JSON.parse(TEST_SESSION_KEY), selector: { kind: "child", owner_session_uuid: "owner-1", provider_id: "claude", run_id: "run-1" } })}`,
                  canSteer: false,
                },
                {
                  key: "done-1",
                  label: "Scout: Schema check",
                  state: "complete",
                  stateLabel: "Complete",
                  kindLabel: "Agent",
                  depth: 0,
                  currentTool: null,
                  turnCount: 2,
                  toolCount: 3,
                  elapsedText: "4s",
                  freshness: "live",
                  panelResourceKey: `subagent:${JSON.stringify({ session: JSON.parse(TEST_SESSION_KEY), selector: { kind: "child", owner_session_uuid: "owner-1", provider_id: "claude", run_id: "done-1" } })}`,
                  canSteer: false,
                },
                {
                  key: "fail-1",
                  label: "Worker: Build patch",
                  state: "failed",
                  stateLabel: "Failed",
                  kindLabel: "Agent",
                  depth: 0,
                  currentTool: null,
                  turnCount: 1,
                  toolCount: 1,
                  elapsedText: "2s",
                  freshness: "live",
                  panelResourceKey: `subagent:${JSON.stringify({ session: JSON.parse(TEST_SESSION_KEY), selector: { kind: "child", owner_session_uuid: "owner-1", provider_id: "claude", run_id: "fail-1" } })}`,
                  canSteer: false,
                },
                {
                  key: "pause-1",
                  label: "Reviewer: Auth audit",
                  state: "paused",
                  stateLabel: "Paused",
                  kindLabel: "Agent",
                  depth: 0,
                  currentTool: null,
                  turnCount: 1,
                  toolCount: 1,
                  elapsedText: null,
                  freshness: "live",
                  panelResourceKey: `subagent:${JSON.stringify({ session: JSON.parse(TEST_SESSION_KEY), selector: { kind: "child", owner_session_uuid: "owner-1", provider_id: "claude", run_id: "pause-1" } })}`,
                  canSteer: false,
                },
              ],
            })
          }
        >
          <Text>Subagents Archivable</Text>
        </BaseButton>
        <BaseButton
          testID="shell-subagents-resume-paused"
          onPress={() =>
            mock.setSubagents({
              totalCount: 1,
              runningCount: 1,
              failedCount: 0,
              attentionCount: 0,
              status: "running",
              connected: true,
              omittedCount: 0,
              error: null,
              items: [
                {
                  key: "pause-1",
                  label: "Reviewer: Auth audit",
                  state: "running",
                  stateLabel: "Running",
                  kindLabel: "Agent",
                  depth: 0,
                  currentTool: "grep",
                  turnCount: 2,
                  toolCount: 2,
                  elapsedText: null,
                  freshness: "live",
                  panelResourceKey: `subagent:${JSON.stringify({ session: JSON.parse(TEST_SESSION_KEY), selector: { kind: "child", owner_session_uuid: "owner-1", provider_id: "claude", run_id: "pause-1" } })}`,
                  canSteer: false,
                },
              ],
            })
          }
        >
          <Text>Resume Paused</Text>
        </BaseButton>
        <Text testID="shell-last-cmd">{lastCmd()}</Text>
        <Text testID="shell-last-host-action">{lastHostSummary()}</Text>
        <Text testID="shell-visual-check">{visualCheckSummary()}</Text>
      </View>
      <View class="flex-1 flex-col bg-pane">
        <View class="h-[40px] flex-row items-center justify-end border-b border-border/45 px-3">
          <SessionHeaderBadges ctx={panelCtx} />
        </View>
        <SessionDraftEmpty host={host} />
      </View>
      <SessionRenameOverlay host={host} />
    </View>
  );
}

mount(() => (
  <Window id="sessions-shell-fixture" title="Sessions Shell Fixture" defaultSize={{ width: 980, height: 680 }}>
    <ShellFixture />
  </Window>
));
