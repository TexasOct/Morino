//! Strongly-typed `JsObject` DTOs shared between `morino-ui-sessions/native` and TSX.

use nsh_core::prelude::JsObject;
use serde::Deserialize;

/// Outcome returned after dispatching a session command.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct ActionResultDto {
    /// Whether the command was accepted and applied.
    pub ok: bool,
    /// Optional error message when `ok` is `false`.
    pub error: Option<String>,
}

impl ActionResultDto {
    pub fn ok() -> Self {
        Self {
            ok: true,
            error: None,
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(message.into()),
        }
    }
}

/// Workspace VCS branch and worktree summary shown in the pane header.
#[derive(Clone, Debug, Default, PartialEq, JsObject)]
pub struct VcsSummaryDto {
    /// Active Git branch name, if known.
    pub branch: Option<String>,
    /// Linked worktree directory name, if applicable.
    pub worktree: Option<String>,
    /// Whether the workspace points to a linked Git worktree.
    pub linked_worktree: bool,
}

/// One subagent entry shown in the pane header hover card.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SubagentItemDto {
    /// Stable presentation key derived from the subagent tree path.
    pub key: String,
    /// Display label or task title.
    pub label: String,
    /// Normalized state token (`queued`, `running`, `complete`, `failed`, `partial`, `paused`, `stopped`, `rejected`).
    pub state: String,
    /// Localized display label for the state.
    pub state_label: String,
    /// Localized display label for the node kind.
    pub kind_label: String,
    /// Tree nesting depth (0 for top-level subagents).
    pub depth: u32,
    /// Active tool name reported for this subagent, if any.
    pub current_tool: Option<String>,
    /// Reported turn count, if known.
    pub turn_count: Option<u32>,
    /// Reported tool call count, if known.
    pub tool_count: Option<u32>,
    /// Formatted elapsed duration for finished subagents, if known.
    pub elapsed_text: Option<String>,
    /// Observation freshness label (`live`, `stale`, `disconnected`), if reported.
    pub freshness: Option<String>,
    /// Surface resource key (`subagent:{...}`) used to open this child's panel.
    pub panel_resource_key: String,
    /// Whether this child currently accepts live steering input.
    pub can_steer: bool,
}

/// Subagent status summary shown as a header pill with hover list.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SubagentHeaderSummaryDto {
    /// Total visible subagents in the projected list.
    pub total_count: u32,
    /// Count of subagents currently queued or running.
    pub running_count: u32,
    /// Count of subagents in failed or rejected state.
    pub failed_count: u32,
    /// Count of subagents paused / requiring attention.
    pub attention_count: u32,
    /// Aggregate pill tone (`running`, `attention`, `error`, `done`, `idle`).
    pub status: String,
    /// Whether the parent session's subagent observation feed is connected.
    pub connected: bool,
    /// Count of omitted root/child entries due to snapshot bounds.
    pub omitted_count: u32,
    /// Optional protocol error detail.
    pub error: Option<String>,
    /// Ordered subagent entries for the hover list.
    pub items: Vec<SubagentItemDto>,
}

/// One session row displayed in the sidebar.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SidebarSessionDto {
    /// Serialized `SessionKey` JSON string.
    pub session_key_json: String,
    /// Surface resource key (`session:{...}`).
    pub resource_key: String,
    /// Display title for the session.
    pub title: String,
    /// Optional agent brand mark key.
    pub agent_mark_key: Option<String>,
    /// Tab status light (`idle`, `running`, `done`, `error`).
    pub status_light: String,
    /// Whether the session requires user attention.
    pub attention: bool,
    /// Whether the session has unread completion activity.
    pub unread: bool,
    /// Whether the session runtime is currently active.
    pub running: bool,
    /// Whether renaming this session is currently allowed.
    pub can_rename: bool,
    /// Close negotiation mode (`direct`, `confirm`, `decide`).
    pub close_kind: String,
    /// Unix timestamp in milliseconds of the last recorded activity.
    pub last_activity_ms: Option<u64>,
}

/// Status of the active Rust rename ticket.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct RenameStatusDto {
    /// Serialized `SessionKey` JSON targeted by the rename ticket.
    pub session_key_json: String,
    /// Whether the rename request is still in flight.
    pub pending: bool,
    /// Whether the rename request completed successfully.
    pub completed: bool,
    /// Optional error message if the rename failed.
    pub error: Option<String>,
}

