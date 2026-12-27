//! The one native row DTO and its projection, shared by parent sessions and
//! child conversations.
//!
//! Matching, tool pairing, hidden-source policy and completion handoff stay in
//! [`crate::message::presentation`]; action chains stay in [`crate::message::groups`]. This module
//! only turns their rows into immutable records a renderer can key and paint.
use std::{
    borrow::Cow,
    collections::HashMap,
    ops::Deref,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use morino_domain::{
    ActivityState,
    session::{
        PromptFile,
        activity::ActivityTiming,
        message::{ExtensionNotificationLevel, MessageRole},
    },
};
use morino_plugin_sdk::i18n::{format::SentAt, message::UiValue};
use morino_ui_kit::design::FeedbackLevel;
use morino_ui_text::native::ReadingKind;

use crate::message::{
    content::{Content, ContentKind, PreparedImage},
    groups::ActivityGroups,
    locale::{self, SessionLocale},
    presentation::{DisplayBody, DisplayKey, DisplayRow, InformationKind, SectionKind},
};

mod diagnostic_report;

static NEXT_NAMESPACE: AtomicU64 = AtomicU64::new(1);

/// A fresh row namespace for one presentation owner. A replaced source never
/// inherits another reading's disclosure through an equal display key.
pub fn next_namespace() -> u64 {
    NEXT_NAMESPACE.fetch_add(1, Ordering::Relaxed)
}

/// One row identity: its presentation owner's namespace plus its display key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RowId(u64, DisplayKey);

impl RowId {
    pub(crate) fn new(namespace: u64, key: DisplayKey) -> Self {
        Self(namespace, key)
    }

    pub fn namespace(self) -> u64 {
        self.0
    }

    pub fn display_key(self) -> u64 {
        self.1.0
    }

    pub fn key_string(self) -> String {
        format!("{}:{}", self.0, self.1.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectionPresentation {
    Body,
    Inset,
    Code,
}

/// Owning row, source key, section index and content index.
pub type SectionKey = (RowId, Option<u64>, usize, usize);

#[derive(Clone, Debug)]
pub struct Section {
    /// Exact source identity plus its content occurrence, not label/text identity.
    pub key: SectionKey,
    pub presentation: SectionPresentation,
    /// Prose backed by a live rather than a committed timeline source.
    pub(crate) streaming: bool,
    pub label: String,
    pub text: Arc<str>,
    pub kind: ReadingKind,
    pub formatted: Option<Arc<str>>,
    pub markdown_context: Option<Arc<str>>,
    pub image: Option<PreparedImage>,
    pub file: Option<PromptFile>,
}

impl Section {
    pub fn formatted_display(&self) -> Option<Cow<'_, str>> {
        if let Some(formatted) = &self.formatted {
            return Some(Cow::Borrowed(formatted.as_ref()));
        }
        if matches!(&self.kind, ReadingKind::Code(Some(lang)) if lang == "json") {
            return crate::message::content::json::formatted(&self.text)
                .filter(|formatted| formatted.as_str() != self.text.as_ref())
                .map(Cow::Owned);
        }
        None
    }
}

impl PartialEq for Section {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.presentation == other.presentation
            && self.streaming == other.streaming
            && self.label == other.label
            && self.text == other.text
            && self.kind == other.kind
            && self.formatted == other.formatted
            && self.markdown_context == other.markdown_context
            && self.file == other.file
            && match (&self.image, &other.image) {
                // Native request ownership includes allocation identity, not
                // byte equality. Otherwise an each item signal suppresses a
                // same-byte replacement before its immutable image key sees it.
                (Some(a), Some(b)) => {
                    a.format() == b.format() && Arc::ptr_eq(&a.shared_bytes(), &b.shared_bytes())
                }
                (None, None) => true,
                _ => false,
            }
    }
}

/// Delivery lifecycle for an optimistic local user message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowDeliveryState {
    Sending,
    Failed,
    UnknownOutcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowPresentation {
    User,
    Assistant,
    Inset,
    Notice,
}

/// Typed visual identity, independent of translated labels and outcomes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActivityVisual {
    #[default]
    Other,
    Notice,
    DiagnosticReport,
    Tool,
    Thinking,
    Code,
    Group,
}

/// Cloning a row (including at an NSH `each` boundary) retains one immutable
/// record; it never recursively clones its sections, strings or child tree.
#[derive(Clone, Debug)]
pub struct TranscriptRow(Arc<RowRecord>);

impl Deref for TranscriptRow {
    type Target = RowRecord;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl PartialEq for TranscriptRow {
    fn eq(&self, other: &Self) -> bool {
        self.same_record(other) || self.0 == other.0
    }
}

impl TranscriptRow {
    /// Allocation identity of the immutable record, not native view identity.
    pub fn same_record(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

// Test fixtures may edit a private copy. Production consumers only borrow the
// immutable record, so a shared row cannot silently mutate behind an item signal.
#[cfg(test)]
impl TranscriptRow {
    pub(crate) fn from_test_record(record: RowRecord) -> Self {
        Self(Arc::new(record))
    }
}

#[cfg(test)]
impl std::ops::DerefMut for TranscriptRow {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowRecord {
    pub id: RowId,
    pub presentation: RowPresentation,
    pub activity_visual: ActivityVisual,
    /// Folded info rows carry the tone that frames them and colors their icon.
    /// It stays separate from `activity_visual` so groups never inherit it.
    pub alert: Option<FeedbackLevel>,
    pub title: String,
    /// Localized diagnostics/counts retained for accessibility, even when a
    /// terminal tool outcome replaces the visible status text.
    pub status: String,
    /// Distinguishes projected activity-state copy from arbitrary diagnostics.
    pub(crate) status_is_activity: bool,
    /// Explicit informational kinds, not ordinary system/custom prose.
    pub(crate) compact_info: bool,
    pub(crate) status_only: bool,
    pub(crate) command_group: bool,
    pub activity_state: Option<ActivityState>,
    /// Localized active group state, separate from its neutral operation count.
    pub activity_status: String,
    /// Result-owned elapsed time, never a locally estimated tool clock.
    pub execution_duration: Option<Duration>,
    pub summary: String,
    pub expandable: bool,
    pub disclosure: bool,
    pub sources: Vec<(u64, u64)>,
    pub accessibility_label: String,
    pub error: bool,
    /// Consecutive identical alert rows folded into this one.
    pub repeat_count: u32,
    pub sections: Vec<Section>,
    /// Authoritative producer send/result instant, formatted only at the local-time UI boundary.
    pub sent_at: Option<SentAt>,
    /// Real start of the live work timer; `None` for every other row.
    pub work_started_at: Option<Instant>,
    /// Typed work footer, including settled durations and the live timer.
    /// Views may group readable reply copy here without parsing localized text.
    pub work_footer: bool,
    /// A shared `ActivityGroups` header: its children are the action chain and
    /// its own disclosure stays separate from each child's payload disclosure.
    pub group: bool,
    pub children: Vec<TranscriptRow>,
    /// Delivery lifecycle for optimistic local user messages (`None` = confirmed).
    pub delivery_state: Option<RowDeliveryState>,
    /// Optional localized delivery failure or uncertainty reason.
    pub delivery_error: Option<String>,
    /// Stable local client correlation ID for retry/edit/dismiss commands.
    pub client_message_id: Option<String>,
    /// Creation time in Unix epoch ms (used to delay the sending indicator).
    pub local_created_at_ms: Option<u64>,
}

/// Project grouped rows into native records under one namespace.
pub fn project(
    namespace: u64,
    groups: &ActivityGroups,
    locale: &SessionLocale,
    started: Option<Instant>,
) -> Vec<TranscriptRow> {
    groups
        .rows
        .iter()
        .filter_map(|row| {
            let group = groups.headers.get(&row.key);
            // A header borrows its body from the last child. Classify the
            // group by its children, not by that incidental body kind.
            if !group.map_or_else(
                || user_visible(row),
                |g| g.children.iter().any(user_visible),
            ) {
                return None;
            }
            let mut native = native_row(namespace, row, locale, started);
            if let Some(group) = group {
                let native = Arc::get_mut(&mut native.0).expect("newly projected row");
                native.title = group.summary(locale);
                native.status = group.operations_label(locale);
                native.summary.clear();
                native.sections.clear();
                native.group = true;
                native.command_group = group.summary.commands_only();
                native.activity_visual = ActivityVisual::Group;
                native.compact_info = false;
                native.status_is_activity = false;
                native.disclosure = true;
                native.expandable = true;
                native.children = diagnostic_report::project_children(
                    namespace,
                    &group.children,
                    locale,
                    started,
                );
                // The header body is cloned from the last child. It must not
                // inherit that child's tone, outcome or duration.
                native.alert = None;
                native.activity_state = group_state(&native.children);
                native.error = native.children.iter().any(|child| {
                    child.error || child.activity_state == Some(ActivityState::Failed)
                });
                native.execution_duration = None;
                // Keep typed outcomes/error facts, but the group summary is
                // neutral on settlement. Individual children own diagnostics.
                native.activity_status = native
                    .activity_state
                    .filter(|state| {
                        matches!(
                            state,
                            ActivityState::Running
                                | ActivityState::Queued
                                | ActivityState::WaitingForInput
                        )
                    })
                    .map(|state| locale.text(locale::activity_state(state)))
                    .unwrap_or_default();
                native.accessibility_label = format!("{} · {}", native.title, native.status);
            }
            Some(native)
        })
        .collect::<Vec<_>>()
        .into_iter()
        .fold(Vec::new(), |mut rows, row| {
            if let Some(previous) = rows.last_mut()
                && same_alert_repeat(previous, &row)
            {
                let record = Arc::make_mut(&mut previous.0);
                record.repeat_count = record.repeat_count.saturating_add(row.repeat_count);
            } else {
                rows.push(row);
            }
            rows
        })
}

fn same_alert_repeat(a: &TranscriptRow, b: &TranscriptRow) -> bool {
    a.alert.is_some()
        && a.alert == b.alert
        && !a.group
        && !b.group
        && a.title == b.title
        && a.summary == b.summary
        && a.sections.len() == b.sections.len()
        && a.sections
            .iter()
            .zip(&b.sections)
            .all(|(left, right)| left.label == right.label && left.text == right.text)
}

/// Full authoritative projection with structural sharing of equal records.
///
/// This is deliberately not a delta projector: every field (including typed
/// tool facts, locale strings, timestamps and image allocation identity) still
/// comes from `project`. Reconciliation only retains a previous allocation when
/// the entire value is equal. Reparented survivors keep their record, but native
/// owner/disclosure policy continues to use `RowId`, never pointer identity.
/// Projection and reconciliation are O(N + payload comparison), with O(N)
/// temporary metadata. View-list/row clones are O(top-level rows)/O(1), not
/// recursive DTO clones. This does not virtualize reactive or native owners.
pub fn project_reusing(
    namespace: u64,
    groups: &ActivityGroups,
    locale: &SessionLocale,
    started: Option<Instant>,
    previous: &[TranscriptRow],
) -> Vec<TranscriptRow> {
    fn index<'a>(rows: &'a [TranscriptRow], previous: &mut HashMap<RowId, &'a TranscriptRow>) {
        for row in rows {
            previous.insert(row.id, row);
            index(&row.children, previous);
        }
    }
    fn retain(row: &mut TranscriptRow, previous: &HashMap<RowId, &TranscriptRow>) {
        let record = Arc::get_mut(&mut row.0).expect("newly projected row");
        for child in &mut record.children {
            retain(child, previous);
        }
        if let Some(old) = previous.get(&row.id)
            && *old == row
        {
            *row = (*old).clone();
        }
    }
    let mut old = HashMap::new();
    index(previous, &mut old);
    let mut projected = project(namespace, groups, locale, started);
    for row in &mut projected {
        retain(row, &old);
    }
    projected
}

/// Build an immutable optimistic local user transcript row with stable identity.
#[allow(clippy::too_many_arguments)]
pub fn local_user_row(
    namespace: u64,
    display_key: DisplayKey,
    source_key: u64,
    local_id: String,
    text: &str,
    images: &[morino_domain::session::PromptImage],
    files: &[PromptFile],
    delivery_state: RowDeliveryState,
    delivery_error: Option<String>,
    local_created_at_ms: u64,
    locale: &SessionLocale,
) -> TranscriptRow {
    let row_id = RowId::new(namespace, display_key);
    let mut sections = Vec::new();
    let mut idx = 0usize;
    for image in images {
        let block = morino_domain::session::message::ContentBlock::Image {
            mime_type: Some(image.mime_type.clone()),
            data: Some(image.data.to_string()),
        };
        let prepared = Content::blocks(std::slice::from_ref(&block), false).remove(0);
        let label = image
            .display_name
            .clone()
            .unwrap_or_else(|| image.mime_type.clone());
        sections.push(Section {
            key: (row_id, Some(source_key), 0, idx),
            presentation: SectionPresentation::Body,
            streaming: false,
            label,
            text: prepared.text,
            kind: ReadingKind::Plain,
            formatted: None,
            markdown_context: None,
            image: prepared.image,
            file: None,
        });
        idx += 1;
    }
    for file in files {
        sections.push(Section {
            key: (row_id, Some(source_key), 0, idx),
            presentation: SectionPresentation::Body,
            streaming: false,
            label: file.name.clone(),
            text: Arc::from(""),
            kind: ReadingKind::Plain,
            formatted: None,
            markdown_context: None,
            image: None,
            file: Some(file.clone()),
        });
        idx += 1;
    }
    if !text.trim().is_empty() {
        sections.push(Section {
            key: (row_id, Some(source_key), 0, idx),
            presentation: SectionPresentation::Body,
            streaming: false,
            label: String::new(),
            text: Arc::from(text),
            kind: ReadingKind::Plain,
            formatted: None,
            markdown_context: None,
            image: None,
            file: None,
        });
    }
    TranscriptRow(Arc::new(RowRecord {
        id: row_id,
        presentation: RowPresentation::User,
        activity_visual: ActivityVisual::Other,
        alert: None,
        title: String::new(),
        status: String::new(),
        status_is_activity: false,
        compact_info: false,
        status_only: false,
        command_group: false,
        activity_state: None,
        activity_status: String::new(),
        execution_duration: None,
        summary: String::new(),
        expandable: false,
        disclosure: false,
        sources: vec![(namespace, source_key)],
        accessibility_label: locale::role(&MessageRole::User)
            .map(|id| locale.text(id))
            .unwrap_or_default(),
        error: matches!(delivery_state, RowDeliveryState::Failed),
        repeat_count: 1,
        sections,
        sent_at: None,
        work_started_at: None,
        work_footer: false,
        group: false,
        children: Vec::new(),
        delivery_state: Some(delivery_state),
        delivery_error,
        client_message_id: Some(local_id),
        local_created_at_ms: Some(local_created_at_ms),
    }))
}

// Provider envelopes remain in Presentation for source fidelity, not in the
// user's reading surface. Classify by producer-owned kinds, never JSON keys.
fn user_visible(row: &DisplayRow) -> bool {
    !matches!(&row.body, DisplayBody::Information(info) if info.kind == InformationKind::Raw)
}

fn native_row(
    namespace: u64,
    row: &DisplayRow,
    locale: &SessionLocale,
    started: Option<Instant>,
) -> TranscriptRow {
    let mut native = RowRecord {
        id: RowId::new(namespace, row.key),
        presentation: RowPresentation::Notice,
        activity_visual: ActivityVisual::Other,
        alert: None,
        title: String::new(),
        status: String::new(),
        status_is_activity: false,
        compact_info: false,
        status_only: false,
        command_group: false,
        activity_state: None,
        activity_status: String::new(),
        execution_duration: None,
        summary: String::new(),
        expandable: false,
        disclosure: false,
        sources: row
            .sources
            .iter()
            .map(|source| (namespace, source.key.0))
            .collect(),
        accessibility_label: String::new(),
        error: false,
        repeat_count: 1,
        sections: Vec::new(),
        sent_at: row.sent_at,
        work_started_at: None,
        work_footer: false,
        group: false,
        children: Vec::new(),
        delivery_state: None,
        delivery_error: None,
        client_message_id: None,
        local_created_at_ms: None,
    };
    match &row.body {
        DisplayBody::Prose { role, blocks } => {
            native.presentation = if *role == MessageRole::User {
                RowPresentation::User
            } else {
                RowPresentation::Assistant
            };
            native.accessibility_label = locale::role(role)
                .map(|id| locale.text(id))
                .unwrap_or_else(|| match role {
                    MessageRole::Custom(label) | MessageRole::Unknown(label) => label.clone(),
                    _ => String::new(),
                });
            for (index, block) in blocks.iter().enumerate() {
                if let Some(text) = &block.text {
                    native.sections.push(Section {
                        key: (
                            native.id,
                            row.sources.get(index).map(|source| source.key.0),
                            0,
                            index,
                        ),
                        presentation: SectionPresentation::Body,
                        streaming: row
                            .sources
                            .get(index)
                            .is_some_and(|source| source.timeline_index.is_none()),
                        label: block
                            .file
                            .as_ref()
                            .map(|file| file.name.clone())
                            .unwrap_or_default(),
                        text: text.clone(),
                        kind: if *role == MessageRole::User {
                            ReadingKind::Plain
                        } else if block.literal_json {
                            ReadingKind::Code(Some("json".into()))
                        } else {
                            ReadingKind::Markdown
                        },
                        formatted: None,
                        markdown_context: block.markdown_context.clone(),
                        image: block.image.clone(),
                        file: block.file.clone(),
                    });
                }
            }
        }
        DisplayBody::Information(info) => {
            native.compact_info = matches!(
                info.kind,
                InformationKind::Notice(_)
                    | InformationKind::SupervisorNotice(_)
                    | InformationKind::MessageNotice(_)
                    | InformationKind::Diagnostic(_)
                    | InformationKind::MessageError
                    | InformationKind::Compaction
                    | InformationKind::Hook { .. }
                    | InformationKind::HookRetention { .. }
                    | InformationKind::Message(MessageRole::CompactionSummary)
            );
            native.activity_visual = match info.kind {
                InformationKind::Tool | InformationKind::Terminal => ActivityVisual::Tool,
                InformationKind::Thinking => ActivityVisual::Thinking,
                InformationKind::SupervisorNotice(_) | InformationKind::MessageNotice(_) => {
                    ActivityVisual::Notice
                }
                InformationKind::ExecutionCode | InformationKind::CodePreview => {
                    ActivityVisual::Code
                }
                _ => ActivityVisual::Other,
            };
            native.alert = match &info.kind {
                InformationKind::Notice(level) => Some(match level {
                    ExtensionNotificationLevel::Info => FeedbackLevel::Info,
                    ExtensionNotificationLevel::Warning
                    | ExtensionNotificationLevel::Unknown(_) => FeedbackLevel::Warning,
                    ExtensionNotificationLevel::Error => FeedbackLevel::Error,
                }),
                InformationKind::Diagnostic(_) | InformationKind::MessageError => {
                    Some(FeedbackLevel::Error)
                }
                _ => None,
            };
            native.disclosure = info.kind.supports_disclosure();
            native.presentation = if native.disclosure {
                RowPresentation::Inset
            } else {
                RowPresentation::Notice
            };
            native.title = info
                .label
                .clone()
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| {
                    if native.disclosure || native.compact_info {
                        locale::information(info, locale)
                    } else {
                        String::new()
                    }
                });
            native.summary = match (&info.summary.target, info.summary.preview.is_empty()) {
                (Some(target), false) => format!("{target} · {}", info.summary.preview),
                (Some(target), true) => target.clone(),
                (None, _) => info.summary.preview.clone(),
            };
            if !native.disclosure {
                native.summary.clear();
            }
            if let InformationKind::SupervisorNotice(notice) = &info.kind {
                let agent = crate::message::tool_summary::bounded(&notice.agent);
                native.summary = format!("{agent} · {}", native.summary);
                if notice.expects_reply == Some(true) {
                    native.summary.push_str(&format!(
                        " · {}",
                        locale.text(crate::i18n::SessionsMessage::SessionSupervisorReplyRequested)
                    ));
                }
            }
            if let InformationKind::MessageNotice(notice) = &info.kind {
                native.summary = locale::notice_summary(notice, locale);
            }
            native.status = match &info.kind {
                InformationKind::Hook { state, live } => {
                    locale.text(locale::hook_state(*state, *live))
                }
                _ => info
                    .state
                    .map(|state| locale.text(locale::activity_state(state)))
                    .unwrap_or_default(),
            };
            native.activity_state = info.state;
            native.status_is_activity = matches!(
                native.activity_visual,
                ActivityVisual::Tool | ActivityVisual::Thinking
            );
            if native.status_is_activity {
                native.execution_duration = info.execution_duration.or(match info.timing {
                    Some(
                        ActivityTiming::Completed { elapsed }
                        | ActivityTiming::Reported { elapsed },
                    ) => Some(elapsed),
                    _ => None,
                });
            } else if let Some(timing) = info.execution_duration {
                native.status.push_str(&format!(
                    " · {}",
                    crate::message::work_time::duration_text(timing)
                ));
            }
            native.error = info.error;
            // Keep compaction details in the source model only. A plain
            // non-disclosable row would otherwise show all sections inline.
            if matches!(
                info.kind,
                InformationKind::Compaction
                    | InformationKind::Message(MessageRole::CompactionSummary)
            ) {
                native.status_only = true;
                return TranscriptRow(Arc::new(native));
            }
            native.expandable = info.expandable;
            let mut sections = info
                .sections
                .iter()
                .enumerate()
                .filter(|(_, section)| {
                    section.kind != SectionKind::Source
                        || matches!(
                            info.kind,
                            InformationKind::SupervisorNotice(_)
                                | InformationKind::MessageNotice(_)
                        )
                })
                .collect::<Vec<_>>();
            if native.disclosure
                && info.state.is_some_and(|state| {
                    matches!(
                        state,
                        ActivityState::Succeeded
                            | ActivityState::Failed
                            | ActivityState::Cancelled
                            | ActivityState::Interrupted
                    )
                })
                && info
                    .sections
                    .iter()
                    .any(|section| section.kind == SectionKind::Output)
            {
                sections.sort_by_key(|(_, section)| match section.kind {
                    SectionKind::Output => 0,
                    SectionKind::Detail | SectionKind::TerminalMetadata => 1,
                    SectionKind::Input => 2,
                    SectionKind::Source => 3,
                });
            }
            for (section_index, section) in sections {
                for (content_index, content) in section.contents.iter().enumerate() {
                    let mut section = native_content(
                        native.id,
                        section
                            .sources
                            .first()
                            .or_else(|| row.sources.first())
                            .map(|s| s.key.0),
                        section_index,
                        content_index,
                        (&info.kind, section.kind),
                        content,
                        locale,
                    );
                    if matches!(info.kind, InformationKind::SupervisorNotice(_)) {
                        section.kind = ReadingKind::Plain;
                        section.formatted = None;
                        if section.label.is_empty() {
                            section.label = locale.text(match section_index {
                                0 => crate::i18n::SessionsMessage::SessionSupervisorRequestBody,
                                1 => crate::i18n::SessionsMessage::SessionSupervisorOriginalMessage,
                                _ => crate::i18n::SessionsMessage::SessionSupervisorDetails,
                            });
                        }
                    } else if matches!(info.kind, InformationKind::MessageNotice(_)) {
                        section.kind = ReadingKind::Plain;
                        section.formatted = None;
                        if section.label.is_empty() {
                            section.label = locale.text(if section_index == 0 {
                                crate::i18n::SessionsMessage::SessionSupervisorOriginalMessage
                            } else {
                                crate::i18n::SessionsMessage::SessionSupervisorDetails
                            });
                        }
                    } else if !native.disclosure {
                        section.label.clear();
                    }
                    native.sections.push(section);
                }
            }
            native.expandable &= !native.sections.is_empty();
        }
        DisplayBody::WorkDuration(elapsed) => {
            native.work_footer = true;
            native.title = locale.tr(
                crate::i18n::SessionsMessage::SessionWorkedFor,
                &[(
                    "duration",
                    UiValue::Text(crate::message::work_time::duration_text(*elapsed)),
                )],
            );
        }
        DisplayBody::LiveWorkTimer => {
            native.work_footer = true;
            native.title = locale.text(crate::i18n::SessionsMessage::SessionWorking);
            native.work_started_at = started;
        }
        DisplayBody::Placeholder => {
            native.title = locale.text(crate::i18n::SessionsMessage::SessionPhaseStreaming);
        }
    }
    TranscriptRow(Arc::new(native))
}

fn native_content(
    owner: RowId,
    source: Option<u64>,
    section: usize,
    index: usize,
    context: (&InformationKind, SectionKind),
    content: &Content,
    locale: &SessionLocale,
) -> Section {
    let (information, kind) = context;
    let (text_kind, presentation) = match content.kind {
        ContentKind::Code | ContentKind::Json | ContentKind::IncompleteJson => (
            ReadingKind::Code(content.language().map(str::to_owned)),
            SectionPresentation::Code,
        ),
        ContentKind::Terminal => (ReadingKind::Terminal, SectionPresentation::Code),
        ContentKind::Thinking => (ReadingKind::Plain, SectionPresentation::Inset),
        // Tool text/logs have no rich-Markdown provenance. A literal native
        // code document preserves every character/line and local scrolling;
        // typed JSON/code and safe terminal/ANSI keep their earlier paths.
        ContentKind::Text if information.is_tool() => {
            (ReadingKind::Code(None), SectionPresentation::Code)
        }
        ContentKind::Text if content.markdown => (ReadingKind::Markdown, SectionPresentation::Body),
        _ => (ReadingKind::Plain, SectionPresentation::Body),
    };
    Section {
        key: (owner, source, section, index),
        presentation,
        streaming: false,
        label: match kind {
            SectionKind::Input => locale.text(crate::i18n::SessionsMessage::SessionInput),
            SectionKind::Output => locale.text(crate::i18n::SessionsMessage::SessionOutput),
            SectionKind::Source => locale.text(crate::i18n::SessionsMessage::SessionRawRecord),
            SectionKind::Detail | SectionKind::TerminalMetadata => String::new(),
        },
        text: content.text.clone(),
        kind: text_kind,
        formatted: content.formatted().map(Arc::from),
        markdown_context: None,
        image: content.image.clone(),
        file: None,
    }
}

/// A chain runs only when an actual descendant runs, not when the broader
/// grouping summary considers Queued/Waiting active. Never infer success from
/// an absent state; diagnostics survive mixed terminal and unsettled children.
fn group_state(children: &[TranscriptRow]) -> Option<ActivityState> {
    use ActivityState::*;
    for state in [
        Running,
        WaitingForInput,
        Queued,
        Failed,
        Interrupted,
        Cancelled,
    ] {
        if children
            .iter()
            .any(|child| child.activity_state == Some(state))
        {
            return Some(state);
        }
    }
    (!children.is_empty()
        && children
            .iter()
            .all(|child| child.activity_state == Some(Succeeded)))
    .then_some(Succeeded)
}

/// Find one row anywhere in a row tree. `RowId` carries the namespace, so a
/// key captured from another source or a retired row cannot match.
pub fn find_row(rows: &[TranscriptRow], id: RowId) -> Option<&TranscriptRow> {
    rows.iter().find_map(|row| {
        if row.id == id {
            Some(row)
        } else {
            find_row(&row.children, id)
        }
    })
}

pub fn find_section(rows: &[TranscriptRow], key: SectionKey) -> Option<&Section> {
    find_row(rows, key.0)?
        .sections
        .iter()
        .find(|section| section.key == key)
}

#[cfg(test)]
mod tests;
