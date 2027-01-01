import { mount, signal, Text, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Window } from "nsh/desktop";
import { ComposerPanel } from "../../views/composer/ComposerPanel";
import { setSessionsBridgeAdapter } from "../../views/state/store";
import type { ComposerSnapshotDto } from "../../views/state/types";
import { createMockSessions, TEST_SESSION_KEY } from "./harness";

const lastCommand = signal("none");
const commandCount = signal(0);
const lastEditorEvent = signal("none");
const lastSendEvent = signal("none");

const mock = createMockSessions();
const baseDispatch = mock.adapter.dispatch;
mock.adapter.dispatch = (raw) => {
  const cmd = JSON.parse(raw) as Record<string, unknown>;
  if (cmd.type === "composerEditorEvent" && typeof cmd.dataJson === "string") {
    const ev = JSON.parse(cmd.dataJson) as {
      kind?: string;
      request_id?: number;
      authority_request?: number;
      current?: { text?: string };
    };
    const summary = `${String(cmd.eventName)}:${String(ev.kind)}:req=${String(ev.request_id)}:auth=${String(ev.authority_request)}:text=${String(ev.current?.text ?? "")}`;
    if (cmd.eventName === "send") {
      lastSendEvent.set(summary);
      lastCommand.set("cmd:composerSend:");
    } else {
      lastEditorEvent.set(summary);
    }
    commandCount.update((n) => n + 1);
    return baseDispatch(raw);
  }
  let detail =
    cmd.action ?? cmd.optionId ?? cmd.answerKind ?? cmd.choiceId ?? cmd.index ?? "";
  if (cmd.type === "composerImportFiles" && Array.isArray(cmd.files)) {
    const names = (cmd.files as Array<{ name?: string }>).map((f) => String(f.name ?? ""));
    detail = `${names.length}:${names.join(",")}`;
  }
  lastCommand.set(`cmd:${String(cmd.type)}:${String(detail)}`);
  commandCount.update((n) => n + 1);
  return baseDispatch(raw);
};
const TINY_PNG =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
mock.adapter.composerAttachmentDataUri = (_key, id) =>
  id === "att-img-1" ? TINY_PNG : null;
setSessionsBridgeAdapter(mock.adapter);