/// Workspace-scoped sidebar sessions snapshot projected directly as a `JsObject`.
#[derive(Clone, Debug, Default, PartialEq, JsObject)]
pub struct WorkspaceSessionsSnapshotDto {
    /// Whether the sessions worker is connected to a backend service.
    pub connected: bool,
    /// Whether a workspace is currently selected.
    pub has_workspace: bool,
    /// Whether a matching backend service is available.
    pub has_service: bool,
    /// Serialized `WorkspaceKey` JSON string for the active scope.
    pub workspace_key: Option<String>,
    /// Whether creating a new session is currently disabled.
    pub create_disabled: bool,
    /// Sidebar session entries in display order.
    pub sessions: Vec<SidebarSessionDto>,
    /// Active workspace VCS summary, if available.
    pub vcs: Option<VcsSummaryDto>,
    /// Active rename ticket status, if any.
    pub rename_status: Option<RenameStatusDto>,
}

impl WorkspaceSessionsSnapshotDto {
    pub fn unavailable() -> Self {
        Self {
            connected: false,
            has_workspace: false,
            has_service: false,
            workspace_key: None,
            create_disabled: true,
            sessions: Vec::new(),
            vcs: None,
            rename_status: None,
        }
    }
}

/// Attached prompt text file metadata and contents.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct PromptFileDto {
    /// Display file name.
    pub name: String,
    /// Plain-text file contents.
    pub text: String,
}

/// One rendered content section inside a transcript row.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SectionDto {
    /// Stable section key used for image cache lookups.
    pub key: String,
    /// Presentation kind (`body`, `inset`, `code`).
    pub presentation: String,
    /// Whether this section is actively streaming.
    pub streaming: bool,
    /// Optional display label or caption.
    pub label: String,
    /// Raw section text content.
    pub text: String,
    /// Content kind (`plain`, `markdown`, `terminal`, `code`).
    pub kind: String,
    /// Optional syntax language identifier for code sections.
    pub code_language: Option<String>,
    /// Optional pre-formatted display string.
    pub formatted: Option<String>,
    /// Whether an image payload is attached to this section.
    pub has_image: bool,
    /// Optional display label for the attached image.
    pub image_label: Option<String>,
    /// Optional MIME type for the attached image.
    pub image_mime: Option<String>,
    /// Optional attached prompt file payload.
    pub file: Option<PromptFileDto>,
}

/// One projected transcript row rendered in the virtualized conversation list.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct TranscriptRowDto {
    /// Stable row identifier.
    pub id: String,
    /// Row presentation (`user`, `assistant`, `inset`, `notice`).
    pub presentation: String,
    /// Semantic activity visual category.
    pub activity_visual: String,
    /// Optional activity lifecycle state.
    pub activity_state: Option<String>,
    /// Optional alert severity tone.
    pub alert_tone: Option<String>,
    /// Whether this row groups child activity rows.
    pub group: bool,
    /// Whether this row renders as a collapsible disclosure.
    pub disclosure: bool,
    /// Whether this row can be expanded.
    pub expandable: bool,
    /// Whether this row represents an error outcome.
    pub error: bool,
    /// Consecutive repeat counter for deduplicated rows.
    pub repeat_count: u32,
    /// Primary row title.
    pub title: String,
    /// Compact secondary summary text.
    pub summary: String,
    /// Display status label.
    pub status: String,
    /// Display activity status label.
    pub activity_status: String,
    /// Screen-reader description for this row.
    pub accessibility_label: String,
    /// Pre-formatted HH:MM sent timestamp.
    pub sent_at_text: Option<String>,
    /// Work timer start epoch in milliseconds.
    pub work_started_at_ms: Option<u64>,
    /// Whether this row is a reply work-duration footer.
    pub work_footer: bool,
    /// Pre-formatted execution duration string.
    pub execution_duration_text: Option<String>,
    /// Whether extra turn spacing should follow this row.
    pub turn_break_after: bool,
    /// Aggregated assistant reply text for one-click copy.
    pub reply_copy_text: Option<String>,
    /// Timestamp displayed beside reply actions.
    pub reply_timestamp: Option<String>,
    /// Content sections belonging to this row.
    pub sections: Vec<SectionDto>,
    /// Nested child rows when `group` is `true`.
    pub children: Vec<TranscriptRowDto>,
    /// Whether `status` carries activity progress text.
    pub status_is_activity: bool,
    /// Whether this row displays status text only.
    pub status_only: bool,
    /// Whether this row uses compact info styling.
    pub compact_info: bool,
    /// Whether this row groups shell commands.
    pub command_group: bool,
    /// Delivery lifecycle (`sending`, `confirmed`, `failed`, `unknown`).
    pub delivery_state: String,
    /// Localized delivery failure or uncertainty message, if any.
    pub delivery_error: Option<String>,
    /// Stable local client message ID for retry/edit/dismiss commands.
    pub client_message_id: Option<String>,
    /// Unix epoch ms when the local message was created.
    pub local_created_at_ms: Option<u64>,
}

