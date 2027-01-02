/** Strongly-typed DTOs matching `plugins/sessions/src/bridge/types.rs`. */

export interface ActionResultDto {
  ok: boolean;
  error: string | null;
}

export interface VcsSummaryDto {
  branch: string | null;
  worktree: string | null;
  linkedWorktree: boolean;
}

export interface SubagentItemDto {
  key: string;
  label: string;
  state:
    | "queued"
    | "running"
    | "complete"
    | "failed"
    | "partial"
    | "paused"
    | "stopped"
    | "rejected";
  stateLabel: string;
  kindLabel: string;
  depth: number;
  currentTool: string | null;
  turnCount: number | null;
  toolCount: number | null;
  elapsedText: string | null;
  freshness: "live" | "lastKnown" | "disconnected" | null;
  panelResourceKey: string;
  canSteer: boolean;
}

export interface SubagentHeaderSummaryDto {
  totalCount: number;
  runningCount: number;
  failedCount: number;
  attentionCount: number;
  status: "running" | "attention" | "error" | "done" | "idle";
  connected: boolean;
  omittedCount: number;
  error: string | null;
  items: SubagentItemDto[];
}

export interface SidebarSessionDto {
  sessionKeyJson: string;
  resourceKey: string;
  title: string;
  agentMarkKey: string | null;
  statusLight: "idle" | "running" | "done" | "error";
  attention: boolean;
  unread: boolean;
  running: boolean;
  canRename: boolean;
  closeKind: "direct" | "confirm" | "decide";
  lastActivityMs: number | null;
}

export interface RenameStatusDto {
  sessionKeyJson: string;
  pending: boolean;
  completed: boolean;
  error: string | null;
}

export interface WorkspaceSessionsSnapshotDto {
  connected: boolean;
  hasWorkspace: boolean;
  hasService: boolean;
  workspaceKey: string | null;
  createDisabled: boolean;
  sessions: SidebarSessionDto[];
  vcs: VcsSummaryDto | null;
  renameStatus: RenameStatusDto | null;
}

export interface PromptFileDto {
  name: string;
  text: string;
}

export interface SectionDto {
  key: string;
  presentation: "body" | "inset" | "code";
  streaming: boolean;
  label: string;
  text: string;
  kind: "plain" | "markdown" | "terminal" | "code";
  codeLanguage: string | null;
  formatted: string | null;
  hasImage: boolean;
  imageLabel: string | null;
  imageMime: string | null;
  file: PromptFileDto | null;
}

export interface RowVisualStyleDto {
  icon: string;
  iconTone: string;
  titleTone: string;
  statusTone: string;
  visibleStatus: string;
  visibleActivityStatus: string;
  showToolRunningDots: boolean;
  showOutcomeSlot: boolean;
  showDurationSlot: boolean;
  summaryMono: boolean;
  outcomeIcon: string | null;
  outcomeTone: string | null;
  surface: string;
  running: boolean;
  statusOnly: boolean;
  compactInfo: boolean;
  commandGroup: boolean;
}

export interface TranscriptRowDto {
  id: string;
  presentation: "user" | "assistant" | "inset" | "notice";
  activityVisual:
    | "other"
    | "notice"
    | "diagnosticReport"
    | "tool"
    | "thinking"
    | "code"
    | "group";
  activityState:
    | "queued"
    | "running"
    | "waitingForInput"
    | "succeeded"
    | "failed"
    | "cancelled"
    | "interrupted"
    | null;
  alertTone: "info" | "warning" | "error" | null;
  group: boolean;
  disclosure: boolean;
  expandable: boolean;
  error: boolean;
  repeatCount: number;
  title: string;
  summary: string;
  status: string;
  activityStatus: string;
  accessibilityLabel: string;
  sentAtText: string | null;
  workStartedAtMs: number | null;
  workFooter: boolean;
  executionDurationText: string | null;
  turnBreakAfter: boolean;
  replyCopyText: string | null;
  replyTimestamp: string | null;
  sections: SectionDto[];
  children: TranscriptRowDto[];
  statusIsActivity?: boolean;
  statusOnly?: boolean;
  compactInfo?: boolean;
  commandGroup?: boolean;
  deliveryState?: "sending" | "confirmed" | "failed" | "unknown";
  deliveryError?: string | null;
  clientMessageId?: string | null;
  localCreatedAtMs?: number | null;
}

export interface HistoryPagingDto {
  load: "idle" | "loading" | "loadingNewer" | "failed";
  errorCode: string | null;
  stale: boolean;
  hasEarlier: boolean;
  hasNewer: boolean;
  detached: boolean;
  pages: number;
  requestGeneration: number;
}

