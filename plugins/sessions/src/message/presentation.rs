//! Cached source-to-display projection. Domain order remains untouched.
use std::{
    collections::{BTreeMap, HashMap, HashSet, hash_map::DefaultHasher},
    fmt::{Debug, Write},
    hash::{Hash, Hasher},
    ops::Range,
    sync::Arc,
    time::Duration,
};

use morino_domain::{
    ActivityKind, ActivityState, ConversationPhase, DiagnosticOrigin, MarkerKind, TimelineItem,
    session::{
        PromptFile,
        activity::{ActivityTiming, ObservedToolTiming},
        hook::HookState,
        message::{
            ContentBlock, ExtensionNotificationLevel, MessageDuration, MessageRole,
            MessageVisibility, NormalizedMessage,
        },
        projection::StreamingBlock,
        provenance::BlockIdentity,
        tool::{TerminalOrigin, ToolCategory, ToolPresentation},
    },
};
use morino_plugin_sdk::i18n::format::SentAt;
use serde_json::Value;

use super::{
    content::{self, Content},
    tool_summary::{self, ToolSummary},
};
use crate::message::{
    content::ContentKind,
    input::{LiveMessage, StoredRevision, TranscriptRead, TranscriptRevision},
};

#[cfg(test)]
mod tests;

mod execution;
mod order;
mod thinking;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SourceKey(pub u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DisplayKey(pub u64);
impl DisplayKey {
    pub fn disclosure(self) -> String {
        format!("session-display-{}", self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SourceRef {
    /// Typed contributing ownership; a user source vetoes work grouping.
    pub user: bool,
    pub key: SourceKey,
    pub timeline_index: Option<usize>,
    pub epoch: Option<u64>,
    pub block_index: usize,
}
#[derive(Clone, Copy)]
struct BlockLocation {
    timeline_index: Option<usize>,
    epoch: Option<u64>,
    block_index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SectionKind {
    Input,
    Output,
    Detail,
    /// Replaceable typed terminal observation, not invocation or output.
    TerminalMetadata,
    /// Opaque adapter-supplied metadata, never interpreted to recover semantics.
    Source,
}
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct DetailSection {
    pub kind: SectionKind,
    pub sources: Vec<SourceRef>,
    pub contents: Vec<Content>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum InformationKind {
    Tool,
    ExecutionCode,
    /// Streaming source preview; carries no execution designation.
    CodePreview,
    Thinking,
    Compaction,
    Hook {
        state: HookState,
        live: bool,
    },
    HookRetention {
        omitted: u64,
    },
    Terminal,
    Notice(ExtensionNotificationLevel),
    SupervisorNotice(morino_domain::session::message::SupervisorNotice),
    MessageNotice(morino_domain::session::message::MessageNotice),
    /// A failure record with its typed origin. The origin, not the message
    /// text, decides whether the row can offer a retry.
    Diagnostic(DiagnosticOrigin),
    /// Error metadata owned by an original message, including an empty failure.
    MessageError,
    Marker(MarkerKind),
    Raw,
    Image,
    Message(MessageRole),
}
impl InformationKind {
    pub fn is_code(&self) -> bool {
        matches!(self, Self::ExecutionCode | Self::CodePreview)
    }
    pub fn is_tool(&self) -> bool {
        matches!(self, Self::Tool | Self::Terminal)
    }
    pub fn supports_disclosure(&self) -> bool {
        self.is_tool()
            || matches!(
                self,
                Self::Thinking
                    | Self::SupervisorNotice(_)
                    | Self::MessageNotice(_)
                    // Notices and failures fold by kind: the collapsed row keeps
                    // the tone, while the full text stays one press away.
                    | Self::Notice(_)
                    | Self::Diagnostic(_)
                    | Self::MessageError
                    | Self::Hook { .. }
                    | Self::ExecutionCode
                    | Self::CodePreview
                    | Self::Raw
            )
    }
}
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct InformationModel {
    pub kind: InformationKind,
    pub label: Option<String>,
    pub summary: ToolSummary,
    pub sections: Vec<DetailSection>,
    pub expandable: bool,
    pub error: bool,
    pub state: Option<ActivityState>,
    pub timing: Option<ActivityTiming>,
    /// Execution interval carried by this committed result, independent of
    /// transient activity and local observation sidecars.
    pub execution_duration: Option<Duration>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum DisplayBody {
    Prose {
        role: MessageRole,
        blocks: Vec<ProseBlock>,
    },
    Information(InformationModel),
    WorkDuration(Duration),
    /// The retained live clock is rendered in this source-less stream footer.
    LiveWorkTimer,
    Placeholder,
}

/// One cached prose block, with the renderer decision the projection already made.
///
/// `literal_json` says this block is a literal JSON body rather than Markdown. The
/// projection settles that once; the render path used to re-parse every block on
/// every row render, which is what made expanding a large tool result stutter.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ProseBlock {
    /// The block's own text, already shared. A repaint then clones a refcount
    /// instead of copying the payload, and one tool result in this workspace can
    /// hold tens of kilobytes. `None` for a block kind this row does not render.
    pub text: Option<Arc<str>>,
    pub literal_json: bool,
    pub markdown_context: Option<Arc<str>>,
    pub image: Option<content::PreparedImage>,
    pub file: Option<PromptFile>,
}

/// Classify prose blocks once, while the row is being projected.
pub(crate) fn prose_blocks(blocks: &[ContentBlock]) -> Vec<ProseBlock> {
    blocks
        .iter()
        .map(|block| match block {
            ContentBlock::Text(text) => ProseBlock {
                markdown_context: None,
                literal_json: serde_json::from_str::<Value>(text).is_ok(),
                text: Some(Arc::from(text.as_str())),
                image: None,
                file: None,
            },
            ContentBlock::Image { .. } => {
                let prepared = Content::blocks(std::slice::from_ref(block), false).remove(0);
                ProseBlock {
                    markdown_context: None,
                    literal_json: false,
                    text: Some(prepared.text),
                    image: prepared.image,
                    file: None,
                }
            }
            _ => ProseBlock {
                markdown_context: None,
                literal_json: false,
                text: None,
                image: None,
                file: None,
            },
        })
        .collect()
}
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct DisplayRow {
    /// Producer-reported send/result instant, or the canonical user entry's
    /// append instant when the producer omitted one; absent when no source
    /// authorizes a wall-clock time.
    pub sent_at: Option<SentAt>,
    pub key: DisplayKey,
    pub sources: Vec<SourceRef>,
    pub body: DisplayBody,
}
// Index once per observation, not once per row. Duplicate IDs fail closed even
// when their timestamps agree; no observation order can select an authority.
fn canonical_send_times(read: TranscriptRead<'_>) -> HashMap<&str, Option<SentAt>> {
    let mut times = HashMap::new();
    for entry in read.history_entries {
        let Some(id) = entry.id.as_deref().filter(|id| !id.is_empty()) else {
            continue;
        };
        times
            .entry(id)
            .and_modify(|time| *time = None)
            .or_insert_with(|| entry.timestamp.as_deref().and_then(SentAt::parse));
    }
    times
}

// A producer-reported instant is authoritative only when every contributing
// source of the expected role agrees. The canonical entry append instant is a
// user-only fallback; never infer a time from row position or a live timer.
fn reported_sent_at(
    row: &DisplayRow,
    read: TranscriptRead<'_>,
    times: &HashMap<&str, Option<SentAt>>,
) -> Option<SentAt> {
    let is_user = matches!(
        &row.body,
        DisplayBody::Prose {
            role: MessageRole::User,
            ..
        }
    );
    let is_tool_result = matches!(
        &row.body,
        DisplayBody::Information(info) if info.kind == InformationKind::Tool
    );
    if !is_user && !is_tool_result {
        return None;
    }
    let expected_role = if is_user {
        MessageRole::User
    } else {
        MessageRole::ToolResult
    };
    let mut instants = row.sources.iter().filter_map(|source| {
        let item = read.timeline.get(source.timeline_index?)?;
        let message = message(item)?;
        (message.role == expected_role)
            .then_some(message.reported_at)
            .flatten()
    });
    if let Some(instant) = instants.next()
        && instants.all(|other| Some(other) == Some(instant))
        && let Some(sent_at) = SentAt::from_millis(instant.as_millis())
    {
        return Some(sent_at);
    }
    if is_tool_result {
        return None;
    }
    let mut ids = row.sources.iter().map(|source| {
        let item = read.timeline.get(source.timeline_index?)?;
        message(item)?
            .source_entry_id
            .as_deref()
            .filter(|id| !id.is_empty())
    });
    let id = ids.next()??;
    if ids.any(|other| other != Some(id)) {
        return None;
    }
    times.get(id).copied().flatten()
}

#[derive(Clone, Debug, PartialEq)]
enum Operation {
    Call(String),
    Result(String),
    Boundary,
    Annotation,
}
#[derive(Clone, Debug)]
struct Atom {
    /// A source observation, also carried by prose that has no status glyph.
    source_state: Option<ActivityState>,
    row: DisplayRow,
    operation: Operation,
    identity: BlockIdentity,
    visible: bool,
}
#[derive(Clone)]
struct CachedItem {
    value: Arc<TimelineItem>,
    atoms: Vec<Atom>,
}

struct ActivityCall {
    arguments: Arc<Value>,
    atom: Atom,
}

struct ExecutionProjection {
    original: DisplayRow,
    state: Option<ActivityState>,
    evidence: Vec<String>,
    designation: Option<(String, Vec<Range<usize>>)>,
    children: Vec<Atom>,
}

/// Reading identities only; switched drafts must not retain a second copy of
/// their source/output bodies. Eviction may lose disclosure continuity, never
/// source data or lifecycle facts.
struct ParkedStream {
    epoch: (u64, Option<u64>),
    producer: String,
    blocks: Vec<(usize, BlockIdentity, SourceKey, DisplayKey)>,
}

type ObservedToolIdentity = (String, ActivityKind, Option<Arc<Value>>, Option<u64>);

#[derive(Default)]
#[non_exhaustive]
pub struct Presentation {
    next: u64,
    execution_keys: HashMap<(DisplayKey, usize), (SourceKey, DisplayKey)>,
    folded_committed: Vec<Atom>,
    execution_cache: HashMap<DisplayKey, ExecutionProjection>,
    thinking_keys: HashMap<(DisplayKey, usize), (SourceKey, DisplayKey)>,
    thinking_cache: HashMap<DisplayKey, thinking::ThinkingProjection>,
    source_revision: Option<StoredRevision>,
    stream_revision: Option<StoredRevision>,
    committed: Vec<CachedItem>,
    live: Vec<(LiveMessage, Vec<Atom>)>,
    stream: Vec<Atom>,
    activity_calls: HashMap<(String, String), ActivityCall>,
    stream_epoch: Option<(u64, Option<u64>)>,
    stream_producer: Option<String>,
    parked_streams: Vec<ParkedStream>,
    pub rows: Vec<DisplayRow>,
    /// Current display indexes and their exact tool IDs. State-only events can
    /// refresh these headers without reformatting or rematching history.
    tool_rows: Vec<(usize, String, Option<ActivityState>, bool)>,
    observed_tool_states: HashMap<String, (ActivityState, Option<Duration>)>,
    observed_tool_identities: HashMap<String, ObservedToolIdentity>,
    // Only rows that currently consume activity partial output retain latest.
    // Topology rebuilds force refresh; state/phase changes re-evaluate membership.
    observed_tool_outputs: HashMap<String, (Option<Vec<ContentBlock>>, bool)>,
    observed_tool_presentations: HashMap<String, Option<ToolPresentation>>,
    observed_tool_timings: BTreeMap<String, ObservedToolTiming>,
    observed_phase: Option<ConversationPhase>,
    pub revision: u64,
    pub pending: bool,
    placeholder_key: Option<DisplayKey>,
    work_timer_key: Option<DisplayKey>,
    projected_work_timer: bool,
    projected_sources: Option<StoredRevision>,
    stream_display: HashMap<SourceKey, usize>,
    pub previous_rows: Option<Vec<DisplayRow>>,
    pub changed_rows: Option<Vec<usize>>,
    stream_topology: Vec<(Operation, BlockIdentity, DisplayKey, bool)>,
    stream_call_ids: Vec<String>,
    projected_observation_order: Vec<(String, Option<u64>, BTreeMap<usize, u64>)>,
    projected_native_stream_order: HashMap<SourceKey, Option<u64>>,
    projected_placeholder: bool,
    pending_pairs: Vec<(DisplayRow, DisplayRow)>,
    call_counts: HashMap<String, usize>,
    result_counts: HashMap<String, usize>,
    represented_tools: HashMap<String, HashSet<String>>,
    committed_ids: HashSet<String>,
    stream_source_revision: Option<StoredRevision>,
    /// Stable `(SourceKey, DisplayKey)` identities reserved for optimistic local
    /// user messages so confirmation transfers the exact same `RowId` in place.
    reserved_client_keys: HashMap<String, (SourceKey, DisplayKey)>,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) committed_visits: usize,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) formatted_atoms: usize,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) matched_atoms: usize,
    #[cfg(test)]
    tool_state_refreshes: usize,
}

fn message(item: &TimelineItem) -> Option<&NormalizedMessage> {
    match item {
        TimelineItem::Message(m) | TimelineItem::HistoryMessage(m) => Some(m),
        _ => None,
    }
}
// Source identity can be learned when a live message becomes committed. It
// must not reset the row's reading state, but two known different IDs remain
// distinct even when their source/presentation payloads are equal.
fn message_content(message: &NormalizedMessage) -> impl Debug + PartialEq + '_ {
    (
        (
            (
                &message.role,
                message.state,
                message.annotation,
                &message.supervisor_notice,
                &message.notice,
            ),
            &message.visibility,
            &message.blocks,
            &message.tool_call_id,
            &message.tool_name,
            message.is_error,
            &message.stop_reason,
            &message.error_message,
        ),
        (
            &message.custom_type,
            &message.details,
            &message.raw,
            &message.command,
            &message.coverage,
            &message.detached_tool,
            &message.detached_custom,
            &message.reported_duration,
            &message.compaction_boundary,
            &message.tool_presentations,
            &message.result_presentation,
            &message.execution_ranges,
        ),
    )
}
fn equivalent(a: &TimelineItem, b: &TimelineItem) -> bool {
    match (message(a), message(b)) {
        (Some(a), Some(b)) => {
            (a.source_entry_id.is_none()
                || b.source_entry_id.is_none()
                || a.source_entry_id == b.source_entry_id)
                && a.producer_message_id == b.producer_message_id
                && (a.observation_sequence.is_none()
                    || b.observation_sequence.is_none()
                    || a.observation_sequence == b.observation_sequence)
                && message_content(a) == message_content(b)
        }
        _ => a == b,
    }
}
fn fingerprint(item: &TimelineItem) -> u64 {
    #[cfg(test)]
    tests::FINGERPRINT_CALLS.with(|calls| calls.set(calls.get() + 1));

    let mut hash = DefaultHasher::new();
    // Stream Debug directly into the hasher: constructing a String here used
    // to duplicate entire tool payloads (including base64) just to match rows.
    struct Fingerprint<'a>(&'a mut DefaultHasher);
    impl Write for Fingerprint<'_> {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            self.0.write(text.as_bytes());
            Ok(())
        }
    }
    use std::fmt::Write as _;
    if let Some(message) = message(item) {
        let mut writer = Fingerprint(&mut hash);
        // Equal messages may carry the same JSON in different storage forms.
        // The candidate lookup checks message_content again after this hash.
        write!(
            writer,
            "{:?}{:?}{:?}",
            message.role, message.tool_call_id, message.tool_name
        )
        .expect("infallible hash writer");
        for block in &message.blocks {
            write!(writer, "{:?}", std::mem::discriminant(block)).expect("infallible hash writer");
            match block {
                ContentBlock::Text(text) | ContentBlock::Thinking(text) => {
                    write!(writer, "{text:?}").expect("infallible hash writer");
                }
                ContentBlock::ToolCall { id, name, .. } => {
                    write!(writer, "{id:?}{name:?}").expect("infallible hash writer");
                }
                ContentBlock::Image { mime_type, data } => {
                    write!(writer, "{mime_type:?}{data:?}").expect("infallible hash writer");
                }
                ContentBlock::Unknown(_) => {}
            }
        }
    } else {
        write!(Fingerprint(&mut hash), "{item:?}").expect("infallible hash writer");
    }
    hash.finish()
}