/// One in-place replacement patch for a single transcript row.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct TranscriptRowPatchDto {
    /// Zero-based row index inside the transcript array.
    pub index: u32,
    /// Updated row payload.
    pub row: TranscriptRowDto,
}

/// Incremental transcript delta returned by `SessionReader.pullTranscriptDelta()`.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SessionTranscriptDeltaDto {
    /// When `true`, the transcript is unchanged since the reader's previous pull.
    pub unchanged: bool,
    /// When `true`, TSX must replace its row list with `tailRows`.
    pub reset: bool,
    /// Monotonic transcript projection revision for this session.
    pub rev: u64,
    /// Total number of rows in the current transcript snapshot.
    pub total: u32,
    /// Starting index where `tailRows` replaces/appends onto the previous array.
    pub patch_start: u32,
    /// Older rows inserted ahead of the existing list when history prepends.
    pub prepend_rows: Vec<TranscriptRowDto>,
    /// Replacement tail slice (or full list when `reset` is `true`).
    pub tail_rows: Vec<TranscriptRowDto>,
    /// Sparse single-row patches when row count and IDs match.
    pub patches: Vec<TranscriptRowPatchDto>,
}

/// Transcript history paging status.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct HistoryPagingDto {
    /// Paging state (`idle`, `loading`, `loadingNewer`, `failed`).
    pub load: String,
    /// Optional machine-readable error code when `load == "failed"`.
    pub error_code: Option<String>,
    /// Whether loaded pages are stale relative to the backend.
    pub stale: bool,
    /// Whether older history pages can be requested.
    pub has_earlier: bool,
    /// Whether newer history pages can be requested.
    pub has_newer: bool,
    /// Whether the reader is detached from the live tail.
    pub detached: bool,
    /// Number of loaded history pages.
    pub pages: u64,
    /// Active request generation token for paging requests.
    pub request_generation: u64,
}

impl Default for HistoryPagingDto {
    fn default() -> Self {
        Self {
            load: "idle".to_owned(),
            error_code: None,
            stale: false,
            has_earlier: false,
            has_newer: false,
            detached: false,
            pages: 0,
            request_generation: 0,
        }
    }
}

/// Reader tail-following and jump-to-latest navigation flags.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct NavigationDto {
    /// Whether the jump-to-latest control should be enabled.
    pub can_jump_latest: bool,
    /// Whether the transcript view is following live tail updates.
    pub following: bool,
}

impl Default for NavigationDto {
    fn default() -> Self {
        Self {
            can_jump_latest: false,
            following: true,
        }
    }
}

/// One pending attachment staged inside the composer tray.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct AttachmentDto {
    /// Stable attachment occurrence id.
    pub id: String,
    /// Display file or image name.
    pub label: String,
    /// MIME type string.
    pub mime: String,
    /// Pre-formatted human-readable size string.
    pub size_text: String,
    /// Whether this attachment is an image thumbnail.
    pub is_image: bool,
    /// Whether the attachment is still loading.
    pub loading: bool,
    /// Optional error message if loading failed.
    pub failed_message: Option<String>,
    /// Whether the user may remove this attachment.
    pub removable: bool,
}

/// One row inside the composer slash/file completion popup.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct CompletionItemDto {
    /// Zero-based completion row index.
    pub index: u32,
    /// Stable completion item id.
    pub id: String,
    /// Trigger sigil (`/` or `@`).
    pub trigger: String,
    /// Primary display label.
    pub primary_label: String,
    /// Preview label shown beside or after the primary label.
    pub preview_label: String,
    /// Optional short description.
    pub description: String,
    /// Whether this completion references a directory.
    pub is_directory: bool,
    /// Whether this item is currently highlighted.
    pub selected: bool,
}