export interface NavigationDto {
  canJumpLatest: boolean;
  following: boolean;
}

export interface AttachmentDto {
  id: string;
  label: string;
  mime: string;
  sizeText: string;
  isImage: boolean;
  loading: boolean;
  failedMessage: string | null;
  removable: boolean;
}

export interface CompletionItemDto {
  index: number;
  id: string;
  trigger: string;
  primaryLabel: string;
  previewLabel: string;
  description: string;
  isDirectory: boolean;
  selected: boolean;
}

export interface CompletionDto {
  items: CompletionItemDto[];
  warning: string | null;
  acceptDisabled: boolean;
}

export interface PermissionOptionDto {
  id: string;
  label: string;
  kind: "allowOnce" | "allowAlways" | "rejectOnce" | "rejectAlways";
}

export interface PermissionPromptDto {
  requestId: string;
  tool: string;
  title: string;
  enabled: boolean;
  status: string;
  options: PermissionOptionDto[];
}

export interface ExtensionPromptDto {
  requestId: string;
  version: number;
  method: "select" | "confirm" | "input" | "editor";
  title: string | null;
  message: string | null;
  placeholder: string | null;
  prefill: string | null;
  options: string[];
  deadlineRemainingMs: number | null;
  enabled: boolean;
  status: string;
}

export interface QueueCardDto {
  id: string;
  mode: "prompt" | "steer" | "followUp";
  text: string;
  imageCount: number;
  mutable: boolean;
  resume: boolean;
  priority: boolean;
  sendNow: boolean;
  canMoveUp: boolean;
  canMoveDown: boolean;
  mutating: boolean;
}

export interface QueueSnapshotDto {
  paused: boolean;
  pauseReason:
    | "turnFailed"
    | "settingsChanged"
    | "cancelled"
    | "inputRefused"
    | "stopped"
    | null;
  resumable: boolean;
  clearable: boolean;
  busy: boolean;
  steering: boolean;
  statusText: string;
  statusLevel: "info" | "warning" | "error";
  cards: QueueCardDto[];
}

export interface SettingChoiceDto {
  id: string;
  label: string;
  description: string | null;
  tooltip: string | null;
  group: string | null;
  selected: boolean;
  enabled: boolean;
}

export interface SettingControlDto {
  value: string;
  description: string | null;
  enabled: boolean;
  loading: boolean;
  error: string | null;
  choices: SettingChoiceDto[];
}

export interface ConnectControlDto {
  enabled: boolean;
  loading: boolean;
  error: string | null;
}

export interface SelectorsSnapshotDto {
  agent: SettingControlDto | null;
  model: SettingControlDto | null;
  thinking: SettingControlDto | null;
  options: SettingControlDto | null;
  connect: ConnectControlDto | null;
  enabled: boolean;
  agentSwitchPending: boolean;
  status: string;
}

export interface ContextUsageDto {
  used: number | null;
  window: number | null;
  percent: number | null;
  tone: "idle" | "warning" | "error";
  label: string;
}

export interface NoticeDto {
  id: string;
  message: string;
  level: "info" | "warning" | "error";
}

export interface ComposerSnapshotDto {
  incarnation: number | null;
  proposalJson: string | null;
  completionPolicyJson: string | null;
  sendShortcut: string | null;
  placeholder: string;
  attachDisabled: boolean;
  sendDisabled: boolean;
  sendPending: boolean;
  queueMode: "prompt" | "steer" | "followUp";
  stopVisible: boolean;
  stopDisabled: boolean;
  stopUnavailable: boolean;
  stopClearsQueue: boolean;
  composing: boolean;
  submissionSequence: number;
  deliveryHint: string | null;
  deferredHint: boolean;
  attachments: AttachmentDto[];
  completion: CompletionDto | null;
  permissions: PermissionPromptDto[];
  extension: ExtensionPromptDto | null;
  queue: QueueSnapshotDto;
  selectors: SelectorsSnapshotDto;
  contextUsage: ContextUsageDto | null;
  notices: NoticeDto[];
}

export interface SessionMetaSnapshotDto {
  status: "disconnected" | "loading" | "reconnecting" | "ready";
  statusMessage: string | null;
  sessionKeyJson: string;
  title: string;
  runtimeState: string;
  agentMarkKey: string | null;
  readingNamespace: number;
  incarnation: number | null;
  publication: number;
  transcriptRev: number;
  rowCount: number;
  vcs: VcsSummaryDto | null;
  history: HistoryPagingDto;
  navigation: NavigationDto;
  composer: ComposerSnapshotDto | null;
}

export interface TranscriptRowPatchDto {
  index: number;
  row: TranscriptRowDto;
}