const composer: ComposerSnapshotDto = {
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
      text: "",
      selection: { anchor: 0, head: 0 },
      completion_precondition: null,
      editable: true,
      status: "",
      accessibility_label: "Ask anything…",
    },
  }),
  completionPolicyJson: null,
  sendShortcut: null,
  placeholder: "Ask anything…",
  attachDisabled: false,
  sendDisabled: false,
  sendPending: false,
  queueMode: "prompt",
  stopVisible: true,
  stopDisabled: false,
  stopUnavailable: false,
  stopClearsQueue: true,
  composing: false,
  submissionSequence: 1,
  deliveryHint: null,
  deferredHint: false,
  attachments: [
    {
      id: "att-img-1",
      label: "Clipboard image",
      mime: "image/png",
      sizeText: "71.1 KB",
      isImage: true,
      loading: false,
      failedMessage: null,
      removable: true,
    },
    {
      id: "att-file-1",
      label: "notes.txt",
      mime: "text/plain",
      sizeText: "1.2 KB",
      isImage: false,
      loading: false,
      failedMessage: null,
      removable: true,
    },
  ],
  completion: {
    items: [
      {
        index: 0,
        id: "slash:compact",
        trigger: "/",
        primaryLabel: "/compact",
        previewLabel: "/compact",
        description: "Summarize conversation context",
        isDirectory: false,
        selected: true,
      },
      {
        index: 1,
        id: "slash:clear",
        trigger: "/",
        primaryLabel: "/clear",
        previewLabel: "/clear",
        description: "Clear transcript",
        isDirectory: false,
        selected: false,
      },
    ],
    warning: null,
    acceptDisabled: false,
  },
  permissions: [
    {
      requestId: "perm-1",
      tool: "bash",
      title: "Run cargo test -p morino-ui-sessions",
      enabled: true,
      status: "Awaiting confirmation",
      options: [
        { id: "allow-once", label: "Allow once", kind: "allowOnce" },
        { id: "reject-once", label: "Reject", kind: "rejectOnce" },
      ],
    },
  ],
  extension: {
    requestId: "ext-1",
    version: 7,
    method: "input",
    title: "Provide target branch",
    message: "Enter the branch to compare against.",
    placeholder: "main",
    prefill: "main",
    options: [],
    deadlineRemainingMs: 15000,
    enabled: true,
    status: "",
  },
  queue: {
    paused: true,
    pauseReason: "turnFailed",
    resumable: true,
    clearable: true,
    busy: false,
    steering: true,
    statusText: "",
    statusLevel: "warning",
    cards: [
      {
        id: "1",
        mode: "steer",
        text: "Follow up with tests after fixing the cache",
        imageCount: 0,
        mutable: true,
        resume: true,
        priority: false,
        sendNow: true,
        canMoveUp: false,
        canMoveDown: true,
        mutating: false,
      },
      {
        id: "2",
        mode: "followUp",
        text: "Summarize the diff",
        imageCount: 1,
        mutable: true,
        resume: false,
        priority: false,
        sendNow: false,
        canMoveUp: true,
        canMoveDown: false,
        mutating: false,
      },
    ],
  },
  selectors: {
    agent: {
      value: "claude-code",
      description: null,
      enabled: true,
      loading: false,
      error: null,
      choices: [
        {
          id: "claude-code",
          label: "Claude Code",
          description: "Anthropic CLI",
          tooltip: null,
          group: null,
          selected: true,
          enabled: true,
        },
        {
          id: "codex",
          label: "Codex",
          description: "OpenAI CLI",
          tooltip: null,
          group: null,
          selected: false,
          enabled: true,
        },
      ],
    },
    model: {
      value: "sonnet-4",
      description: null,
      enabled: true,
      loading: false,
      error: null,
      choices: [
        { id: "m1", label: "Sonnet 4", description: null, tooltip: null, group: "Anthropic", selected: true, enabled: true },
        { id: "m2", label: "Opus 4", description: null, tooltip: null, group: "Anthropic", selected: false, enabled: true },
        { id: "m3", label: "Haiku 4", description: null, tooltip: null, group: "Anthropic", selected: false, enabled: true },
        { id: "m4", label: "GPT-5", description: null, tooltip: null, group: "OpenAI", selected: false, enabled: true },
        { id: "m5", label: "Gemini Pro", description: null, tooltip: null, group: "Google", selected: false, enabled: true },
        { id: "m6", label: "Gemini Flash", description: "Fast model", tooltip: null, group: "Google", selected: false, enabled: true },
      ],
    },
    thinking: {
      value: "high",
      description: null,
      enabled: true,
      loading: false,
      error: null,
      choices: [
        { id: "off", label: "Off", description: null, tooltip: null, group: null, selected: false, enabled: true },
        { id: "low", label: "Low", description: null, tooltip: null, group: null, selected: false, enabled: true },
        { id: "high", label: "High", description: null, tooltip: null, group: null, selected: true, enabled: true },
        { id: "max", label: "Max", description: null, tooltip: null, group: null, selected: false, enabled: true },
      ],
    },
    options: {
      value: "Bypass Permissions",
      description: null,
      enabled: true,
      loading: false,
      error: null,
      choices: [
        { id: "default", label: "Default", description: null, tooltip: null, group: "Permission Mode", selected: false, enabled: true },
        { id: "acceptEdits", label: "Accept Edits", description: null, tooltip: null, group: "Permission Mode", selected: false, enabled: true },
        { id: "auto", label: "Auto", description: null, tooltip: null, group: "Permission Mode", selected: false, enabled: true },
        { id: "plan", label: "Plan", description: null, tooltip: null, group: "Permission Mode", selected: false, enabled: true },
        { id: "dontAsk", label: "Deny Unapproved Tools", description: null, tooltip: null, group: "Permission Mode", selected: false, enabled: true },
        { id: "bypassPermissions", label: "Bypass Permissions", description: "Skip all permission prompts", tooltip: null, group: "Permission Mode", selected: true, enabled: true },
      ],
    },
    connect: null,
    enabled: true,
    agentSwitchPending: false,
    status: "",
  },
  contextUsage: {
    used: 48000,
    window: 200000,
    percent: 24,
    tone: "idle",
    label: "48000 / 200000",
  },
  notices: [],
};

const host = mock.createHost();
const attachmentsEnabled = signal(true);

function ComposerFixture() {
  return (
    <View class="flex-1 flex-col bg-pane">
      <View class="flex-none p-2 border-b border-border/40 bg-inset flex-row items-center justify-between gap-2">
        <View class="flex-col flex-1 min-w-0">
          <Text testID="last-command-text">{lastCommand()}</Text>
          <Text testID="last-editor-event">{lastEditorEvent()}</Text>
          <Text testID="last-send-event">{lastSendEvent()}</Text>
          <Text testID="command-count-text">{String(commandCount())}</Text>
        </View>
        <View class="flex-row items-center gap-1 flex-none">
          <BaseButton
            testID="fixture-toggle-attachments"
            onPress={() => attachmentsEnabled.update((v) => !v)}
            class="px-2 py-1 rounded-[6px] bg-foreground/8 hover:bg-foreground/14"
          >
            <Text class="text-[11px] text-foreground">Att</Text>
          </BaseButton>
          <BaseButton
            testID="fixture-locale-en"
            onPress={() => mock.setLocale("en-US")}
            class="px-2 py-1 rounded-[6px] bg-foreground/8 hover:bg-foreground/14"
          >
            <Text class="text-[11px] text-foreground">EN</Text>
          </BaseButton>
          <BaseButton
            testID="fixture-locale-zh"
            onPress={() => mock.setLocale("zh-CN")}
            class="px-2 py-1 rounded-[6px] bg-foreground/8 hover:bg-foreground/14"
          >
            <Text class="text-[11px] text-foreground">中文</Text>
          </BaseButton>
        </View>
      </View>
      <View class="flex-1 min-h-0 flex-col justify-end">
        <ComposerPanel
          sessionKeyJson={() => TEST_SESSION_KEY}
          composer={() => ({
            ...composer,
            attachments: attachmentsEnabled() ? composer.attachments : [],
          })}
          agentMarkKey={() => "pi"}
          host={host}
        />
      </View>
    </View>
  );
}

mount(() => (
  <Window id="sessions-composer-fixture" title="Sessions Composer Fixture" defaultSize={{ width: 920, height: 820 }}>
    <ComposerFixture />
  </Window>
));