/// Active completion popup state for the composer.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct CompletionDto {
    /// Filtered completion rows.
    pub items: Vec<CompletionItemDto>,
    /// Optional discovery failure warning message.
    pub warning: Option<String>,
    /// Whether accepting the current selection is disabled.
    pub accept_disabled: bool,
}

/// One selectable choice inside a permission prompt banner.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct PermissionOptionDto {
    /// Option identifier sent back in `composerDecidePermission`.
    pub id: String,
    /// Display label for the option button.
    pub label: String,
    /// Option kind (`allowOnce`, `allowAlways`, `rejectOnce`, `rejectAlways`).
    pub kind: String,
}

/// One pending tool permission request banner.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct PermissionPromptDto {
    /// Permission request identifier.
    pub request_id: String,
    /// Tool name requesting permission.
    pub tool: String,
    /// Human-readable prompt title.
    pub title: String,
    /// Whether response buttons are enabled.
    pub enabled: bool,
    /// Status text describing the request state.
    pub status: String,
    /// Available response choices.
    pub options: Vec<PermissionOptionDto>,
}

/// Active extension prompt awaiting user input in the composer shelf.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct ExtensionPromptDto {
    /// Extension request identifier.
    pub request_id: String,
    /// Monotonic prompt version fencing stale answers.
    pub version: u64,
    /// Prompt method (`select`, `confirm`, `input`, `editor`).
    pub method: String,
    /// Optional prompt title.
    pub title: Option<String>,
    /// Optional prompt message body.
    pub message: Option<String>,
    /// Optional input placeholder text.
    pub placeholder: Option<String>,
    /// Optional prefilled input text.
    pub prefill: Option<String>,
    /// Selectable options when `method == "select"`.
    pub options: Vec<String>,
    /// Remaining deadline duration in milliseconds, if bounded.
    pub deadline_remaining_ms: Option<u64>,
    /// Whether controls are currently interactive.
    pub enabled: bool,
    /// Status text for this prompt.
    pub status: String,
}

/// One queued prompt card rendered above the composer.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct QueueCardDto {
    /// Queue item sequence id.
    pub id: String,
    /// Delivery mode (`prompt`, `steer`, `followUp`).
    pub mode: String,
    /// Queued prompt text preview.
    pub text: String,
    /// Number of attached images in the queued item.
    pub image_count: u32,
    /// Whether editing/deleting this card is allowed.
    pub mutable: bool,
    /// Whether the resume action is shown.
    pub resume: bool,
    /// Whether this card is flagged priority.
    pub priority: bool,
    /// Whether send-now is allowed.
    pub send_now: bool,
    /// Whether moving up is allowed.
    pub can_move_up: bool,
    /// Whether moving down is allowed.
    pub can_move_down: bool,
    /// Whether a mutation is currently in flight for this card.
    pub mutating: bool,
}

/// Session prompt queue state snapshot.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct QueueSnapshotDto {
    /// Whether queue dispatch is currently paused.
    pub paused: bool,
    /// Optional pause reason identifier.
    pub pause_reason: Option<String>,
    /// Whether the queue can be resumed.
    pub resumable: bool,
    /// Whether the queue can be cleared.
    pub clearable: bool,
    /// Whether queue operations are currently busy.
    pub busy: bool,
    /// Whether a steer request is active.
    pub steering: bool,
    /// Inline queue status message.
    pub status_text: String,
    /// Status severity level (`info`, `warning`, `error`).
    pub status_level: String,
    /// Queued cards in execution order.
    pub cards: Vec<QueueCardDto>,
}

impl Default for QueueSnapshotDto {
    fn default() -> Self {
        Self {
            paused: false,
            pause_reason: None,
            resumable: false,
            clearable: false,
            busy: false,
            steering: false,
            status_text: String::new(),
            status_level: "info".to_owned(),
            cards: Vec::new(),
        }
    }
}

/// One choice inside an agent/model/thinking/options selector.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SettingChoiceDto {
    /// Stable option identifier.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Optional secondary description.
    pub description: Option<String>,
    /// Optional hover tooltip text.
    pub tooltip: Option<String>,
    /// Optional grouping header label.
    pub group: Option<String>,
    /// Whether this choice is currently selected.
    pub selected: bool,
    /// Whether this choice can be selected.
    pub enabled: bool,
}