export interface SessionTranscriptDeltaDto {
  unchanged: boolean;
  reset: boolean;
  rev: number;
  total: number;
  patchStart: number;
  prependRows: TranscriptRowDto[];
  tailRows: TranscriptRowDto[];
  patches: TranscriptRowPatchDto[];
}

export interface SessionReaderHandle {
  meta(): SessionMetaSnapshotDto;
  metaIfChanged?(): SessionMetaSnapshotDto | null;
  pullTranscriptDelta(): SessionTranscriptDeltaDto;
  rowCount(): number;
  rowAt(index: number): TranscriptRowDto | null;
  dispose(): void;
}

export interface SessionConversationSnapshotDto {
  status: "disconnected" | "loading" | "reconnecting" | "ready";
  statusMessage: string | null;
  sessionKeyJson: string;
  title: string;
  runtimeState: string;
  agentMarkKey: string | null;
  readingNamespace: number;
  incarnation: number | null;
  publication: number;
  vcs: VcsSummaryDto | null;
  rows: TranscriptRowDto[];
  history: HistoryPagingDto;
  navigation: NavigationDto;
  composer: ComposerSnapshotDto | null;
}

export interface SubagentEvidenceDto {
  isSaved: boolean;
  facts: string;
  task: string;
  transcript: string;
  output: string;
  source: string;
}

export interface SubagentSteerReceiptDto {
  requestId: string | null;
  phase: "idle" | "sending" | "queued" | "delivered" | "refused" | "unknown";
  reason: string | null;
  canProbeReceipt: boolean;
  messagePreview: string | null;
}

export interface SubagentSteerDto {
  supported: boolean;
  visible: boolean;
  canSend: boolean;
  sending: boolean;
  maxBytes: number;
  disabledReason: string | null;
  receipt: SubagentSteerReceiptDto | null;
}

export interface SubagentPanelSnapshotDto {
  status: "loading" | "ready" | "unavailable";
  subagentKeyJson: string;
  parentSessionKeyJson: string;
  parentTitle: string;
  title: string;
  state:
    | "queued"
    | "running"
    | "complete"
    | "failed"
    | "partial"
    | "paused"
    | "stopped"
    | "rejected";
  stateLabel: string;
  kindLabel: string;
  role: string | null;
  model: string | null;
  provider: string | null;
  thinking: string | null;
  currentTool: string | null;
  turnCount: number | null;
  toolCount: number | null;
  elapsedText: string | null;
  freshness: "live" | "lastKnown" | "disconnected" | null;
  observationConnected: boolean;
  observationRevision: number;
  targetEpoch: string;
  subscribed: boolean;
  readingStatus: "loading" | "canonical" | "liveOnly" | "evidence" | "empty" | "unavailable";
  readingNotice: string | null;
  readingLastGood: boolean;
  inspecting: boolean;
  canInspect: boolean;
  inspectionError: string | null;
  publication: number;
  rows: TranscriptRowDto[];
  evidence: SubagentEvidenceDto | null;
  steer: SubagentSteerDto;
}

export interface DraftEmptySnapshotDto {
  workspaceKey: string | null;
  connected: boolean;
  busy: boolean;
  resetSeq: number;
  resetWorkspaceKey: string | null;
}

export interface PickedFileInputDto {
  name: string;
  base64: string;
}