impl Presentation {
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_committed_source(&self, index: usize) -> (&TimelineItem, Vec<bool>) {
        let item = &self.committed[index];
        (
            &item.value,
            item.atoms.iter().map(|atom| atom.visible).collect(),
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_stream_rows(&self) -> Vec<&DisplayRow> {
        self.stream.iter().map(|atom| &atom.row).collect()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_projected_placeholder(&self) -> bool {
        self.projected_placeholder
    }

    fn terminal_details(info: &mut InformationModel, facts: &ToolPresentation) {
        info.sections
            .retain(|section| section.kind != SectionKind::TerminalMetadata);
        if let Some(terminal) = &facts.terminal {
            // This neutral object is inspectable metadata, not command output.
            // Do not interpret process handles as OS PIDs or polls as waiting.
            let origin = terminal.origin.map(|origin| match origin {
                TerminalOrigin::Agent => "agent",
                TerminalOrigin::UserShell => "user-shell",
                TerminalOrigin::Startup => "startup",
                TerminalOrigin::Interaction => "interaction",
            });
            let metadata = serde_json::json!({
                "processHandle": terminal.process_id,
                "origin": origin,
                "lastInput": terminal.last_input,
            });
            if terminal.process_id.is_some() || origin.is_some() || terminal.last_input.is_some() {
                info.sections.push(DetailSection {
                    kind: SectionKind::TerminalMetadata,
                    sources: vec![],
                    contents: vec![Content::json(&metadata)],
                });
            }
        }
    }

    fn apply_tool_presentation(info: &mut InformationModel, facts: &ToolPresentation) {
        Self::terminal_details(info, facts);
        info.summary = tool_summary::presentation(Some(facts));
        info.kind = if facts.category == ToolCategory::Execute {
            InformationKind::Terminal
        } else {
            InformationKind::Tool
        };
        if facts.category == ToolCategory::Execute
            && let Some(command) = facts.command.as_deref()
            && let Some(input) = info
                .sections
                .iter_mut()
                .find(|section| section.kind == SectionKind::Input)
        {
            // A command view supplements the original invocation, not a lossy
            // replacement for opaque arguments or their original source spelling.
            input
                .contents
                .retain(|content| content.kind != ContentKind::Terminal);
            input.contents.insert(0, Content::terminal(command));
        }
    }

    fn append_output(input: &mut InformationModel, output: &InformationModel) {
        if input.label.as_deref().filter(|name| !name.is_empty()) != output.label.as_deref()
            || input.label.is_none()
        {
            return;
        }
        let mut sections = output.sections.clone();
        // A result carries the authoritative latest terminal snapshot; do not
        // append a second copy of invocation-time terminal metadata.
        input
            .sections
            .retain(|section| section.kind != SectionKind::TerminalMetadata);
        if !output.error {
            for section in &mut sections {
                if section.kind == SectionKind::Output {
                    for content in &mut section.contents {
                        content.read_output(
                            input.summary.category == ToolCategory::Read,
                            input.summary.target.as_deref(),
                        );
                    }
                }
            }
        }
        input.sections.extend(sections);
        // Invocation/output controls keep stable semantic order even when the
        // source adapter contributes residual metadata to either message.
        input
            .sections
            .sort_by_key(|section| section.kind == SectionKind::Source);
        input.error |= output.error;
        input.state = output.state;
        if input.label == output.label {
            input.execution_duration = output.execution_duration;
            input.timing = output.timing.or(input.timing);
        }
    }

    /// Reserve or fetch the stable `(SourceKey, DisplayKey)` for a local user message.
    pub(crate) fn reserve_client_key(&mut self, local_id: &str) -> (SourceKey, DisplayKey) {
        if let Some(existing) = self.reserved_client_keys.get(local_id) {
            return *existing;
        }
        let allocated = self.allocate();
        self.reserved_client_keys
            .insert(local_id.to_owned(), allocated);
        allocated
    }

    /// Bind a rotated wire correlation ID (e.g. after `UnknownOutcome` resend)
    /// to the same stable `(SourceKey, DisplayKey)` as the original bubble.
    pub(crate) fn bind_wire_client_key(&mut self, wire_id: &str, key: (SourceKey, DisplayKey)) {
        self.reserved_client_keys.insert(wire_id.to_owned(), key);
    }

    /// Release a reserved client key once its local message is confirmed or discarded.
    pub(crate) fn release_client_key(&mut self, id: &str) {
        self.reserved_client_keys.remove(id);
    }

    fn allocate(&mut self) -> (SourceKey, DisplayKey) {
        self.next += 1;
        let source = SourceKey(self.next);
        self.next += 1;
        (source, DisplayKey(self.next))
    }

    fn atom(
        &mut self,
        timeline_index: Option<usize>,
        epoch: Option<u64>,
        block_index: usize,
        body: DisplayBody,
        operation: Operation,
        identity: BlockIdentity,
    ) -> Atom {
        #[cfg(any(test, feature = "test-support"))]
        {
            self.formatted_atoms += 1;
        }
        let (source, key) = self.allocate();
        let source = SourceRef {
            user: false,
            key: source,
            timeline_index,
            epoch,
            block_index,
        };
        let mut row = DisplayRow {
            sent_at: None,
            key,
            sources: vec![source.clone()],
            body,
        };
        if let DisplayBody::Information(info) = &mut row.body {
            for section in &mut info.sections {
                section.sources = vec![source.clone()];
            }
        }
        Atom {
            source_state: None,
            row,
            operation,
            identity,
            visible: true,
        }
    }

    fn info(
        kind: InformationKind,
        label: Option<String>,
        preview: String,
        contents: Vec<Content>,
        section: SectionKind,
        expandable: bool,
    ) -> DisplayBody {
        let expandable = expandable && kind.supports_disclosure();
        DisplayBody::Information(InformationModel {
            kind,
            label,
            summary: ToolSummary {
                preview,
                ..Default::default()
            },
            sections: vec![DetailSection {
                kind: section,
                sources: vec![],
                contents,
            }],
            expandable,
            error: false,
            state: None,
            timing: None,
            execution_duration: None,
        })
    }

    fn block(
        &mut self,
        block: &ContentBlock,
        role: &MessageRole,
        location: BlockLocation,
        command: Option<&str>,
        presentation: Option<&ToolPresentation>,
    ) -> Atom {
        let (body, operation) = match block {
            ContentBlock::Text(_) if matches!(role, MessageRole::Assistant | MessageRole::User) => {
                (
                    DisplayBody::Prose {
                        role: role.clone(),
                        blocks: if *role == MessageRole::User {
                            super::skill::user_prose_blocks(std::slice::from_ref(block), command)
                        } else {
                            prose_blocks(std::slice::from_ref(block))
                        },
                    },
                    Operation::Boundary,
                )
            }
            ContentBlock::Text(text) | ContentBlock::Thinking(text) => (
                Self::info(
                    if matches!(block, ContentBlock::Thinking(_)) {
                        InformationKind::Thinking
                    } else {
                        InformationKind::Message(role.clone())
                    },
                    None,
                    if matches!(block, ContentBlock::Thinking(_)) {
                        String::new()
                    } else {
                        tool_summary::bounded(text)
                    },
                    vec![Content::text(text.as_str())],
                    SectionKind::Detail,
                    true,
                ),
                Operation::Boundary,
            ),
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
                argument_buffer,
            } => {
                let mut body = Self::info(
                    InformationKind::Tool,
                    Some(name.clone()),
                    String::new(),
                    vec![Content::arguments(&arguments.value(), argument_buffer)],
                    SectionKind::Input,
                    true,
                );
                if let DisplayBody::Information(info) = &mut body
                    && let Some(facts) = presentation
                {
                    Self::apply_tool_presentation(info, facts);
                    info.state = facts.state;
                }
                (body, Operation::Call(id.clone()))
            }
            ContentBlock::Unknown(raw) => (
                Self::info(
                    InformationKind::Raw,
                    None,
                    tool_summary::value_preview(&raw.value()),
                    vec![Content::evidence(raw)],
                    SectionKind::Detail,
                    true,
                ),
                Operation::Boundary,
            ),
            ContentBlock::Image { mime_type, .. } => (
                Self::info(
                    InformationKind::Image,
                    mime_type.clone(),
                    String::new(),
                    Content::blocks(std::slice::from_ref(block), false),
                    SectionKind::Detail,
                    false,
                ),
                Operation::Boundary,
            ),
        };
        let mut atom = self.atom(
            location.timeline_index,
            location.epoch,
            location.block_index,
            body,
            operation,
            BlockIdentity::of(block),
        );
        atom.visible = !matches!(block, ContentBlock::Thinking(text) if text.trim().is_empty());
        atom
    }

    fn append_source_metadata(
        &mut self,
        atoms: &mut Vec<Atom>,
        message: &NormalizedMessage,
        index: usize,
    ) {
        if message.coverage.owns_payload() || message.coverage.additional().is_empty() {
            return;
        }
        let contents = message
            .coverage
            .additional()
            .iter()
            .map(Content::evidence)
            .collect();
        if let Some(atom) = atoms
            .iter_mut()
            // Residual envelope metadata must not revive an intentionally
            // invisible row (for example the empty fallback of a failed
            // message). Attach it to the visible error/tool row instead.
            .find(|atom| atom.visible && matches!(atom.row.body, DisplayBody::Information(_)))
        {
            let DisplayBody::Information(info) = &mut atom.row.body else {
                unreachable!()
            };
            info.sections.push(DetailSection {
                kind: SectionKind::Source,
                sources: atom.row.sources.clone(),
                contents,
            });
            info.expandable = info.kind.supports_disclosure();
            atom.visible = true;
        } else {
            atoms.push(self.atom(
                Some(index),
                None,
                message.blocks.len(),
                Self::info(
                    InformationKind::Raw,
                    None,
                    String::new(),
                    contents,
                    SectionKind::Source,
                    true,
                ),
                Operation::Annotation,
                BlockIdentity::Unknown,
            ));
        }
    }

    fn item(&mut self, item: &TimelineItem, index: usize) -> Vec<Atom> {
        let user = message(item).is_some_and(|message| message.role == MessageRole::User);
        let mut atoms = self.item_inner(item, index);
        for atom in &mut atoms {
            for source in &mut atom.row.sources {
                source.user = user;
            }
            if let DisplayBody::Information(info) = &mut atom.row.body {
                for section in &mut info.sections {
                    for source in &mut section.sources {
                        source.user = user;
                    }
                }
            }
        }
        atoms
    }

    fn item_inner(&mut self, item: &TimelineItem, index: usize) -> Vec<Atom> {
        // Model and thinking-level changes are session receipts, not
        // conversation content. The domain timeline keeps them for state
        // tracking and other consumers; this stream does not render them.
        if matches!(
            item,
            TimelineItem::Marker(marker)
                if matches!(
                    marker.kind,
                    MarkerKind::ModelChange | MarkerKind::ThinkingLevelChange
                )
        ) {
            return vec![];
        }
        if let Some(message) = message(item) {
            if message.visibility == MessageVisibility::Hidden {
                return vec![];
            }
            let notice = message
                .supervisor_notice
                .as_ref()
                .map(|notice| {
                    (
                        InformationKind::SupervisorNotice(notice.clone()),
                        Some(notice.request_body.as_str()),
                    )
                })
                .or_else(|| {
                    message
                        .notice
                        .as_ref()
                        .map(|notice| (InformationKind::MessageNotice(notice.clone()), None))
                });
            if let Some((kind, request_body)) = notice {
                let mut body = Self::info(
                    kind,
                    None,
                    request_body.map(tool_summary::bounded).unwrap_or_default(),
                    request_body
                        .map(|text| vec![Content::text(text.to_owned())])
                        .unwrap_or_else(|| Content::blocks(&message.blocks, false)),
                    SectionKind::Detail,
                    true,
                );
                if let DisplayBody::Information(info) = &mut body {
                    // Delivered content and detail JSON remain exact Copy
                    // sources. Embedded command hints never become actions.
                    if request_body.is_some() {
                        info.sections.push(DetailSection {
                            kind: SectionKind::Detail,
                            sources: vec![],
                            contents: Content::blocks(&message.blocks, false),
                        });
                    }
                    if let Some(details) = &message.details {
                        info.sections.push(DetailSection {
                            kind: SectionKind::Detail,
                            sources: vec![],
                            contents: vec![Content::text(
                                serde_json::to_string(details)
                                    .expect("message details serialize to JSON"),
                            )],
                        });
                    }
                    let source = if message.coverage.owns_payload() {
                        vec![Content::evidence(&message.raw)]
                    } else {
                        message
                            .coverage
                            .additional()
                            .iter()
                            .map(Content::evidence)
                            .collect()
                    };
                    if !source.is_empty() {
                        info.sections.push(DetailSection {
                            kind: SectionKind::Source,
                            sources: vec![],
                            contents: source,
                        });
                    }
                }
                return vec![self.atom(
                    Some(index),
                    None,
                    0,
                    body,
                    Operation::Annotation,
                    BlockIdentity::Unknown,
                )];
            }
            if matches!(
                message.role,
                MessageRole::ToolResult | MessageRole::BashExecution
            ) {
                let facts = message.result_presentation.as_ref();
                let terminal = message.role == MessageRole::BashExecution
                    || facts.is_some_and(|facts| facts.category == ToolCategory::Execute);
                let kind = if terminal {
                    InformationKind::Terminal
                } else {
                    InformationKind::Tool
                };
                let mut contents = Content::blocks(&message.blocks, terminal);
                let owns_payload = message.coverage.owns_payload();
                if let Some(error) = message.failure_message()
                    && !contents
                        .iter()
                        .any(|content| content.text.as_ref() == error)
                {
                    contents.push(Content::text(error.to_owned()));
                }
                let summary = tool_summary::presentation(facts);
                let mut body = Self::info(
                    kind,
                    message.tool_name.clone(),
                    summary.preview.clone(),
                    contents,
                    SectionKind::Output,
                    true,
                );
                if let DisplayBody::Information(info) = &mut body {
                    info.summary = summary;
                    if let Some(facts) = facts {
                        Self::terminal_details(info, facts);
                    }
                    info.error = message.is_error || message.was_failed();
                    let state = message.state;
                    info.state = state;
                    info.execution_duration = match message.reported_duration {
                        Some(MessageDuration::ToolExecution(elapsed))
                            if message.role == MessageRole::ToolResult =>
                        {
                            Some(elapsed)
                        }
                        _ => None,
                    };
                    info.timing = info
                        .execution_duration
                        .map(|elapsed| ActivityTiming::Reported { elapsed });
                    info.error |= state == Some(ActivityState::Failed);
                    if owns_payload {
                        info.sections.push(DetailSection {
                            kind: SectionKind::Source,
                            sources: vec![],
                            contents: vec![Content::evidence(&message.raw)],
                        });
                    } else if !message.coverage.additional().is_empty() {
                        info.sections.push(DetailSection {
                            kind: SectionKind::Source,
                            sources: vec![],
                            contents: message
                                .coverage
                                .additional()
                                .iter()
                                .map(Content::evidence)
                                .collect(),
                        });
                    }
                    if message.role == MessageRole::BashExecution
                        && let Some(command) = facts.and_then(|facts| facts.command.as_deref())
                    {
                        info.sections.insert(
                            0,
                            DetailSection {
                                kind: SectionKind::Input,
                                sources: vec![],
                                contents: vec![Content::terminal(command)],
                            },
                        );
                    }
                }
                let op = if message.role == MessageRole::ToolResult {
                    Operation::Result(message.tool_call_id.clone().unwrap_or_default())
                } else {
                    Operation::Boundary
                };
                let identity = message
                    .blocks
                    .first()
                    .map(BlockIdentity::of)
                    .unwrap_or(BlockIdentity::Unknown);
                let mut atom = self.atom(Some(index), None, 0, body, op, identity);
                if message.blocks.is_empty()
                    && message.failure_message().is_none()
                    && !owns_payload
                    && message.coverage.additional().is_empty()
                {
                    atom.visible = false;
                    atom.operation = Operation::Boundary;
                }
                atom.row.sources = (0..message.blocks.len().max(1))
                    .map(|block_index| SourceRef {
                        block_index,
                        ..atom.row.sources[0].clone()
                    })
                    .collect();
                if let DisplayBody::Information(info) = &mut atom.row.body {
                    for section in &mut info.sections {
                        if section.kind != SectionKind::Source
                            && !(message.role == MessageRole::BashExecution
                                && section.kind == SectionKind::Input)
                        {
                            section.sources = atom.row.sources.clone();
                        }
                    }
                }
                return vec![atom];
            }
            // An adapter-declared unproven ordinary envelope must remain
            // inspectable too. Never recover this fact by reading its JSON keys.
            if message.coverage.owns_payload() {
                return vec![self.atom(
                    Some(index),
                    None,
                    0,
                    Self::info(
                        InformationKind::Raw,
                        None,
                        String::new(),
                        vec![Content::evidence(&message.raw)],
                        SectionKind::Detail,
                        true,
                    ),
                    Operation::Boundary,
                    BlockIdentity::Unknown,
                )];
            }
            // Text and image blocks share one user bubble and source mapping.
            if message.role == MessageRole::User
                && message
                    .blocks
                    .iter()
                    .all(|b| matches!(b, ContentBlock::Text(_) | ContentBlock::Image { .. }))
            {
                let mut atom = self.atom(
                    Some(index),
                    None,
                    0,
                    DisplayBody::Prose {
                        role: message.role.clone(),
                        blocks: super::skill::user_prose_blocks(
                            &message.blocks,
                            message.command.as_deref(),
                        ),
                    },
                    Operation::Boundary,
                    message
                        .blocks
                        .first()
                        .map(BlockIdentity::of)
                        .unwrap_or(BlockIdentity::Text),
                );
                atom.visible = !message.blocks.is_empty();
                atom.row.sources = (0..message.blocks.len().max(1))
                    .map(|block_index| SourceRef {
                        block_index,
                        ..atom.row.sources[0].clone()
                    })
                    .collect();
                let mut atoms = vec![atom];
                self.append_source_metadata(&mut atoms, message, index);
                return atoms;
            }
            let mut atoms: Vec<_> = message
                .blocks
                .iter()
                .enumerate()
                .map(|(position, block)| {
                    let mut atom = self.block(
                        block,
                        &message.role,
                        BlockLocation {
                            timeline_index: Some(index),
                            epoch: None,
                            block_index: position,
                        },
                        (position == 0)
                            .then(|| message.command.as_deref())
                            .flatten(),
                        match block {
                            ContentBlock::ToolCall { id, .. } => message.tool_presentations.get(id),
                            _ => None,
                        },
                    );
                    atom.source_state = message.state;
                    if !matches!(block, ContentBlock::ToolCall { .. })
                        && let DisplayBody::Information(info) = &mut atom.row.body
                    {
                        info.state = message.state;
                    }
                    atom
                })
                .collect();
            if message.annotation {
                for atom in &mut atoms {
                    atom.operation = Operation::Annotation;
                }
            } else if message.role != MessageRole::Assistant {
                for atom in &mut atoms {
                    atom.operation = Operation::Boundary;
                }
            }
            if atoms.is_empty() {
                let mut atom = self.atom(
                    Some(index),
                    None,
                    0,
                    Self::info(
                        InformationKind::Message(message.role.clone()),
                        None,
                        String::new(),
                        vec![],
                        SectionKind::Detail,
                        false,
                    ),
                    Operation::Boundary,
                    BlockIdentity::Unknown,
                );
                atom.visible = false;
                atoms.push(atom);
            }
            if message.role == MessageRole::Assistant && message.was_failed() {
                let failure = message.failure_message();
                let contents = failure
                    .map(|error| Content::text(error.to_owned()))
                    .into_iter()
                    .collect();
                // This metadata gets its own key after the original blocks. It
                // has no streaming-block handoff and never alters source bytes.
                atoms.push(self.atom(
                    Some(index),
                    None,
                    message.blocks.len(),
                    Self::info(
                        InformationKind::MessageError,
                        None,
                        tool_summary::bounded(failure.unwrap_or_default()),
                        contents,
                        SectionKind::Detail,
                        true,
                    ),
                    Operation::Boundary,
                    BlockIdentity::Unknown,
                ));
            }
            self.append_source_metadata(&mut atoms, message, index);
            if matches!(
                message.role,
                MessageRole::User | MessageRole::Assistant | MessageRole::System
            ) {
                return atoms;
            }
            // An unproven content envelope owns the entire payload once; its
            // distinct metadata is not rendered as a second section.
            if message.coverage.owns_payload()
                || (message.blocks.is_empty()
                    && matches!(message.role, MessageRole::Unknown(_))
                    && !message.raw.is_null())
            {
                atoms.clear();
                let mut atom = self.atom(
                    Some(index),
                    None,
                    message.blocks.len(),
                    Self::info(
                        InformationKind::Raw,
                        None,
                        String::new(),
                        vec![Content::evidence(&message.raw)],
                        SectionKind::Detail,
                        true,
                    ),
                    Operation::Boundary,
                    BlockIdentity::Unknown,
                );
                atom.row.sources = (0..message.blocks.len().max(1))
                    .map(|block_index| SourceRef {
                        block_index,
                        ..atom.row.sources[0].clone()
                    })
                    .collect();
                if let DisplayBody::Information(info) = &mut atom.row.body {
                    for section in &mut info.sections {
                        section.sources = atom.row.sources.clone();
                    }
                }
                atoms.push(atom);
            }
            return atoms;
        }
        let body = match item {
            TimelineItem::Compaction(item) => {
                let mut contents = item
                    .summary
                    .as_ref()
                    .map(|message| Content::blocks(&message.blocks, false))
                    .unwrap_or_default();
                if let Some(error) = &item.error {
                    contents.push(Content::text(error.clone()));
                }
                let expandable = !contents.is_empty();
                let mut body = Self::info(
                    InformationKind::Compaction,
                    None,
                    String::new(),
                    contents,
                    SectionKind::Detail,
                    expandable,
                );
                if let DisplayBody::Information(info) = &mut body {
                    info.state = Some(item.state);
                }
                body
            }
            TimelineItem::WorkDuration(elapsed) => DisplayBody::WorkDuration(*elapsed),
            TimelineItem::Marker(marker) => {
                let contents = Content::marker_details(
                    marker.kind,
                    marker.detail.as_deref(),
                    marker.raw.as_ref(),
                );
                let mut body = Self::info(
                    InformationKind::Marker(marker.kind),
                    Some(marker.title.clone()),
                    tool_summary::bounded(marker.detail.as_deref().unwrap_or_default()),
                    contents,
                    SectionKind::Detail,
                    marker.raw.is_some()
                        || marker
                            .detail
                            .as_ref()
                            .is_some_and(|s| s.chars().count() > 60),
                );
                if let DisplayBody::Information(info) = &mut body {
                    info.state = marker.state;
                }
                body
            }
            TimelineItem::Notification { message, level } => Self::info(
                InformationKind::Notice(level.clone()),
                None,
                tool_summary::bounded(message),
                vec![Content::text(message.clone())],
                SectionKind::Detail,
                true,
            ),
            TimelineItem::Diagnostic { message, origin } => Self::info(
                InformationKind::Diagnostic(*origin),
                None,
                tool_summary::bounded(message),
                vec![Content::text(message.clone())],
                SectionKind::Detail,
                true,
            ),
            TimelineItem::Hook(hook) => {
                let mut body = Self::info(
                    InformationKind::Hook {
                        state: hook.state,
                        live: hook.live,
                    },
                    Some(hook.event_name.clone()),
                    tool_summary::bounded(hook.status_message.as_deref().unwrap_or_else(|| {
                        hook.entries.first().map_or("", |entry| entry.text.as_str())
                    })),
                    hook.entries
                        .iter()
                        .map(|entry| Content::text(entry.text.clone()))
                        .collect(),
                    SectionKind::Detail,
                    true,
                );
                if let DisplayBody::Information(info) = &mut body {
                    info.error = hook.state == HookState::Failed;
                    info.execution_duration = hook.duration;
                    info.sections.push(DetailSection {
                        kind: SectionKind::Source,
                        sources: vec![],
                        contents: vec![Content::json(&hook.raw)],
                    });
                }
                body
            }
            TimelineItem::HookRetention(retained) => Self::info(
                InformationKind::HookRetention {
                    omitted: retained.omitted_observations,
                },
                None,
                String::new(),
                vec![],
                SectionKind::Detail,
                false,
            ),
            TimelineItem::Unknown(item) => Self::info(
                InformationKind::Raw,
                Some(item.label.clone()),
                tool_summary::value_preview(&item.raw),
                vec![Content::json(&item.raw)],
                SectionKind::Detail,
                true,
            ),
            _ => unreachable!(),
        };
        vec![self.atom(
            Some(index),
            None,
            0,
            body,
            // A local timing annotation must not sever an ask/confirm tool's
            // call/result correlation when that tool pauses for user input.
            if matches!(
                item,
                TimelineItem::WorkDuration(_)
                    | TimelineItem::Hook(_)
                    | TimelineItem::HookRetention(_)
            ) {
                Operation::Annotation
            } else {
                Operation::Boundary
            },
            BlockIdentity::Unknown,
        )]
    }

    fn remap(atoms: &mut [Atom], index: usize) {
        for atom in atoms {
            for source in &mut atom.row.sources {
                source.timeline_index = Some(index);
                source.epoch = None;
            }
            if let DisplayBody::Information(info) = &mut atom.row.body {
                for section in &mut info.sections {
                    for source in &mut section.sources {
                        source.timeline_index = Some(index);
                        source.epoch = None;
                    }
                }
            }
        }
    }

    fn park_stream(&mut self) {
        let (Some(epoch), Some(producer)) = (self.stream_epoch, &self.stream_producer) else {
            return;
        };
        if self.stream.is_empty() || self.stream.len() > 1024 {
            return;
        }
        // Native identity bytes are bounded too; this cache is not an evidence
        // store. Large identities simply forgo reading-state reuse.
        if producer.len() > 4096
            || self
                .stream
                .iter()
                .any(|atom| matches!(&atom.identity, BlockIdentity::Tool(id) if id.len() > 4096))
        {
            return;
        }
        let blocks: Vec<_> = self
            .stream
            .iter()
            .filter_map(|atom| {
                let source = atom.row.sources.first()?;
                Some((
                    source.block_index,
                    atom.identity.clone(),
                    source.key,
                    atom.row.key,
                ))
            })
            .collect();
        self.parked_streams.retain(|entry| entry.epoch != epoch);
        while self.parked_streams.len() >= 128
            || self
                .parked_streams
                .iter()
                .map(|entry| entry.blocks.len())
                .sum::<usize>()
                + blocks.len()
                > 1024
        {
            self.parked_streams.remove(0);
        }
        self.parked_streams.push(ParkedStream {
            epoch,
            producer: producer.clone(),
            blocks,
        });
    }

    fn refresh_sources(&mut self, revision: TranscriptRead<'_>) {
        if self
            .source_revision
            .as_ref()
            .is_some_and(|old| revision.sources.matches(old))
        {
            return;
        }
        let timeline = revision.timeline;
        self.call_counts.clear();
        self.result_counts.clear();
        self.represented_tools.clear();
        self.committed_ids.clear();
        for item in timeline {
            if let Some(id) = message(item).and_then(|message| message.source_entry_id.as_ref()) {
                self.committed_ids.insert(id.clone());
            }
            if let Some(message) =
                message(item).filter(|m| m.visibility == MessageVisibility::Visible)
            {
                for block in &message.blocks {
                    if let ContentBlock::ToolCall { id, name, .. } = block {
                        *self.call_counts.entry(id.clone()).or_default() += 1;
                        self.represented_tools
                            .entry(id.clone())
                            .or_default()
                            .insert(name.clone());
                    }
                }
                if message.role == MessageRole::ToolResult
                    && let Some(id) = &message.tool_call_id
                {
                    *self.result_counts.entry(id.clone()).or_default() += 1;
                    if let Some(name) = &message.tool_name {
                        self.represented_tools
                            .entry(id.clone())
                            .or_default()
                            .insert(name.clone());
                    }
                }
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            self.committed_visits += timeline.len();
        }
        let old = std::mem::take(&mut self.committed);
        let mut prefix = 0;
        while prefix < old.len().min(timeline.len())
            && equivalent(&old[prefix].value, &timeline[prefix])
        {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix < old.len().min(timeline.len()) - prefix
            && equivalent(
                &old[old.len() - 1 - suffix].value,
                &timeline[timeline.len() - 1 - suffix],
            )
        {
            suffix += 1;
        }
        let mut candidates: HashMap<u64, Vec<usize>> = HashMap::new();
        let mut new_counts: HashMap<u64, usize> = HashMap::new();
        let old_middle = &old[prefix..old.len() - suffix];
        let new_middle = &timeline[prefix..timeline.len() - suffix];
        let mut new_fingerprints = Vec::new();
        if !old_middle.is_empty() && !new_middle.is_empty() {
            for (offset, item) in old_middle.iter().enumerate() {
                candidates
                    .entry(fingerprint(&item.value))
                    .or_default()
                    .push(prefix + offset);
            }
            new_fingerprints.reserve(new_middle.len());
            for item in new_middle {
                let hash = fingerprint(item);
                new_fingerprints.push(hash);
                *new_counts.entry(hash).or_default() += 1;
            }
        }
        for (index, item) in timeline.iter().enumerate() {
            let matching = if index < prefix {
                Some(index)
            } else if index >= timeline.len() - suffix {
                Some(old.len() - (timeline.len() - index))
            } else if let Some(hash) = new_fingerprints.get(index - prefix) {
                candidates
                    .get(hash)
                    .filter(|v| v.len() == 1 && new_counts.get(hash) == Some(&1))
                    .and_then(|v| equivalent(&old[v[0]].value, item).then_some(v[0]))
            } else {
                None
            };
            let mut atoms = if let Some(matching) = matching {
                old[matching].atoms.clone()
            } else {
                self.item(item, index)
            };
            if matching.is_none()
                && let Some(current) = message(item)
                && current.role == MessageRole::User
                && let Some(cid) = current.client_message_id.as_deref()
                && let Some(&(src_key, disp_key)) = self.reserved_client_keys.get(cid)
                && !atoms.is_empty()
            {
                let target_idx = atoms
                    .iter()
                    .position(|a| matches!(a.row.body, DisplayBody::Prose { .. }))
                    .unwrap_or(0);
                let atom = &mut atoms[target_idx];
                atom.row.key = disp_key;
                for source in &mut atom.row.sources {
                    source.key = src_key;
                }
            }
            if matching.is_none()
                && let Some(current) =
                    message(item).filter(|message| message.producer_message_id.is_some())
            {
                let candidates = old
                    .iter()
                    .filter(|old| {
                        message(&old.value).is_some_and(|previous| {
                            previous.producer_message_id == current.producer_message_id
                                && previous.role == current.role
                                && previous.tool_call_id == current.tool_call_id
                                && previous.tool_name == current.tool_name
                                && previous.observation_sequence == current.observation_sequence
                        })
                    })
                    .collect::<Vec<_>>();
                if let [previous] = candidates.as_slice() {
                    for atom in &mut atoms {
                        if let Some(previous) = previous.atoms.iter().find(|previous| {
                            previous.identity == atom.identity
                                && previous.row.sources[0].block_index
                                    == atom.row.sources[0].block_index
                        }) {
                            atom.row.key = previous.row.key;
                            for source in &mut atom.row.sources {
                                source.key = previous.row.sources[0].key;
                            }
                            if let DisplayBody::Information(info) = &mut atom.row.body {
                                for section in &mut info.sections {
                                    for source in &mut section.sources {
                                        source.key = previous.row.sources[0].key;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if matching.is_none() && let TimelineItem::Compaction(current) = item
                && let Some(previous) = old.iter().find(|old| matches!(old.value.as_ref(), TimelineItem::Compaction(previous)
                    if previous.id == current.id || current.producer_id().is_some_and(|id| previous.producer_id() == Some(id))))
                && let ([atom], [previous]) = (atoms.as_mut_slice(), previous.atoms.as_slice())
            {
                atom.row.key = previous.row.key;
                for source in &mut atom.row.sources { source.key = previous.row.sources[0].key; }
                if let DisplayBody::Information(info) = &mut atom.row.body {
                    for section in &mut info.sections {
                        for source in &mut section.sources { source.key = previous.row.sources[0].key; }
                    }
                }
            }
            let observation_matches = |candidate: &TimelineItem| match (item, candidate) {
                (TimelineItem::Hook(current), TimelineItem::Hook(previous)) => {
                    current.id == previous.id
                }
                (TimelineItem::HookRetention(current), TimelineItem::HookRetention(previous)) => {
                    current.source_id == previous.source_id
                }
                _ => false,
            };
            if matching.is_none()
                && matches!(item, TimelineItem::Hook(_) | TimelineItem::HookRetention(_))
            {
                let mut candidates = old.iter().filter(|old| observation_matches(&old.value));
                if let Some(previous) = candidates.next()
                    && candidates.next().is_none()
                    && timeline
                        .iter()
                        .filter(|item| observation_matches(item))
                        .count()
                        == 1
                    && let ([atom], [previous]) = (atoms.as_mut_slice(), previous.atoms.as_slice())
                {
                    atom.row.key = previous.row.key;
                    for source in &mut atom.row.sources {
                        source.key = previous.row.sources[0].key;
                    }
                    if let DisplayBody::Information(info) = &mut atom.row.body {
                        for section in &mut info.sections {
                            for source in &mut section.sources {
                                source.key = previous.row.sources[0].key;
                            }
                        }
                    }
                }
            }
            if matching.is_none()
                && matches!(item, TimelineItem::WorkDuration(_))
                && index + 1 == timeline.len()
                && revision.work_started_at.is_none()
                && let Some(timer_key) = self.work_timer_key.take()
                && let [atom] = atoms.as_mut_slice()
            {
                atom.row.key = timer_key;
            }
            if matching.is_none() {
                for handoff in revision.completed.iter().filter(|h| {
                    h.timeline_index == index
                        && message(item).is_some_and(|message| {
                            message.producer_message_id == h.stream.producer_message_id
                        })
                        && ((self.stream_epoch == Some((h.stream.epoch, h.stream.generation))
                            && self.stream_producer == h.stream.producer_message_id)
                            || h.stream
                                .producer_message_id
                                .as_ref()
                                .is_some_and(|producer| {
                                    self.parked_streams.iter().any(|entry| {
                                        entry.epoch == (h.stream.epoch, h.stream.generation)
                                            && &entry.producer == producer
                                    })
                                }))
                }) {
                    for atom in &mut atoms {
                        let position = atom.row.sources[0].block_index;
                        if handoff.blocks.get(&position) != Some(&atom.identity) {
                            continue;
                        }
                        if atom.row.sources.iter().any(|source| {
                            message(item)
                                .and_then(|m| m.blocks.get(source.block_index))
                                .is_none_or(|block| {
                                    handoff.blocks.get(&source.block_index)
                                        != Some(&BlockIdentity::of(block))
                                })
                        }) {
                            continue;
                        }
                        if let BlockIdentity::Tool(id) = &atom.identity
                            && (self.call_counts.get(id) != Some(&1)
                                || self.result_counts.get(id).copied().unwrap_or_default() > 1)
                        {
                            continue;
                        }
                        let keys = (self.stream_epoch
                            == Some((handoff.stream.epoch, handoff.stream.generation))
                            && self.stream_producer == handoff.stream.producer_message_id)
                            .then(|| {
                                self.stream.iter().find(|s| {
                                    s.row.sources[0].block_index == position
                                        && s.identity == atom.identity
                                })
                            })
                            .flatten()
                            .map(|previous| (previous.row.sources[0].key, previous.row.key))
                            .or_else(|| {
                                self.parked_streams
                                    .iter()
                                    .find(|entry| {
                                        entry.epoch
                                            == (handoff.stream.epoch, handoff.stream.generation)
                                            && Some(&entry.producer)
                                                == handoff.stream.producer_message_id.as_ref()
                                    })
                                    .and_then(|entry| {
                                        entry.blocks.iter().find(|(index, identity, _, _)| {
                                            *index == position && *identity == atom.identity
                                        })
                                    })
                                    .map(|(_, _, source, display)| (*source, *display))
                            });
                        if let Some((source_key, display_key)) = keys {
                            atom.row.key = display_key;
                            for source in &mut atom.row.sources {
                                source.key = source_key;
                            }
                            if let DisplayBody::Information(info) = &mut atom.row.body {
                                for section in &mut info.sections {
                                    for source in &mut section.sources {
                                        source.key = source_key;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // Native previews may finish before a committed entry ID exists.
            // Exact producer ownership and compatible sparse slots authorize
            // that handoff, never equal text or an adjacent message.
            if let Some(current) =
                message(item).filter(|message| message.producer_message_id.is_some())
            {
                let unique = timeline
                    .iter()
                    .filter_map(message)
                    .filter(|other| {
                        other.producer_message_id == current.producer_message_id
                            && other.role == current.role
                            && other.tool_call_id == current.tool_call_id
                            && other.tool_name == current.tool_name
                            && other.observation_sequence == current.observation_sequence
                    })
                    .count()
                    == 1;
                if unique {
                    for atom in &mut atoms {
                        let position = atom.row.sources[0].block_index;
                        let candidates = self
                            .live
                            .iter()
                            .filter(|(live, _)| {
                                live.message.producer_message_id == current.producer_message_id
                                    && live.message.role == current.role
                                    && live.message.tool_call_id == current.tool_call_id
                                    && live.message.tool_name == current.tool_name
                                    && live.message.observation_sequence
                                        == current.observation_sequence
                                    && (live.block_offset == Some(position)
                                        || (live.block_indices.is_some()
                                            && matches!(
                                                current.role,
                                                MessageRole::ToolResult
                                                    | MessageRole::BashExecution
                                            )))
                                    // Do not lend this key to a canonical atom while the
                                    // retained preview is still rendered under it.
                                    && !revision.live_messages.iter().any(|incoming| {
                                        incoming.key == live.key
                                            && incoming.canonical_id.as_deref().is_none_or(
                                                |id| !self.committed_ids.contains(id),
                                            )
                                    })
                            })
                            .collect::<Vec<_>>();
                        if let [(_, previous)] = candidates.as_slice()
                            && let Some(previous) =
                                previous.iter().find(|old| old.identity == atom.identity)
                        {
                            atom.row.key = previous.row.key;
                            for source in &mut atom.row.sources {
                                source.key = previous.row.sources[0].key;
                            }
                            if let DisplayBody::Information(info) = &mut atom.row.body {
                                for section in &mut info.sections {
                                    for source in &mut section.sources {
                                        source.key = previous.row.sources[0].key;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // Producer record identity, never equal text, authorizes live handoff.
            if let Some(id) = message(item).and_then(|message| message.source_entry_id.as_deref()) {
                for atom in &mut atoms {
                    let position = atom.row.sources[0].block_index;
                    let candidates: Vec<_> = self
                        .live
                        .iter()
                        .filter(|(live, _)| {
                            live.canonical_id.as_deref() == Some(id)
                                && live.block_offset.is_some_and(|offset| {
                                    position >= offset
                                        && position
                                            < offset
                                                .saturating_add(live.message.blocks.len().max(1))
                                })
                        })
                        .collect();
                    if let [(_, previous)] = candidates.as_slice()
                        && let Some(previous) = previous.iter().find(|old| {
                            old.row.sources[0].block_index == position
                                && old.identity == atom.identity
                        })
                    {
                        atom.row.key = previous.row.key;
                        for source in &mut atom.row.sources {
                            source.key = previous.row.sources[0].key;
                        }
                        if let DisplayBody::Information(info) = &mut atom.row.body {
                            for section in &mut info.sections {
                                for source in &mut section.sources {
                                    source.key = previous.row.sources[0].key;
                                }
                            }
                        }
                    }
                }
            }
            for atom in &mut atoms {
                if let Operation::Call(id) = &atom.operation
                    && self.call_counts.get(id) == Some(&1)
                    && let DisplayBody::Information(info) = &mut atom.row.body
                    && let Some(name) = &info.label
                    && let Some(previous) = self.activity_calls.get(&(id.clone(), name.clone()))
                    && revision
                        .activities
                        .get(id)
                        .and_then(|a| a.invocation_args.as_ref())
                        .is_none_or(|args| Arc::ptr_eq(args, &previous.arguments))
                {
                    atom.row.key = previous.atom.row.key;
                    for source in &mut atom.row.sources {
                        source.key = previous.atom.row.sources[0].key;
                    }
                    for section in &mut info.sections {
                        for source in &mut section.sources {
                            source.key = previous.atom.row.sources[0].key;
                        }
                    }
                }
            }
            Self::remap(&mut atoms, index);
            self.committed.push(CachedItem {
                value: matching
                    .filter(|index| old[*index].value.as_ref() == item)
                    .map_or_else(|| Arc::new(item.clone()), |index| old[index].value.clone()),
                atoms,
            });
        }
        self.source_revision = Some(revision.sources.retain());
    }

    fn refresh_stream(&mut self, revision: TranscriptRead<'_>, current_handled: bool) {
        if self
            .stream_revision
            .as_ref()
            .is_some_and(|old| revision.stream.matches(old))
            && self.stream_source_revision == self.source_revision
        {
            return;
        }
        self.stream_source_revision = self.source_revision.clone();
        let semantics = revision.active.or(revision.retained);
        let epoch = semantics.map(|s| (s.epoch, s.generation));
        self.stream_producer = semantics.and_then(|s| s.producer_message_id.clone());
        let old = std::mem::take(&mut self.stream);
        if !revision.live_messages.is_empty() {
            let previous = std::mem::take(&mut self.live);
            for live in revision.live_messages {
                let old = previous.iter().find(|(old, _)| old.key == live.key);
                if live
                    .canonical_id
                    .as_ref()
                    .is_some_and(|id| self.committed_ids.contains(id))
                {
                    continue;
                }
                if let Some((_, atoms)) = old.filter(|(old, _)| old == live) {
                    self.stream.extend(atoms.iter().cloned());
                    self.live.push((live.clone(), atoms.clone()));
                    continue;
                }
                let mut atoms = self.item(&TimelineItem::Message(live.message.clone()), 0);
                for atom in &mut atoms {
                    let local = atom.row.sources[0].block_index;
                    if let Some((_, old_atoms)) = old
                        && let Some(old) = old_atoms.iter().find(|old| {
                            old.row.sources[0].block_index == live.source_index(local)
                                && old.identity == atom.identity
                        })
                    {
                        atom.row.key = old.row.key;
                        for source in &mut atom.row.sources {
                            source.key = old.row.sources[0].key;
                        }
                    }
                    for source in &mut atom.row.sources {
                        source.timeline_index = None;
                        source.block_index = live.source_index(source.block_index);
                    }
                    if let DisplayBody::Information(info) = &mut atom.row.body {
                        for section in &mut info.sections {
                            section.sources = atom.row.sources.clone();
                        }
                    }
                }
                self.stream.extend(atoms.iter().cloned());
                self.live.push((live.clone(), atoms));
            }
            self.stream_epoch = None;
            self.stream_revision = Some(revision.stream.retain());
            return;
        }
        self.live.clear();
        if !current_handled
            && let Some(stream) = revision.streaming.filter(|_| !revision.streaming_hidden)
        {
            let role = semantics
                .map(|s| s.role.clone())
                .unwrap_or(MessageRole::Assistant);
            let notice = stream
                .message
                .as_ref()
                .filter(|message| message.supervisor_notice.is_some() || message.notice.is_some());
            if notice.is_some()
                || matches!(role, MessageRole::ToolResult | MessageRole::BashExecution)
            {
                let mut message = if let Some(notice) = notice {
                    let mut message = notice.clone();
                    message.blocks = stream
                        .blocks
                        .values()
                        .map(StreamingBlock::to_content_block)
                        .collect();
                    message
                } else {
                    let active = semantics.unwrap();
                    let mut message = NormalizedMessage::new(
                        role.clone(),
                        stream
                            .blocks
                            .values()
                            .map(StreamingBlock::to_content_block)
                            .collect(),
                        Value::Null,
                    );
                    message.tool_call_id = active.tool_call_id.clone();
                    message.tool_name = active.tool_name.clone();
                    message.is_error = active.is_error;
                    message.result_presentation = stream.result_presentation.clone();
                    message
                };
                message.state = if notice.is_some() { None } else { stream.state };
                let mut atom = self.item(&TimelineItem::Message(message), 0).remove(0);
                let previous = (self.stream_epoch == epoch)
                    .then(|| old.first())
                    .flatten()
                    .filter(|a| a.operation == atom.operation);
                if let Some(previous) = previous {
                    atom.row.key = previous.row.key;
                }
                let primary = previous
                    .and_then(|a| a.row.sources.first())
                    .map(|s| s.key)
                    .unwrap_or(atom.row.sources[0].key);
                atom.row.sources = stream
                    .blocks
                    .keys()
                    .copied()
                    .map(|block_index| SourceRef {
                        user: role == MessageRole::User,
                        key: primary,
                        timeline_index: None,
                        epoch: epoch.map(|e| e.0),
                        block_index,
                    })
                    .collect();
                if atom.row.sources.is_empty() {
                    atom.row.sources.push(SourceRef {
                        user: role == MessageRole::User,
                        key: primary,
                        timeline_index: None,
                        epoch: epoch.map(|e| e.0),
                        block_index: 0,
                    });
                }
                if let DisplayBody::Information(info) = &mut atom.row.body {
                    info.state = if notice.is_some() { None } else { stream.state };
                    for section in &mut info.sections {
                        section.sources = atom.row.sources.clone();
                    }
                }
                self.stream.push(atom);
                self.stream_epoch = epoch;
                self.stream_revision = Some(revision.stream.retain());
                return;
            }
            for (position, live_block) in stream.blocks.iter() {
                let block = &live_block.to_content_block();
                let mut atom = self.block(
                    block,
                    &role,
                    BlockLocation {
                        timeline_index: None,
                        epoch: epoch.map(|e| e.0),
                        block_index: *position,
                    },
                    None,
                    match block {
                        ContentBlock::ToolCall { id, .. } => stream.tool_presentations.get(id),
                        _ => None,
                    },
                );
                for source in &mut atom.row.sources {
                    source.user = role == MessageRole::User;
                }
                if let DisplayBody::Information(info) = &mut atom.row.body {
                    for section in &mut info.sections {
                        for source in &mut section.sources {
                            source.user = role == MessageRole::User;
                        }
                    }
                }
                atom.source_state = stream.state;
                if !matches!(block, ContentBlock::ToolCall { .. })
                    && let DisplayBody::Information(info) = &mut atom.row.body
                {
                    info.state = stream.state;
                }
                if role != MessageRole::Assistant {
                    atom.operation = Operation::Boundary;
                }
                let unique = match &atom.identity {
                    BlockIdentity::Tool(id) => !id.trim().is_empty() && self.call_counts.get(id).copied().unwrap_or_default() == 0 && self.result_counts.get(id).copied().unwrap_or_default() <= 1 && stream.blocks.values().filter(|b| matches!(b, StreamingBlock::ToolCall { id: other, .. } if other == id)).count() == 1,
                    _ => true,
                };
                if epoch.is_some()
                    && self.stream_epoch == epoch
                    && unique
                    && let Some(previous) = old.iter().find(|a| {
                        a.row.sources[0].block_index == *position && a.identity == atom.identity
                    })
                {
                    atom.row.key = previous.row.key;
                    atom.row.sources[0].key = previous.row.sources[0].key;
                    if let DisplayBody::Information(info) = &mut atom.row.body {
                        for section in &mut info.sections {
                            section.sources[0].key = previous.row.sources[0].key;
                        }
                    }
                }
                if unique
                    && let Some(entry) = self.parked_streams.iter().find(|entry| {
                        Some(entry.epoch) == epoch
                            && Some(&entry.producer) == self.stream_producer.as_ref()
                    })
                    && let Some((_, _, source, display)) =
                        entry.blocks.iter().find(|(index, identity, _, _)| {
                            *index == *position && *identity == atom.identity
                        })
                {
                    atom.row.key = *display;
                    for reference in &mut atom.row.sources {
                        reference.key = *source;
                    }
                    if let DisplayBody::Information(info) = &mut atom.row.body {
                        for section in &mut info.sections {
                            for reference in &mut section.sources {
                                reference.key = *source;
                            }
                        }
                    }
                }
                self.stream.push(atom);
            }
        }
        self.stream_epoch = epoch;
        self.stream_revision = Some(revision.stream.retain());
    }

    /// Counters can repeat across detail baselines. Reconcile the new source
    /// with existing display atoms instead of treating equal counters as proof.
    pub(crate) fn refresh_detail_source(&mut self) {
        self.source_revision = None;
        self.stream_source_revision = None;
    }

    pub fn update_read(
        &mut self,
        conversation: TranscriptRead<'_>,
        may_form: impl Fn(&DisplayRow, &DisplayRow) -> bool,
    ) -> bool {
        // Native producers can interleave several identified drafts. Project
        // sparse slots through the same producer-keyed live path used by child
        // transcripts, without changing canonical history or losing old previews.
        let native = Self::native_previews(conversation);
        let current_handled = native.current_handled;
        let conversation = TranscriptRead {
            live_messages: if native.messages.is_empty() {
                conversation.live_messages
            } else {
                &native.messages
            },
            ..conversation
        };
        let send_times = canonical_send_times(conversation);
        self.previous_rows = None;
        self.changed_rows = None;
        let previous_source_revision = self.source_revision.clone();
        if let (
            Some(StoredRevision::Child { identity: old, .. }),
            TranscriptRevision::Child { identity, .. },
        ) = (&previous_source_revision, conversation.sources)
            && old.as_ref() != identity
        {
            // Canonical record IDs are session-local. A different child must
            // never inherit the previous child's disclosure through equal IDs.
            self.live.clear();
            self.activity_calls.clear();
            self.parked_streams.clear();
            self.stream_producer = None;
            self.stream.clear();
            self.stream_epoch = None;
            self.stream_revision = None;
        }
        // A commit receipt can arrive together with history. Update only its
        // metadata before refreshing sources, keeping the previous live rows.
        for (old, _) in &mut self.live {
            if let Some(message) =
                conversation
                    .timeline
                    .iter()
                    .filter_map(message)
                    .find(|message| {
                        old.message.producer_message_id.is_some()
                            && old.message.producer_message_id == message.producer_message_id
                            && old.message.role == message.role
                            && old.message.tool_call_id == message.tool_call_id
                            && old.message.tool_name == message.tool_name
                            && old.message.observation_sequence == message.observation_sequence
                    })
            {
                old.canonical_id.clone_from(&message.source_entry_id);
            }
            if let Some(incoming) = conversation
                .live_messages
                .iter()
                .find(|live| live.key == old.key)
            {
                old.canonical_id.clone_from(&incoming.canonical_id);
                old.block_offset = incoming.block_offset;
            }
        }
        self.park_stream();
        self.refresh_sources(conversation);
        self.refresh_stream(conversation, current_handled);
        // Switched drafts retain keys, never their formatted bodies. Prune on
        // stream-only changes as well as canonical source mutations.
        let mut active_keys = self
            .committed
            .iter()
            .flat_map(|item| &item.atoms)
            .chain(&self.stream)
            .map(|atom| atom.row.key)
            .collect::<HashSet<_>>();
        self.thinking_cache
            .retain(|key, _| active_keys.contains(key));
        let child_keys = self
            .thinking_keys
            .iter()
            .filter(|((parent, _), _)| active_keys.contains(parent))
            .map(|(_, (_, child))| *child)
            .collect::<Vec<_>>();
        active_keys.extend(child_keys);
        self.execution_cache
            .retain(|key, _| active_keys.contains(key));
        // Evict derived identities together with their bounded parked owner,
        // including when only the streaming revision advances.
        let mut surviving = self
            .committed
            .iter()
            .flat_map(|item| &item.atoms)
            .chain(&self.stream)
            .map(|atom| atom.row.key)
            .collect::<HashSet<_>>();
        surviving.extend(
            self.parked_streams
                .iter()
                .flat_map(|entry| entry.blocks.iter().map(|(_, _, _, key)| *key)),
        );
        self.thinking_keys
            .retain(|(key, _), _| surviving.contains(key));
        surviving.extend(self.thinking_keys.values().map(|(_, key)| *key));
        self.execution_keys
            .retain(|(key, _), _| surviving.contains(key));
        let mut committed_fold_changed = false;
        if previous_source_revision != self.source_revision {
            let atoms = self.committed.iter().flat_map(|item| item.atoms.iter().cloned()).collect();
            self.folded_committed = self.fold_execution(atoms, conversation);
        } else if let Some(last) = self.committed.last()
            && last.atoms.iter().any(|atom| matches!(&atom.row.body, DisplayBody::Prose { blocks, .. } if blocks.iter().any(|block| block.text.as_ref().is_some_and(|text| text.contains("```")))))
        {
            // Only the final committed message can gain evidence from the live reply.
            let atoms = last.atoms.clone();
            let index = self.committed.len() - 1;
            let folded = self.fold_execution(atoms, conversation);
            let tail_start = self.folded_committed.iter().rposition(|atom| atom.row.sources.first().is_none_or(|source| source.timeline_index != Some(index))).map_or(0, |position| position + 1);
            committed_fold_changed = self.folded_committed[tail_start..].iter().map(|atom| &atom.row).ne(folded.iter().map(|atom| &atom.row));
            self.folded_committed.truncate(tail_start);
            self.folded_committed.extend(folded);
        }
        let mut stream = self.fold_execution(self.stream.clone(), conversation);
        // ToolStart owns an invocation independently of the single message stream.
        // Only original typed arguments authorize a row; progress JSON is opaque.
        let previous_calls = std::mem::take(&mut self.activity_calls);
        for (id, activity) in conversation.activities {
            let Some(arguments) = &activity.invocation_args else {
                continue;
            };
            if activity.kind != ActivityKind::Tool || activity.history_derived {
                continue;
            }
            let identity = (id.clone(), activity.label.clone());
            let represented = self.represented_tools.get(id).is_some_and(|names| names.contains(&activity.label))
                || stream.iter().any(|atom| {
                    matches!(&atom.operation, Operation::Call(other) | Operation::Result(other) if other == id)
                        && matches!(&atom.row.body, DisplayBody::Information(info) if info.label.as_deref() == Some(activity.label.as_str()))
                });
            if represented {
                continue;
            }
            let atom = if let Some(previous) = previous_calls
                .get(&identity)
                .filter(|previous| Arc::ptr_eq(&previous.arguments, arguments))
            {
                previous.atom.clone()
            } else {
                self.block(
                    &ContentBlock::ToolCall {
                        id: id.clone(),
                        name: activity.label.clone(),
                        arguments: arguments.as_ref().clone().into(),
                        argument_buffer: String::new(),
                    },
                    &MessageRole::Assistant,
                    BlockLocation {
                        timeline_index: None,
                        epoch: None,
                        block_index: 0,
                    },
                    None,
                    None,
                )
            };
            self.activity_calls.insert(
                identity,
                ActivityCall {
                    arguments: arguments.clone(),
                    atom: atom.clone(),
                },
            );
            stream.push(atom);
        }
        let placeholder = !conversation.streaming_hidden
            && conversation.work_started_at.is_none()
            && *conversation.phase == ConversationPhase::Streaming
            && !stream.iter().any(|atom| match &atom.row.body {
                DisplayBody::Information(info) if info.kind == InformationKind::Thinking => info
                    .sections
                    .iter()
                    .flat_map(|section| &section.contents)
                    .any(|content| !content.text.trim().is_empty()),
                DisplayBody::Prose { blocks, .. } => blocks.iter().any(|block| {
                    block
                        .text
                        .as_ref()
                        .is_none_or(|text| !text.trim().is_empty())
                }),
                _ => true,
            });
        let work_timer = conversation.work_started_at.is_some();
        let topology: Vec<_> = stream
            .iter()
            .map(|a| {
                (
                    a.operation.clone(),
                    a.identity.clone(),
                    a.row.key,
                    a.visible,
                )
            })
            .collect();
        // Count the actual input blocks, even when a boundary-role message
        // renders as one result atom. A nested duplicate still invalidates pairing.
        let mut stream_call_ids: Vec<_> = conversation
            .streaming
            .filter(|_| conversation.live_messages.is_empty())
            .filter(|_| !conversation.streaming_hidden)
            .into_iter()
            .flat_map(|stream| stream.blocks.values())
            .filter_map(|block| match block {
                StreamingBlock::ToolCall { id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect();
        stream_call_ids.extend(
            self.live
                .iter()
                .flat_map(|(live, _)| &live.message.blocks)
                .filter_map(|block| match block {
                    ContentBlock::ToolCall { id, .. } => Some(id.clone()),
                    _ => None,
                }),
        );
        let mut activity_call_ids: Vec<_> = self
            .activity_calls
            .keys()
            .map(|(id, _)| id.clone())
            .collect();
        activity_call_ids.sort();
        stream_call_ids.extend(activity_call_ids);
        let observation_order = self
            .live
            .iter()
            .map(|(live, _)| {
                (
                    live.key.clone(),
                    live.message.observation_sequence,
                    live.message.block_sequences.clone(),
                )
            })
            .collect::<Vec<_>>();
        let native_stream_order = self.native_stream_order(conversation);
        // Text/argument token updates alter only the cached tail. Matching and
        // committed payloads are untouched until operation topology changes.
        if !stream.iter().any(|atom| matches!(&atom.row.body, DisplayBody::Information(info) if info.kind == InformationKind::ExecutionCode))
            && !committed_fold_changed
            && self.projected_sources == self.source_revision
            && previous_source_revision == self.source_revision
            && topology == self.stream_topology
            && stream_call_ids == self.stream_call_ids
            && placeholder == self.projected_placeholder
            && work_timer == self.projected_work_timer
            && observation_order == self.projected_observation_order
            && native_stream_order == self.projected_native_stream_order
            && conversation.activities.iter().all(|(id, activity)| {
                self.observed_tool_identities
                    .get(id)
                    .is_none_or(|(_, _, _, sequence)| sequence == &activity.start_sequence)
            })
            && (!self.pending
                || self
                    .pending_pairs
                    .iter()
                    .all(|(call, result)| !may_form(call, result)))
        {
            let mut changed = vec![];
            let mut refresh_stream_states = false;
            if !placeholder {
                for atom in &stream {
                    let Some(index) = self.stream_display.get(&atom.row.sources[0].key).copied()
                    else {
                        continue;
                    };
                    let current = &mut self.rows[index];
                    let mut row = atom.row.clone();
                    if current.key != row.key {
                        row = current.clone();
                        let replaced: HashSet<_> =
                            atom.row.sources.iter().map(|source| source.key).collect();
                        row.sources.retain(|source| !replaced.contains(&source.key));
                        row.sources.extend(atom.row.sources.clone());
                        if let (DisplayBody::Information(input), DisplayBody::Information(output)) =
                            (&mut row.body, &atom.row.body)
                        {
                            input.sections.retain(|section| {
                                section
                                    .sources
                                    .iter()
                                    .all(|source| !replaced.contains(&source.key))
                            });
                            Self::append_output(input, output);
                        }
                    }
                    let tool_row = self
                        .tool_rows
                        .iter()
                        .find(|(row_index, _, _, _)| *row_index == index);
                    if let Some((_, id, settled, owns_output)) = tool_row
                        && let DisplayBody::Information(info) = &mut row.body
                    {
                        let state = Self::tool_state(
                            conversation,
                            id,
                            info.label.as_deref(),
                            *settled,
                            *owns_output,
                        );
                        if !owns_output
                            && let Some(facts) = conversation
                                .activities
                                .get(id)
                                .filter(|activity| {
                                    info.label.as_deref() == Some(activity.label.as_str())
                                })
                                .and_then(|activity| activity.presentation.as_ref())
                        {
                            Self::apply_tool_presentation(info, facts);
                        }
                        info.state = state;
                        // The live atom is rebuilt from source blocks and never
                        // carries the observation-owned annotations that
                        // refresh_tool_states keeps on the row: local timing, the
                        // execution interval, and the partial output section it
                        // appends for a running invocation. Carry them over before
                        // comparing, otherwise every pass strips and re-applies
                        // them, `changed` never empties, and the refresh below
                        // re-notifies the scroller that observed this pass -- an
                        // observer loop that starves the frame which would settle
                        // the deferred pairing.
                        if let DisplayBody::Information(previous) = &current.body {
                            if info.timing.is_none() {
                                info.timing = previous.timing;
                            }
                            if info.execution_duration.is_none() {
                                info.execution_duration = previous.execution_duration;
                            }
                            if settled.is_none() {
                                let observed: Vec<_> = previous
                                    .sections
                                    .iter()
                                    .filter(|section| section.kind == SectionKind::Output)
                                    .cloned()
                                    .collect();
                                info.sections
                                    .retain(|section| section.kind != SectionKind::Output);
                                if conversation.activities.get(id).is_some_and(|activity| {
                                    info.label.as_deref() == Some(activity.label.as_str())
                                        && (state == Some(ActivityState::Running)
                                            || activity.output_final)
                                }) {
                                    info.sections.extend(observed);
                                }
                            }
                        }
                    }
                    if *current != row {
                        *current = row;
                        changed.push(index);
                        refresh_stream_states |= tool_row.is_some();
                    }
                }
            }
            self.refresh_tool_states(conversation, &mut changed, refresh_stream_states);
            for (index, row) in self.rows.iter_mut().enumerate() {
                let sent_at = reported_sent_at(row, conversation, &send_times);
                if row.sent_at != sent_at {
                    row.sent_at = sent_at;
                    changed.push(index);
                }
            }
            changed.sort_unstable();
            changed.dedup();
            if !changed.is_empty() {
                self.revision += 1;
                self.changed_rows = Some(changed);
                return true;
            }
            return false;
        }
        let mut atoms: Vec<_> = self.folded_committed.clone();
        // A stopped/crashed stream can retain an unfinished tail. The measured
        // boundary belongs after that tail, without fabricating a message_end.
        let stopped_duration = if conversation.work_started_at.is_none()
            && atoms
                .last()
                .is_some_and(|atom| matches!(atom.row.body, DisplayBody::WorkDuration(_)))
        {
            atoms.pop()
        } else {
            None
        };
        if placeholder {
            if self.placeholder_key.is_none() {
                self.placeholder_key = Some(self.allocate().1);
            }
            atoms.push(Atom {
                source_state: None,
                row: DisplayRow {
                    sent_at: None,
                    key: self.placeholder_key.unwrap(),
                    sources: vec![],
                    body: DisplayBody::Placeholder,
                },
                operation: Operation::Boundary,
                identity: BlockIdentity::Unknown,
                visible: true,
            });
        } else {
            atoms.extend(stream.iter().cloned());
            self.placeholder_key = None;
        }
        atoms.extend(stopped_duration);
        #[cfg(any(test, feature = "test-support"))]
        {
            self.matched_atoms += atoms.len();
        }
        let mut calls: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut results: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut segments = Vec::with_capacity(atoms.len());
        let mut segment = 0;
        for (i, atom) in atoms.iter().enumerate() {
            match &atom.operation {
                Operation::Call(id) if !id.trim().is_empty() => {
                    calls.entry(id).or_default().push(i)
                }
                Operation::Result(id) if !id.trim().is_empty() => {
                    results.entry(id).or_default().push(i)
                }
                Operation::Boundary => segment += 1,
                _ => {}
            }
            segments.push(segment);
        }
        let old_pairs: HashSet<_> = self.rows.iter().filter(|r| matches!(&r.body, DisplayBody::Information(info) if info.sections.iter().any(|s| s.kind == SectionKind::Input) && info.sections.iter().any(|s| s.kind == SectionKind::Output))).map(|r| r.sources.iter().map(|s| s.key).collect::<Vec<_>>()).collect();
        let mut pairs = HashMap::new();
        self.pending = false;
        self.pending_pairs.clear();
        let mut stream_calls: HashMap<&str, usize> = HashMap::new();
        for id in &stream_call_ids {
            *stream_calls.entry(id).or_default() += 1;
        }
        for (id, call) in calls {
            let Some(result) = results.get(id) else {
                continue;
            };
            let visible_calls = self.call_counts.get(id).copied().unwrap_or_default()
                + stream_calls.get(id).copied().unwrap_or_default();
            if call.len() != 1
                || visible_calls != 1
                || result.len() != 1
                || call[0] >= result[0]
                || segments[call[0]] != segments[result[0]]
            {
                continue;
            }
            if !matches!((&atoms[call[0]].row.body, &atoms[result[0]].row.body),
                (DisplayBody::Information(input), DisplayBody::Information(output))
                if input.label.as_deref().is_some_and(|name| !name.is_empty()) && input.label == output.label)
            {
                continue;
            }
            let mut sources = atoms[call[0]]
                .row
                .sources
                .iter()
                .map(|s| s.key)
                .collect::<Vec<_>>();
            sources.extend(atoms[result[0]].row.sources.iter().map(|s| s.key));
            if old_pairs.contains(&sources) || may_form(&atoms[call[0]].row, &atoms[result[0]].row)
            {
                pairs.insert(call[0], result[0]);
            } else {
                self.pending = true;
                self.pending_pairs
                    .push((atoms[call[0]].row.clone(), atoms[result[0]].row.clone()));
            }
        }
        // Exact adapter invocation facts, not Markdown syntax, may place a
        // designated code slice inside its unique real call. Ambiguous/reused
        // identities and intervening authored prose remain separate.
        let mut execution_inputs: HashMap<usize, Vec<usize>> = HashMap::new();
        for (index, code) in atoms.iter().enumerate() {
            let DisplayBody::Information(info) = &code.row.body else {
                continue;
            };
            if info.kind != InformationKind::ExecutionCode {
                continue;
            }
            let Some(source) = info.sections.first().and_then(|s| s.contents.first()) else {
                continue;
            };
            let candidates = atoms
                .iter()
                .enumerate()
                .skip(index + 1)
                .take_while(|(_, a)| {
                    !matches!(
                        a.row.body,
                        DisplayBody::Prose { .. }
                            | DisplayBody::WorkDuration(_)
                            | DisplayBody::LiveWorkTimer
                    )
                })
                .filter_map(|(call_index, atom)| {
                    let Operation::Call(id) = &atom.operation else {
                        return None;
                    };
                    let DisplayBody::Information(call) = &atom.row.body else {
                        return None;
                    };
                    let mut evidence = Vec::new();
                    for metadata in conversation
                        .timeline
                        .iter()
                        .filter_map(message)
                        .chain(self.live.iter().map(|(live, _)| &live.message))
                    {
                        if let Some(facts) = metadata.tool_presentations.get(id) {
                            evidence.extend(facts.execution_sources.iter().cloned());
                        }
                    }
                    if let Some(facts) = conversation
                        .streaming
                        .and_then(|s| s.tool_presentations.get(id))
                    {
                        evidence.extend(facts.execution_sources.iter().cloned());
                    }
                    let unique = self.call_counts.get(id).copied().unwrap_or_default()
                        + stream_calls.get(id.as_str()).copied().unwrap_or_default()
                        == 1;
                    (unique
                        && call.kind.is_tool()
                        && !execution::ranges(&source.text, &evidence).is_empty())
                    .then_some(call_index)
                })
                .collect::<Vec<_>>();
            if let [call] = candidates.as_slice() {
                execution_inputs.entry(*call).or_default().push(index);
            }
        }
        let mut consumed: HashSet<_> = pairs.values().copied().collect();
        consumed.extend(execution_inputs.values().flatten().copied());
        let activity_keys: HashSet<_> = self
            .activity_calls
            .values()
            .map(|call| call.atom.row.key)
            .collect();
        let mut rows = Vec::with_capacity(atoms.len());
        let mut row_segments = Vec::with_capacity(atoms.len());
        self.tool_rows.clear();
        for (i, atom) in atoms.iter().enumerate() {
            if !atom.visible || consumed.contains(&i) {
                continue;
            }
            let mut row = atom.row.clone();
            if let Some(inputs) = execution_inputs.get(&i) {
                for index in inputs {
                    row.sources.extend(atoms[*index].row.sources.clone());
                    if let (DisplayBody::Information(call), DisplayBody::Information(code)) =
                        (&mut row.body, &atoms[*index].row.body)
                    {
                        call.sections
                            .extend(code.sections.iter().cloned().map(|mut section| {
                                section.contents = section
                                    .contents
                                    .iter()
                                    .map(|content| Content::execution(&content.text))
                                    .collect();
                                section
                            }));
                    }
                }
            }
            if let Some(result) = pairs.get(&i) {
                row.sources.extend(atoms[*result].row.sources.clone());
                if let (DisplayBody::Information(input), DisplayBody::Information(output)) =
                    (&mut row.body, &atoms[*result].row.body)
                {
                    Self::append_output(input, output);
                }
            }
            if let Operation::Call(id) | Operation::Result(id) = &atom.operation
                && !id.trim().is_empty()
                && ((self.call_counts.get(id).copied().unwrap_or_default()
                    + stream_calls.get(id.as_str()).copied().unwrap_or_default()
                    <= 1
                    && results
                        .get(id.as_str())
                        .is_none_or(|results| results.len() <= 1))
                    || activity_keys.contains(&atom.row.key))
                && let DisplayBody::Information(info) = &row.body
            {
                self.tool_rows.push((
                    rows.len(),
                    id.clone(),
                    info.state,
                    matches!(atom.operation, Operation::Result(_)) || pairs.contains_key(&i),
                ));
            }
            rows.push(row);
            row_segments.push(segments[i]);
        }
        // Only parallel, explicitly observed invocations within the same
        // uninterrupted action island may move. Canonical source positions,
        // pairing and every authored/opaque boundary remain unchanged.
        let mut ordered = Vec::new();
        for (index, id, _, owns_output) in &self.tool_rows {
            let row = &rows[*index];
            let DisplayBody::Information(info) = &row.body else {
                continue;
            };
            let Some(activity) = conversation.activities.get(id).filter(|activity| {
                activity.kind == ActivityKind::Tool
                    && info.label.as_deref() == Some(activity.label.as_str())
                    && !activity.history_derived
            }) else {
                continue;
            };
            let Some(sequence) = activity.start_sequence else {
                continue;
            };
            // Result-only receipts do not prove which reused invocation began
            // them. A canonical call must carry the exact original arguments.
            let has_input = info
                .sections
                .iter()
                .any(|section| section.kind == SectionKind::Input);
            let exact_input = self.activity_calls.get(&(id.clone(), activity.label.clone())).is_some_and(|call| {
                call.atom.row.key == row.key && activity.invocation_args.as_ref().is_some_and(|args| Arc::ptr_eq(&call.arguments, args))
            }) || row.sources.iter().any(|source| source.timeline_index.and_then(|position| conversation.timeline.get(position)).is_some_and(|item| {
                let message = match item { TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => message, _ => return false };
                message.blocks.iter().any(|block| matches!(block, ContentBlock::ToolCall { id: candidate, name, arguments, .. } if candidate == id && name == &activity.label && activity.invocation_args.as_ref().is_some_and(|args| arguments == args.as_ref())))
            }));
            if has_input
                && exact_input
                && (!*owns_output || self.call_counts.get(id).copied().unwrap_or_default() == 1)
            {
                ordered.push((*index, sequence));
            }
        }
        let mut begin = 0;
        while begin < ordered.len() {
            let mut end = begin + 1;
            while end < ordered.len()
                && ordered[end].0 == ordered[end - 1].0 + 1
                && row_segments[ordered[end].0] == row_segments[ordered[begin].0]
            {
                end += 1;
            }
            let mut island = ordered[begin..end]
                .iter()
                .map(|(index, sequence)| (*sequence, *index, rows[*index].clone()))
                .collect::<Vec<_>>();
            island.sort_by_key(|(sequence, _, _)| *sequence);
            let destinations = ordered[begin..end]
                .iter()
                .map(|(index, _)| *index)
                .collect::<Vec<_>>();
            let mapping = island
                .iter()
                .zip(&destinations)
                .map(|((_, old, _), new)| (*old, *new))
                .collect::<HashMap<_, _>>();
            for ((_, _, row), destination) in island.into_iter().zip(destinations) {
                rows[destination] = row;
            }
            for (index, _, _, _) in &mut self.tool_rows {
                if let Some(new) = mapping.get(index) {
                    *index = *new;
                }
            }
            begin = end;
        }
        self.place_observed_rows(&mut rows, conversation);
        if work_timer {
            let key = match self.work_timer_key {
                Some(key) => key,
                None => {
                    let key = self.allocate().1;
                    self.work_timer_key = Some(key);
                    key
                }
            };
            // This footer describes current work, not a source observation.
            // Append after placement so an older preview/tool cannot anchor it
            // ahead of a newly committed user message.
            rows.push(DisplayRow {
                sent_at: None,
                key,
                sources: vec![],
                body: DisplayBody::LiveWorkTimer,
            });
        } else {
            self.work_timer_key = None;
        }
        for row in &mut rows {
            row.sent_at = reported_sent_at(row, conversation, &send_times);
        }
        self.stream_display = rows
            .iter()
            .enumerate()
            .flat_map(|(index, row)| {
                row.sources
                    .iter()
                    .filter(|source| source.timeline_index.is_none())
                    .map(move |source| (source.key, index))
            })
            .collect();
        self.projected_sources = self.source_revision.clone();
        self.stream_topology = topology;
        self.stream_call_ids = stream_call_ids;
        self.projected_observation_order = observation_order;
        self.projected_native_stream_order = native_stream_order;
        self.projected_placeholder = placeholder;
        self.projected_work_timer = work_timer;
        // State is an observation of the existing activity owner. It neither
        // authorizes commands nor changes source/disclosure identities.
        let previous = std::mem::replace(&mut self.rows, rows);
        self.refresh_tool_states(conversation, &mut vec![], true);
        let rows = std::mem::replace(&mut self.rows, previous);
        if self.rows == rows {
            return false;
        }
        self.previous_rows = Some(std::mem::replace(&mut self.rows, rows));
        self.revision += 1;
        true
    }

    fn fold_execution(&mut self, atoms: Vec<Atom>, conversation: TranscriptRead<'_>) -> Vec<Atom> {
        let atoms = self.fold_thinking(atoms, conversation);
        let mut output = Vec::with_capacity(atoms.len());
        for atom in atoms {
            let DisplayBody::Prose {
                role: MessageRole::Assistant,
                blocks,
            } = &atom.row.body
            else {
                output.push(atom);
                continue;
            };
            let Some(text) = blocks.first().and_then(|block| block.text.as_ref()) else {
                output.push(atom);
                continue;
            };
            if !text.contains("```") && !text.contains("~~~") {
                output.push(atom);
                continue;
            }
            let source = &atom.row.sources[0];
            let mut evidence = Vec::new();
            if let Some(index) = source.timeline_index {
                for candidate in [Some(index), index.checked_add(1)].into_iter().flatten() {
                    if let Some(message) = conversation.timeline.get(candidate).and_then(message)
                        && message.role == MessageRole::Assistant
                        && message.visibility == MessageVisibility::Visible
                    {
                        evidence.extend(
                            message
                                .blocks
                                .iter()
                                .enumerate()
                                .filter(|(position, _)| {
                                    candidate != index || *position > source.block_index
                                })
                                .filter_map(|(_, block)| match block {
                                    ContentBlock::ToolCall { id, .. } => {
                                        message.tool_presentations.get(id)
                                    }
                                    _ => None,
                                })
                                .flat_map(|facts| facts.execution_sources.iter().cloned()),
                        );
                    }
                }
                if index + 1 == conversation.timeline.len()
                    && !conversation.streaming_hidden
                    && let Some(stream) = conversation.streaming
                {
                    evidence.extend(
                        stream
                            .tool_presentations
                            .values()
                            .flat_map(|facts| facts.execution_sources.iter().cloned()),
                    );
                }
            } else if let Some(ix) = self.live.iter().position(|(_, atoms)| {
                atoms
                    .iter()
                    .any(|atom| atom.row.sources.iter().any(|s| s.key == source.key))
            }) {
                for (offset, (live, _)) in self.live[ix..].iter().take(2).enumerate() {
                    if live.message.role == MessageRole::Assistant {
                        evidence.extend(
                            live.message
                                .blocks
                                .iter()
                                .enumerate()
                                .filter(|(position, _)| {
                                    offset > 0
                                        || position.saturating_add(live.block_offset.unwrap_or(0))
                                            > source.block_index
                                })
                                .filter_map(|(_, block)| match block {
                                    ContentBlock::ToolCall { id, .. } => {
                                        live.message.tool_presentations.get(id)
                                    }
                                    _ => None,
                                })
                                .flat_map(|facts| facts.execution_sources.iter().cloned()),
                        );
                    }
                }
            } else if let Some(stream) = conversation.streaming {
                evidence.extend(
                    stream
                        .blocks
                        .iter()
                        .filter(|(position, _)| **position > source.block_index)
                        .filter_map(|(_, block)| match block {
                            StreamingBlock::ToolCall { id, .. } => {
                                stream.tool_presentations.get(id)
                            }
                            _ => None,
                        })
                        .flat_map(|facts| facts.execution_sources.iter().cloned()),
                );
            }
            let source_message = source
                .timeline_index
                .and_then(|index| conversation.timeline.get(index))
                .and_then(message)
                .filter(|message| {
                    message.role == MessageRole::Assistant
                        && message.visibility == MessageVisibility::Visible
                })
                .or_else(|| {
                    self.live
                        .iter()
                        .find(|(_, atoms)| {
                            atoms
                                .iter()
                                .any(|atom| atom.row.sources.iter().any(|s| s.key == source.key))
                        })
                        .map(|(live, _)| &live.message)
                });
            let designation = source_message.and_then(|message| {
                let ContentBlock::Text(original) = message.blocks.get(source.block_index)? else {
                    return None;
                };
                let ranges = message.execution_ranges.get(&source.block_index)?;
                Some((original.clone(), ranges.clone()))
            });
            if let Some(cached) = self.execution_cache.get(&atom.row.key)
                && cached.original == atom.row
                && cached.state == atom.source_state
                && cached.designation == designation
                && cached.evidence == evidence
            {
                output.extend(cached.children.iter().cloned());
                continue;
            }
            let mut ranges = execution::ranges(text, &evidence);
            if let Some((original, designated)) = &designation {
                // Translate only an unambiguous exact slice of original source.
                let mut matches = original.match_indices(text.as_ref());
                if let Some((offset, _)) = matches.next()
                    && matches.next().is_none()
                {
                    for range in designated {
                        if range.start < range.end
                            && range.start >= offset
                            && range.end <= offset + text.len()
                            && original.is_char_boundary(range.start)
                            && original.is_char_boundary(range.end)
                        {
                            ranges.push(range.start - offset..range.end - offset);
                        }
                    }
                }
            }
            // A Markdown fence (including an unfinished stream) is prose unless
            // adapter ranges or exact invocation evidence designate this slice.
            ranges.sort_by_key(|range| range.start);
            let mut merged: Vec<Range<usize>> = Vec::new();
            for range in ranges {
                if let Some(previous) = merged.last_mut()
                    && range.start < previous.end
                {
                    previous.end = previous.end.max(range.end);
                } else {
                    merged.push(range);
                }
            }
            let ranges = merged;
            let cached_evidence = evidence;
            if ranges.is_empty() {
                self.execution_cache.insert(
                    atom.row.key,
                    ExecutionProjection {
                        original: atom.row.clone(),
                        state: atom.source_state,
                        evidence: cached_evidence,
                        designation,
                        children: vec![atom.clone()],
                    },
                );
                output.push(atom);
                continue;
            }
            let original = atom.row.clone();
            let output_start = output.len();
            let mut cursor = 0;
            let mut parts = Vec::new();
            for range in ranges {
                if cursor < range.start {
                    parts.push((cursor..range.start, false));
                }
                cursor = range.end;
                parts.push((range, true));
            }
            if cursor < text.len() {
                parts.push((cursor..text.len(), false));
            }
            for (ordinal, (range, code)) in parts.into_iter().enumerate() {
                let mut child = atom.clone();
                let (source_key, key) = if ordinal == 0 {
                    (source.key, atom.row.key)
                } else if let Some(keys) = self.execution_keys.get(&(atom.row.key, ordinal)) {
                    *keys
                } else {
                    let keys = self.allocate();
                    self.execution_keys.insert((atom.row.key, ordinal), keys);
                    keys
                };
                child.row.key = key;
                for source in &mut child.row.sources {
                    source.key = source_key;
                }
                let slice = &text[range];
                child.row.body = if code {
                    let mut body = Self::info(
                        InformationKind::ExecutionCode,
                        None,
                        execution::summary(slice),
                        vec![Content::text(slice.to_owned())],
                        SectionKind::Input,
                        true,
                    );
                    if let DisplayBody::Information(info) = &mut body {
                        info.state = atom.source_state;
                        info.sections[0].sources = child.row.sources.clone();
                    }
                    body
                } else {
                    let mut blocks = prose_blocks(&[ContentBlock::Text(slice.to_owned())]);
                    blocks[0].markdown_context = Some(text.clone());
                    DisplayBody::Prose {
                        role: MessageRole::Assistant,
                        blocks,
                    }
                };
                output.push(child);
            }
            self.execution_cache.insert(
                original.key,
                ExecutionProjection {
                    original,
                    state: atom.source_state,
                    evidence: cached_evidence,
                    designation,
                    children: output[output_start..].to_vec(),
                },
            );
        }
        output
    }

    fn refresh_tool_states(
        &mut self,
        conversation: TranscriptRead<'_>,
        changed: &mut Vec<usize>,
        force: bool,
    ) {
        let tool_activities = || {
            conversation.activities.iter().filter(|(_, activity)| {
                matches!(activity.kind, ActivityKind::Tool | ActivityKind::Bash)
            })
        };
        if !force && !self.tool_states_changed(conversation) {
            return;
        }
        #[cfg(test)]
        {
            self.tool_state_refreshes += 1;
        }
        self.observed_tool_identities = tool_activities()
            .map(|(id, activity)| {
                (
                    id.clone(),
                    (
                        activity.label.clone(),
                        activity.kind,
                        activity.invocation_args.clone(),
                        activity.start_sequence,
                    ),
                )
            })
            .collect();
        self.observed_tool_states = tool_activities()
            .map(|(id, activity)| (id.clone(), (activity.state, activity.execution_duration)))
            .collect();
        let mut outputs = HashMap::new();
        for (index, id, settled, owns_output) in &self.tool_rows {
            let label = match &self.rows[*index].body {
                DisplayBody::Information(info) => info.label.as_deref(),
                _ => None,
            };
            if !owns_output
                && let Some(activity) = conversation.activities.get(id)
                && label == Some(activity.label.as_str())
                && (Self::tool_state(conversation, id, label, *settled, *owns_output)
                    == Some(ActivityState::Running)
                    || activity.output_final)
            {
                // Deferred call/result pairs may share an ID. Clone its latest
                // only once, and never let a settled row mask a live consumer.
                outputs
                    .entry(id.clone())
                    .or_insert_with(|| (activity.output.clone(), activity.output_final));
            }
        }
        self.observed_tool_outputs = outputs;
        self.observed_tool_presentations = self
            .tool_rows
            .iter()
            .filter_map(|(_, id, _, _)| {
                conversation
                    .activities
                    .get(id)
                    .map(|activity| (id.clone(), activity.presentation.clone()))
            })
            .collect();
        self.observed_tool_timings = conversation.tool_timings.cloned().unwrap_or_default();
        self.observed_phase = Some(conversation.phase.clone());
        for (index, id, settled, owns_output) in &self.tool_rows {
            let DisplayBody::Information(info) = &mut self.rows[*index].body else {
                continue;
            };
            let state = Self::tool_state(
                conversation,
                id,
                info.label.as_deref(),
                *settled,
                *owns_output,
            );
            if !owns_output
                && let Some(facts) = conversation
                    .activities
                    .get(id)
                    .filter(|activity| info.label.as_deref() == Some(activity.label.as_str()))
                    .and_then(|activity| activity.presentation.as_ref())
            {
                let before = info.clone();
                Self::apply_tool_presentation(info, facts);
                if *info != before {
                    changed.push(*index);
                }
            }
            let timing = info
                .execution_duration
                .or_else(|| {
                    conversation
                        .activities
                        .get(id)
                        .filter(|activity| {
                            activity.kind == ActivityKind::Tool
                                && info.label.as_deref() == Some(activity.label.as_str())
                        })
                        .and_then(|activity| activity.execution_duration)
                })
                .map(|elapsed| ActivityTiming::Reported { elapsed })
                .or_else(|| {
                    conversation
                        .tool_timings
                        .and_then(|timings| timings.get(id))
                        .filter(|observed| {
                            info.kind.is_tool()
                                && info.label.as_deref() == Some(observed.tool_name.as_str())
                        })
                        .map(|observed| observed.timing)
                });
            // Partial output belongs to the actual invocation, before group caching.
            // A settled result remains the sole authority for completed output.
            if !owns_output {
                let mut sections = info.sections.clone();
                sections.retain(|section| section.kind != SectionKind::Output);
                if let Some(activity) = conversation.activities.get(id)
                    && info.label.as_deref() == Some(activity.label.as_str())
                    && (state == Some(ActivityState::Running) || activity.output_final)
                    && let Some(blocks) = activity.output.as_ref()
                {
                    sections.push(DetailSection {
                        kind: SectionKind::Output,
                        sources: info.sections[0].sources.clone(),
                        contents: Content::blocks(
                            blocks,
                            info.summary.category == ToolCategory::Execute,
                        ),
                    });
                }
                if sections != info.sections {
                    info.sections = sections;
                    changed.push(*index);
                }
            }
            if info.state != state || info.timing != timing {
                info.state = state;
                info.timing = timing;
                changed.push(*index);
            }
        }
    }

    pub(crate) fn tool_states_changed(&self, conversation: TranscriptRead<'_>) -> bool {
        let activities = || {
            conversation.activities.iter().filter(|(_, activity)| {
                matches!(activity.kind, ActivityKind::Tool | ActivityKind::Bash)
            })
        };
        conversation
            .tool_timings
            .map_or(!self.observed_tool_timings.is_empty(), |timings| {
                timings != &self.observed_tool_timings
            })
            || self.observed_phase.as_ref() != Some(conversation.phase)
            || self.observed_tool_states.len() != activities().count()
            || activities().any(|(id, activity)| {
                self.observed_tool_states.get(id)
                    != Some(&(activity.state, activity.execution_duration))
                    || self.observed_tool_identities.get(id).is_none_or(
                        |(name, kind, invocation, sequence)| {
                            name != &activity.label
                                || kind != &activity.kind
                                || sequence != &activity.start_sequence
                                || match (invocation, &activity.invocation_args) {
                                    (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
                                    (None, None) => false,
                                    _ => true,
                                }
                        },
                    )
            })
            || self.tool_rows.iter().any(|(_, id, _, _)| {
                conversation
                    .activities
                    .get(id)
                    .map(|activity| &activity.presentation)
                    != self.observed_tool_presentations.get(id)
            })
            || self.observed_tool_outputs.iter().any(|(id, previous)| {
                conversation
                    .activities
                    .get(id)
                    .map(|activity| (&activity.output, activity.output_final))
                    != Some((&previous.0, previous.1))
            })
    }

    fn tool_state(
        conversation: TranscriptRead<'_>,
        id: &str,
        name: Option<&str>,
        settled: Option<ActivityState>,
        owns_output: bool,
    ) -> Option<ActivityState> {
        if owns_output {
            return settled;
        }
        settled
            .filter(|state| {
                matches!(
                    state,
                    ActivityState::Succeeded
                        | ActivityState::Failed
                        | ActivityState::Cancelled
                        | ActivityState::Interrupted
                )
            })
            .or_else(|| {
                conversation
                    .activities
                    .get(id)
                    .filter(|activity| {
                        matches!(activity.kind, ActivityKind::Tool | ActivityKind::Bash)
                            && name == Some(activity.label.as_str())
                    })
                    .map(|activity| activity.state)
            })
            .or(settled)
    }

    pub fn source_location(
        &self,
        timeline_index: usize,
        block_index: usize,
    ) -> Option<(usize, Option<SectionKind>)> {
        self.rows.iter().enumerate().find_map(|(index, row)| {
            let source = row.sources.iter().find(|s| {
                s.timeline_index == Some(timeline_index) && s.block_index == block_index
            })?;
            let section = match &row.body {
                DisplayBody::Information(info) => info
                    .sections
                    .iter()
                    .find(|s| s.sources.iter().any(|s| s.key == source.key))
                    .map(|s| s.kind),
                _ => None,
            };
            Some((index, section))
        })
    }
}

impl Presentation {
    #[cfg(any(test, feature = "test-support"))]
    pub fn committed_visits(&self) -> usize {
        self.committed_visits
    }
}

impl Presentation {
    #[cfg(any(test, feature = "test-support"))]
    pub fn formatted_atoms(&self) -> usize {
        self.formatted_atoms
    }
}

impl Presentation {
    #[cfg(any(test, feature = "test-support"))]
    pub fn matched_atoms(&self) -> usize {
        self.matched_atoms
    }
}