/// Selector control state for one composer setting slot.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SettingControlDto {
    /// Currently selected label or value.
    pub value: String,
    /// Optional description for the selected value.
    pub description: Option<String>,
    /// Whether the control is enabled.
    pub enabled: bool,
    /// Whether choices are currently loading.
    pub loading: bool,
    /// Optional error message.
    pub error: Option<String>,
    /// Available choices.
    pub choices: Vec<SettingChoiceDto>,
}

/// Connection banner control state inside the composer shelf.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct ConnectControlDto {
    /// Whether the connect/retry button is enabled.
    pub enabled: bool,
    /// Whether connection is currently in progress.
    pub loading: bool,
    /// Optional error message.
    pub error: Option<String>,
}

/// Combined composer selector controls snapshot.
#[derive(Clone, Debug, Default, PartialEq, JsObject)]
pub struct SelectorsSnapshotDto {
    /// Agent selector control, if advertised.
    pub agent: Option<SettingControlDto>,
    /// Model selector control, if advertised.
    pub model: Option<SettingControlDto>,
    /// Thinking-effort selector control, if advertised.
    pub thinking: Option<SettingControlDto>,
    /// Additional options selector control, if advertised.
    pub options: Option<SettingControlDto>,
    /// Connect banner control when disconnected or awaiting handshake.
    pub connect: Option<ConnectControlDto>,
    /// Whether selectors are globally enabled.
    pub enabled: bool,
    /// Whether an agent switch is pending.
    pub agent_switch_pending: bool,
    /// Auxiliary selector status text.
    pub status: String,
}

/// Context window utilization ring metrics.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct ContextUsageDto {
    /// Used token count, if known.
    pub used: Option<u64>,
    /// Maximum context window token count, if known.
    pub window: Option<u64>,
    /// Utilization percentage (`0.0..=100.0`).
    pub percent: Option<f64>,
    /// Visual tone (`idle`, `warning`, `error`).
    pub tone: String,
    /// Formatted accessibility/tooltip label.
    pub label: String,
}

/// Transient toast notice emitted by the composer.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct NoticeDto {
    /// Unique notice identifier for deduplication.
    pub id: String,
    /// Localized notice message.
    pub message: String,
    /// Severity level (`info`, `warning`, `error`).
    pub level: String,
}

/// Complete composer shelf, editor, queue, and selector snapshot.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct ComposerSnapshotDto {
    /// Session incarnation owning this composer host.
    pub incarnation: Option<u64>,
    /// Serialized IME editor proposal payload for custody sync.
    pub proposal_json: Option<String>,
    /// Serialized completion policy JSON for editor trigger detection.
    pub completion_policy_json: Option<String>,
    /// Preferred send shortcut label.
    pub send_shortcut: Option<String>,
    /// Localized editor placeholder text.
    pub placeholder: String,
    /// Whether adding new attachments is currently disabled (e.g. offline).
    pub attach_disabled: bool,
    /// Whether the send button is disabled.
    pub send_disabled: bool,
    /// Whether a send request is pending.
    pub send_pending: bool,
    /// Active queue delivery mode (`prompt`, `steer`, `followUp`).
    pub queue_mode: String,
    /// Whether the stop button is visible.
    pub stop_visible: bool,
    /// Whether the stop button is disabled.
    pub stop_disabled: bool,
    /// Whether stop is currently unavailable for the runtime.
    pub stop_unavailable: bool,
    /// Whether stopping also clears queued prompts.
    pub stop_clears_queue: bool,
    /// Whether an IME composition is active.
    pub composing: bool,
    /// Monotonic submission sequence counter.
    pub submission_sequence: u64,
    /// Optional delivery hint text.
    pub delivery_hint: Option<String>,
    /// Whether the deferred-send hint is visible.
    pub deferred_hint: bool,
    /// Pending attachments tray items.
    pub attachments: Vec<AttachmentDto>,
    /// Active completion popup, if open.
    pub completion: Option<CompletionDto>,
    /// Active permission request banners.
    pub permissions: Vec<PermissionPromptDto>,
    /// Active extension input prompt, if any.
    pub extension: Option<ExtensionPromptDto>,
    /// Prompt queue state.
    pub queue: QueueSnapshotDto,
    /// Selector controls state.
    pub selectors: SelectorsSnapshotDto,
    /// Context window meter metrics, if available.
    pub context_usage: Option<ContextUsageDto>,
    /// Pending toast notices.
    pub notices: Vec<NoticeDto>,
}