export type SessionBridgeCommand =
  | { type: "focusSession"; sessionKeyJson: string }
  | {
      type: "requestHistory";
      sessionKeyJson: string;
      direction: "older" | "newer" | "tail";
      trigger: "reader" | "viewportFill";
      generation: number;
    }
  | {
      type: "navigateMessages";
      sessionKeyJson: string;
      action: "jumpLatest" | "follow" | "unfollow";
    }
  | {
      type: "composerEditorEvent";
      sessionKeyJson: string;
      eventName: "editor" | "send" | "measure" | "completion" | "attachmentPaste";
      dataJson: string;
    }
  | { type: "composerSend"; sessionKeyJson: string }
  | { type: "retryLocalMessage"; sessionKeyJson: string; clientMessageId: string }
  | { type: "editLocalMessage"; sessionKeyJson: string; clientMessageId: string }
  | { type: "dismissLocalMessage"; sessionKeyJson: string; clientMessageId: string }
  | { type: "composerStop"; sessionKeyJson: string }
  | { type: "composerRemoveAttachment"; sessionKeyJson: string; id: string }
  | { type: "composerImportPaths"; sessionKeyJson: string; paths: string[] }
  | { type: "composerImportFiles"; sessionKeyJson: string; files: PickedFileInputDto[] }
  | { type: "openFileLink"; path: string; line?: number | null; column?: number | null }
  | { type: "openExternalUrl"; url: string }
  | { type: "composerSelectCompletion"; sessionKeyJson: string; index: number }
  | { type: "composerRetryDiscovery"; sessionKeyJson: string }
  | {
      type: "composerSelectSetting";
      sessionKeyJson: string;
      slot: "agent" | "model" | "thinking" | "options";
      choiceId: string;
    }
  | { type: "composerConnect"; sessionKeyJson: string }
  | {
      type: "composerDecidePermission";
      sessionKeyJson: string;
      requestId: string;
      optionId: string | null;
    }
  | {
      type: "composerRespondExtension";
      sessionKeyJson: string;
      version: number;
      answerKind: "text" | "confirm" | "cancel";
      value?: string | null;
      confirmed?: boolean | null;
    }
  | { type: "composerQueueClear"; sessionKeyJson: string }
  | {
      type: "composerQueueItemAction";
      sessionKeyJson: string;
      itemId: string;
      action:
        | "edit"
        | "replaceText"
        | "delete"
        | "priority"
        | "moveUp"
        | "moveDown"
        | "sendNow"
        | "resume";
      text?: string | null;
    }
  | {
      type: "composerSelectQueueMode";
      sessionKeyJson: string;
      mode: "prompt" | "steer" | "followUp";
    }
  | { type: "draftSubmit"; workspaceKeyJson: string; text: string }
  | { type: "createSession" }
  | { type: "renameSession"; sessionKeyJson: string; name: string }
  | { type: "clearRenameStatus" }
  | { type: "inspectSubagent"; subagentKeyJson: string }
  | { type: "uninspectSubagent"; subagentKeyJson: string }
  | { type: "steerSubagent"; subagentKeyJson: string; message: string }
  | { type: "probeSubagentSteerReceipt"; subagentKeyJson: string; requestId: string };

export interface SessionsBridgeAdapter {
  subscribe(): number;
  flush?(): void;
  acquireReadingDemand(token: string, sessionKeyJson: string): boolean;
  releaseReadingDemand(token: string): boolean;
  setReadingVisible(sessionKeyJson: string, visible: boolean, focused: boolean): boolean;
  workspaceSnapshot(): WorkspaceSessionsSnapshotDto;
  sessionHeader(sessionKeyJson: string): VcsSummaryDto | null;
  sessionSubagents(sessionKeyJson: string): SubagentHeaderSummaryDto | null;
  subagentSnapshot?(subagentKeyJson: string): SubagentPanelSnapshotDto;
  openSession(sessionKeyJson: string): SessionReaderHandle;
  draftSnapshot(workspaceKeyJson?: string | null): DraftEmptySnapshotDto;
  imageDataUri(sessionKeyJson: string, sectionKey: string): string | null;
  composerAttachmentDataUri(sessionKeyJson: string, attachmentId: string): string | null;
  dispatch(commandJson: string): ActionResultDto;
}

export function emptyWorkspaceSessionsSnapshot(): WorkspaceSessionsSnapshotDto {
  return {
    connected: false,
    hasWorkspace: false,
    hasService: false,
    workspaceKey: null,
    createDisabled: true,
    sessions: [],
    vcs: null,
    renameStatus: null,
  };
}

export function emptySessionSnapshot(
  sessionKeyJson: string,
): SessionConversationSnapshotDto {
  return {
    status: "loading",
    statusMessage: null,
    sessionKeyJson,
    title: "",
    runtimeState: "dormant",
    agentMarkKey: null,
    readingNamespace: 0,
    incarnation: null,
    publication: 0,
    vcs: null,
    rows: [],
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
    navigation: {
      canJumpLatest: false,
      following: true,
    },
    composer: null,
  };
}

export function emptySubagentSnapshot(
  subagentKeyJson: string,
): SubagentPanelSnapshotDto {
  return {
    status: "loading",
    subagentKeyJson,
    parentSessionKeyJson: "",
    parentTitle: "",
    title: "",
    state: "stopped",
    stateLabel: "",
    kindLabel: "",
    role: null,
    model: null,
    provider: null,
    thinking: null,
    currentTool: null,
    turnCount: null,
    toolCount: null,
    elapsedText: null,
    freshness: null,
    observationConnected: false,
    observationRevision: 0,
    targetEpoch: "",
    subscribed: false,
    readingStatus: "loading",
    readingNotice: null,
    readingLastGood: false,
    inspecting: false,
    canInspect: false,
    inspectionError: null,
    publication: 0,
    rows: [],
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
  };
}

export function emptyDraftSnapshot(
  workspaceKey: string | null = null,
): DraftEmptySnapshotDto {
  return {
    workspaceKey,
    connected: false,
    busy: false,
    resetSeq: 0,
    resetWorkspaceKey: null,
  };
}