/// Lightweight session metadata and composer snapshot without transcript rows.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SessionMetaSnapshotDto {
    /// Connection/loading state (`disconnected`, `loading`, `reconnecting`, `ready`).
    pub status: String,
    /// Optional status detail message.
    pub status_message: Option<String>,
    /// Serialized `SessionKey` JSON string.
    pub session_key_json: String,
    /// Session display title.
    pub title: String,
    /// Runtime state name.
    pub runtime_state: String,
    /// Optional agent brand mark key.
    pub agent_mark_key: Option<String>,
    /// Reading namespace counter.
    pub reading_namespace: u64,
    /// Session incarnation identifier.
    pub incarnation: Option<u64>,
    /// Monotonic session publication sequence.
    pub publication: u64,
    /// Monotonic transcript projection revision.
    pub transcript_rev: u64,
    /// Total number of transcript rows currently projected.
    pub row_count: u32,
    /// Workspace VCS summary, if available.
    pub vcs: Option<VcsSummaryDto>,
    /// History paging state.
    pub history: HistoryPagingDto,
    /// Tail-following and jump-to-latest navigation state.
    pub navigation: NavigationDto,
    /// Composer snapshot when a composer host is live.
    pub composer: Option<ComposerSnapshotDto>,
}

impl SessionMetaSnapshotDto {
    pub fn unavailable(session_key_json: &str) -> Self {
        Self {
            status: "loading".to_owned(),
            status_message: None,
            session_key_json: session_key_json.to_owned(),
            title: String::new(),
            runtime_state: "dormant".to_owned(),
            agent_mark_key: None,
            reading_namespace: 0,
            incarnation: None,
            publication: 0,
            transcript_rev: 0,
            row_count: 0,
            vcs: None,
            history: HistoryPagingDto::default(),
            navigation: NavigationDto::default(),
            composer: None,
        }
    }
}

/// Complete conversation snapshot including metadata, composer, and transcript rows.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SessionConversationSnapshotDto {
    /// Connection/loading state (`disconnected`, `loading`, `reconnecting`, `ready`).
    pub status: String,
    /// Optional status detail message.
    pub status_message: Option<String>,
    /// Serialized `SessionKey` JSON string.
    pub session_key_json: String,
    /// Session display title.
    pub title: String,
    /// Runtime state name.
    pub runtime_state: String,
    /// Optional agent brand mark key.
    pub agent_mark_key: Option<String>,
    /// Reading namespace counter.
    pub reading_namespace: u64,
    /// Session incarnation identifier.
    pub incarnation: Option<u64>,
    /// Monotonic session publication sequence.
    pub publication: u64,
    /// Workspace VCS summary, if available.
    pub vcs: Option<VcsSummaryDto>,
    /// Projected transcript rows.
    pub rows: Vec<TranscriptRowDto>,
    /// History paging state.
    pub history: HistoryPagingDto,
    /// Tail-following and jump-to-latest navigation state.
    pub navigation: NavigationDto,
    /// Composer snapshot when a composer host is live.
    pub composer: Option<ComposerSnapshotDto>,
}

impl SessionConversationSnapshotDto {
    pub fn unavailable(session_key_json: &str) -> Self {
        Self {
            status: "loading".to_owned(),
            status_message: None,
            session_key_json: session_key_json.to_owned(),
            title: String::new(),
            runtime_state: "dormant".to_owned(),
            agent_mark_key: None,
            reading_namespace: 0,
            incarnation: None,
            publication: 0,
            vcs: None,
            rows: Vec::new(),
            history: HistoryPagingDto::default(),
            navigation: NavigationDto::default(),
            composer: None,
        }
    }
}

/// Bounded producer or saved evidence shown when canonical child rows are unavailable.
#[derive(Clone, Debug, Default, PartialEq, JsObject)]
pub struct SubagentEvidenceDto {
    /// Whether this evidence came from saved artifacts rather than live inspection.
    pub is_saved: bool,
    /// Recorded metadata summary.
    pub facts: String,
    /// Task prompt excerpt, if reported.
    pub task: String,
    /// Bounded transcript preview text, if reported.
    pub transcript: String,
    /// Final output excerpt, if reported.
    pub output: String,
    /// Raw serialized inspection JSON.
    pub source: String,
}

/// Latest delivery receipt for a subagent steer command.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SubagentSteerReceiptDto {
    /// Original request ID when known.
    pub request_id: Option<String>,
    /// Delivery phase (`sending`, `queued`, `delivered`, `refused`, `unknown`).
    pub phase: String,
    /// Optional refusal or diagnostic reason.
    pub reason: Option<String>,
    /// Whether the user can trigger a receipt-only status probe.
    pub can_probe_receipt: bool,
    /// Compact single-line preview of the steered message.
    pub message_preview: Option<String>,
}

/// Capability-gated steer composer state for one subagent panel.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SubagentSteerDto {
    /// Whether the subagent supports steering (true while active/transient disconnect).
    pub supported: bool,
    /// Whether the simplified steer composer should be rendered.
    pub visible: bool,
    /// Whether sending a new steer message is currently permitted.
    pub can_send: bool,
    /// Whether a steer request is currently in flight.
    pub sending: bool,
    /// Maximum UTF-8 byte length permitted per steer message.
    pub max_bytes: u32,
    /// Optional localized hint explaining why send is disabled while visible.
    pub disabled_reason: Option<String>,
    /// Latest delivery receipt, if any.
    pub receipt: Option<SubagentSteerReceiptDto>,
}

impl Default for SubagentSteerDto {
    fn default() -> Self {
        Self {
            supported: false,
            visible: false,
            can_send: false,
            sending: false,
            max_bytes: morino_domain::session::subagents::observation::MAX_STEER_TEXT_BYTES as u32,
            disabled_reason: None,
            receipt: None,
        }
    }
}

/// Complete snapshot backing one dedicated tiling `SubagentPane`.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SubagentPanelSnapshotDto {
    /// Panel loading/readiness state (`loading`, `ready`, `unavailable`).
    pub status: String,
    /// Serialized `SubagentPanelKey` JSON string.
    pub subagent_key_json: String,
    /// Serialized parent `SessionKey` JSON string.
    pub parent_session_key_json: String,
    /// Parent session display title.
    pub parent_title: String,
    /// Human-readable subagent display title.
    pub title: String,
    /// Normalized subagent state token.
    pub state: String,
    /// Localized state label.
    pub state_label: String,
    /// Localized kind label.
    pub kind_label: String,
    /// Optional role label.
    pub role: Option<String>,
    /// Child model ID, if recorded.
    pub model: Option<String>,
    /// Child provider ID, if recorded.
    pub provider: Option<String>,
    /// Child thinking effort, if recorded.
    pub thinking: Option<String>,
    /// Active tool name, if running.
    pub current_tool: Option<String>,
    /// Reported turn count.
    pub turn_count: Option<u32>,
    /// Reported tool call count.
    pub tool_count: Option<u32>,
    /// Formatted elapsed duration for finished subagents.
    pub elapsed_text: Option<String>,
    /// Freshness label (`live`, `lastKnown`, `disconnected`).
    pub freshness: Option<String>,
    /// Whether the parent session's observation feed is connected.
    pub observation_connected: bool,
    /// Monotonic observation snapshot revision.
    pub observation_revision: u64,
    /// Current observation epoch for the child target (empty when unavailable).
    pub target_epoch: String,
    /// Whether an active live-push inspection subscription backs this child.
    pub subscribed: bool,
    /// Child reading state (`loading`, `canonical`, `liveOnly`, `evidence`, `empty`, `unavailable`).
    pub reading_status: String,
    /// Optional notice banner text (refreshing last-good or unavailable reason).
    pub reading_notice: Option<String>,
    /// Whether the shown reading rows are carried from a previous reply during refresh.
    pub reading_last_good: bool,
    /// Whether an inspection request for this child is currently in flight.
    pub inspecting: bool,
    /// Whether dispatching an inspection refresh is currently allowed.
    pub can_inspect: bool,
    /// Optional error text from the latest inspection attempt.
    pub inspection_error: Option<String>,
    /// Monotonic row publication counter for TranscriptView tail pinning.
    pub publication: u64,
    /// Projected transcript rows (shared with `SessionPane`).
    pub rows: Vec<TranscriptRowDto>,
    /// Fallback bounded or saved evidence when canonical rows are absent.
    pub evidence: Option<SubagentEvidenceDto>,
    /// Capability-gated simplified steer composer state.
    pub steer: SubagentSteerDto,
}

impl SubagentPanelSnapshotDto {
    pub fn unavailable(subagent_key_json: &str) -> Self {
        Self {
            status: "loading".to_owned(),
            subagent_key_json: subagent_key_json.to_owned(),
            parent_session_key_json: String::new(),
            parent_title: String::new(),
            title: String::new(),
            state: "stopped".to_owned(),
            state_label: String::new(),
            kind_label: String::new(),
            role: None,
            model: None,
            provider: None,
            thinking: None,
            current_tool: None,
            turn_count: None,
            tool_count: None,
            elapsed_text: None,
            freshness: None,
            observation_connected: false,
            observation_revision: 0,
            target_epoch: String::new(),
            subscribed: false,
            reading_status: "loading".to_owned(),
            reading_notice: None,
            reading_last_good: false,
            inspecting: false,
            can_inspect: false,
            inspection_error: None,
            publication: 0,
            rows: Vec::new(),
            evidence: None,
            steer: SubagentSteerDto::default(),
        }
    }
}

/// Empty-workspace first-prompt draft status snapshot.
#[derive(Clone, Debug, Default, PartialEq, JsObject)]
pub struct DraftEmptySnapshotDto {
    /// Active serialized `WorkspaceKey` JSON string.
    pub workspace_key: Option<String>,
    /// Whether the backend service is connected.
    pub connected: bool,
    /// Whether a first-prompt submission is in flight.
    pub busy: bool,
    /// Monotonic counter incremented when a draft handoff completes.
    pub reset_seq: u64,
    /// Workspace key whose local TSX draft text should be cleared.
    pub reset_workspace_key: Option<String>,
}

impl DraftEmptySnapshotDto {
    pub fn unavailable(workspace_key: Option<String>) -> Self {
        Self {
            workspace_key,
            connected: false,
            busy: false,
            reset_seq: 0,
            reset_workspace_key: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PickedFileInputDto {
    pub name: String,
    pub base64: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(crate) enum SessionBridgeCommand {
    FocusSession {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
    },
    RequestHistory {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        direction: String,
        trigger: String,
        generation: u64,
    },
    NavigateMessages {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        action: String,
    },
    ComposerEditorEvent {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        #[serde(rename = "eventName")]
        event_name: String,
        #[serde(rename = "dataJson")]
        data_json: String,
    },
    ComposerSend {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
    },
    RetryLocalMessage {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        #[serde(rename = "clientMessageId")]
        client_message_id: String,
    },
    EditLocalMessage {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        #[serde(rename = "clientMessageId")]
        client_message_id: String,
    },
    DismissLocalMessage {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        #[serde(rename = "clientMessageId")]
        client_message_id: String,
    },
    ComposerStop {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
    },
    ComposerRemoveAttachment {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        id: String,
    },
    ComposerImportPaths {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        paths: Vec<String>,
    },
    ComposerImportFiles {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        files: Vec<PickedFileInputDto>,
    },
    OpenFileLink {
        path: String,
        line: Option<u32>,
        column: Option<u32>,
    },
    OpenExternalUrl {
        url: String,
    },
    ComposerSelectCompletion {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        index: usize,
    },
    ComposerRetryDiscovery {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
    },
    ComposerSelectSetting {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        slot: String,
        #[serde(rename = "choiceId")]
        choice_id: String,
    },
    ComposerConnect {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
    },
    ComposerDecidePermission {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        #[serde(rename = "requestId")]
        request_id: String,
        #[serde(rename = "optionId")]
        option_id: Option<String>,
    },
    ComposerRespondExtension {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        version: u64,
        #[serde(rename = "answerKind")]
        answer_kind: String,
        value: Option<String>,
        confirmed: Option<bool>,
    },
    ComposerQueueClear {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
    },
    ComposerQueueItemAction {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        #[serde(rename = "itemId")]
        item_id: String,
        action: String,
        text: Option<String>,
    },
    ComposerSelectQueueMode {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        mode: String,
    },
    DraftSubmit {
        #[serde(rename = "workspaceKeyJson")]
        workspace_key_json: String,
        text: String,
    },
    CreateSession,
    RenameSession {
        #[serde(rename = "sessionKeyJson")]
        session_key_json: String,
        name: String,
    },
    ClearRenameStatus,
    InspectSubagent {
        #[serde(rename = "subagentKeyJson")]
        subagent_key_json: String,
    },
    UninspectSubagent {
        #[serde(rename = "subagentKeyJson")]
        subagent_key_json: String,
    },
    SteerSubagent {
        #[serde(rename = "subagentKeyJson")]
        subagent_key_json: String,
        message: String,
    },
    ProbeSubagentSteerReceipt {
        #[serde(rename = "subagentKeyJson")]
        subagent_key_json: String,
        #[serde(rename = "requestId")]
        request_id: String,
    },
}
