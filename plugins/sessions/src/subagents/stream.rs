//! Read-only child conversation rendering, without a SessionResource or submit path.
// Removed with the GPUI renderer (2026-11-09): the canonical child-transcript
// view module is kept as reference source (`stream/canonical.rs`), not compiled.

use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet, hash_map::DefaultHasher},
    fmt::{Debug, Write},
    hash::Hasher,
    time::Duration,
};

use morino_domain::{
    HistoryApplyMode, TimelineItem,
    session::{
        activity::{ActivityItem, ActivityState},
        event::SessionEvent,
        history::{HistoryBatch, HistoryRaw},
        message::{
            ContentBlock, MessageDuration, MessageRole, MessageTimestamp, MessageVisibility,
            NormalizedMessage,
        },
        projection::ConversationState,
        subagents::{
            ChildMessageEvidence, InspectionMessage, InspectionMessageKind,
            observation::{
                InspectProducer, ObservationInspection, ObservationStreamMessage,
                ObservationStreamPhase,
            },
        },
    },
};
use serde_json::{Value, json};
// ---- markdown view helper (removed with the GPUI renderer, 2026-11-09) ----
// use morino_ui_text::markdown;

/// Streams `Debug` output directly into a hasher.
pub struct DebugDigest<'a, H>(&'a mut H);
impl<H: Hasher> Write for DebugDigest<'_, H> {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0.write(text.as_bytes());
        Ok(())
    }
}

/// Change-detection key for a retained child transcript.
///
/// This previously used `format!("{batch:?}:{live:?}")`, which allocated a
/// copy of the whole child history on every render and then kept that copy as
/// the transcript's revision key. The same Debug bytes now stream into two
/// independent hashers: equal content still yields an equal key, while the
/// retained key is 32 hex characters and the temporary is never materialized.
/// Two hashers make an undetected content change practically impossible.
pub fn evidence_key(value: &impl Debug) -> String {
    use std::{fmt::Write as _, hash::Hasher as _};
    let mut first = DefaultHasher::new();
    let mut second = DefaultHasher::new();
    first.write(b"child-evidence:first");
    second.write(b"child-evidence:second");
    let _ = write!(DebugDigest(&mut first), "{value:?}");
    let _ = write!(DebugDigest(&mut second), "{value:?}");
    format!("{:016x}{:016x}", first.finish(), second.finish())
}

/// Canonical history plus live producer projections, as one content key.
pub fn history_evidence(batch: &HistoryBatch, live: &[ObservationStreamMessage]) -> String {
    evidence_key(&(batch, live))
}

/// Bounded producer messages used by the non-canonical fallback.
pub fn messages_evidence(messages: &[InspectionMessage]) -> String {
    evidence_key(&messages)
}

/// Render inputs derived once when an inspection is adopted.
///
/// The child conversation used to rebuild the live projection vector and the
/// whole-history content digest inside its render function, so every frame
/// re-cloned the live messages and re-hashed the entire history. Both are pure
/// functions of the adopted inspections, so they are computed here instead.
#[derive(Default)]
pub struct ChildEvidenceCache {
    /// Live producer projections for the observed inspection, in adoption order.
    pub live: Vec<ObservationStreamMessage>,
    /// Revision key for the canonical history plus those live projections; empty
    /// when neither source supplies a history batch.
    pub history_key: String,
    /// Canonical-only revision; token updates must not replay history.
    pub canonical_key: String,
    pub task_entry_id: Option<String>,
    /// The same live projections as bounded producer messages, used when the
    /// conversation renders without canonical history.
    pub messages: Vec<InspectionMessage>,
    /// Revision key includes the full live identities and commit receipts.
    pub messages_key: String,
    /// Revision key for the reply's own message list (no live stream).
    pub reply_messages_key: String,
    pub unrecovered_content_loss: bool,
}

impl ChildEvidenceCache {
    /// Derive canonical history and live projections from the observed inspection.
    pub fn derive(observed: Option<&ObservationInspection>) -> Self {
        let live = observed.map(live_projections).unwrap_or_default();
        let messages = observed.map(live_messages).unwrap_or_default();
        let batch = observed
            .and_then(|reply| reply.history.as_ref().zip(reply.reply.history.as_ref()))
            .map(|(batch, _)| batch);
        let task_entry_id = observed
            .and_then(|reply| reply.reply.stream.as_ref())
            .and_then(|stream| stream.task_entry_id.clone())
            .or_else(|| {
                observed
                    .and_then(|reply| reply.reply.history.as_ref())
                    .and_then(|history| history.task_entry_id.clone())
            });
        Self {
            unrecovered_content_loss: observed.is_some_and(has_unrecovered_content_loss),
            task_entry_id: task_entry_id.clone(),
            canonical_key: batch
                .map(|batch| evidence_key(&(batch, &task_entry_id)))
                .unwrap_or_default(),
            history_key: batch
                .map(|batch| history_evidence(batch, &live))
                .unwrap_or_default(),
            messages_key: evidence_key(&live),
            reply_messages_key: observed
                .map(|reply| messages_evidence(&reply.reply.messages))
                .unwrap_or_default(),
            live,
            messages,
        }
    }
}

/// Canonical record IDs alone reconcile temporary messages. Completion and the
/// advisory cursor do not prove a message has appeared in the adopted batch.
pub fn live_messages(inspection: &ObservationInspection) -> Vec<InspectionMessage> {
    live_projections(inspection)
        .iter()
        .filter(|message| {
            message.canonical_id.as_deref().is_none_or(|id| {
                !inspection.history.as_ref().is_some_and(|batch| {
                    batch
                        .entries
                        .iter()
                        .any(|entry| entry.meta.id.as_deref() == Some(id))
                })
            })
        })
        .map(|message| InspectionMessage {
            normalized: message.normalized.clone(),
            raw_message: message.raw_message.clone(),
            tool_event: message.tool_event.clone(),
            tool_call_id: message.tool_call_id.clone(),
            content: message.content.clone(),
            phase: Some(message.phase),
            role: message.role.clone(),
            kind: message.kind,
            text: message.text.clone(),
            name: message.name.clone(),
            is_error: Some(message.is_error),
        })
        .collect()
}

pub fn live_projections(inspection: &ObservationInspection) -> Vec<ObservationStreamMessage> {
    if inspection.reply.evidence_producer() == InspectProducer::Plugin {
        return vec![];
    }
    let Some(stream) = &inspection.reply.stream else {
        return vec![];
    };
    // Keep commit receipts through adoption so the shared renderer can preserve
    // disclosure identity. It suppresses rows whose actual record is in history.
    // Delegated tasks are real user messages too. Keep them in the stream;
    // inspector prompt visibility is a separate presentation policy.
    stream.messages.clone()
}

/// A native history read can win the race with the producer's commit adapter.
/// Keep the last coherent batch until a newer capture receipt supplies record
/// identities. Never infer a join from content, completion, or the cursor.
pub fn coherent_inspection(
    previous: Option<&ObservationInspection>,
    incoming: &ObservationInspection,
) -> ObservationInspection {
    let mut result = incoming.clone();
    let Some(stream) = &incoming.reply.stream else {
        return result;
    };
    let same_session = incoming
        .reply
        .history
        .as_ref()
        .and_then(|h| h.session_id.as_deref())
        == Some(stream.session_id.as_str());
    let previous = previous.filter(|p| {
        p.reply.target == incoming.reply.target
            && p.reply
                .stream
                .as_ref()
                .is_some_and(|old| old.session_id == stream.session_id)
    });
    let uncommitted = stream.messages.iter().any(|m| m.canonical_id.is_none());
    let known: HashSet<_> = stream
        .messages
        .iter()
        .filter_map(|m| m.canonical_id.as_deref())
        .collect();
    let adopted = active_history_ids(previous.and_then(|p| p.history.as_ref()));
    let incoming_ids = active_history_ids(incoming.history.as_ref());
    let unidentified_new_record = incoming
        .history
        .as_ref()
        .into_iter()
        .flat_map(|batch| batch.entries.iter())
        .filter(|entry| {
            entry
                .meta
                .id
                .as_deref()
                .is_some_and(|id| incoming_ids.contains(id))
        })
        .filter(|entry| entry.meta.raw.value()["type"] == "message")
        .filter_map(|entry| entry.meta.id.as_deref())
        .any(|id| !adopted.contains(id) && !known.contains(id));
    if !same_session || (uncommitted && unidentified_new_record) {
        result.history = previous.and_then(|p| p.history.clone());
    }
    result
}

/// Loss is a property of unrepresented evidence, not a historical sticky flag.
/// Only the adopted batch's real IDs (never the advisory cursor) recover it.
pub fn has_unrecovered_content_loss(inspection: &ObservationInspection) -> bool {
    let Some(loss) = inspection
        .reply
        .stream
        .as_ref()
        .and_then(|s| s.content_loss.as_ref())
    else {
        return false;
    };
    if loss.unidentified {
        return true;
    }
    let adopted = active_history_ids(inspection.history.as_ref());
    loss.canonical_ids
        .iter()
        .any(|id| !adopted.contains(id.as_str()))
}

pub fn active_history_ids(batch: Option<&HistoryBatch>) -> HashSet<&str> {
    let mut adopted = HashSet::new();
    if let Some(batch) = batch {
        let by_id: HashMap<_, _> = batch
            .entries
            .iter()
            .filter_map(|entry| entry.meta.id.as_deref().map(|id| (id, entry)))
            .collect();
        let mut next = batch.leaf_id.as_deref();
        while let Some(id) = next {
            let Some(entry) = by_id.get(id) else {
                break;
            };
            if !adopted.insert(id) {
                break;
            }
            next = entry.meta.parent_id.as_deref();
        }
    }
    adopted
}

/// What a produced child reading actually contains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildReadingKind {
    /// Verified canonical ancestry, plus the producer's live tail when present.
    Canonical,
    /// No canonical history was supplied; only the capture's typed live tail.
    LiveOnly,
}

/// Why the canonical child conversation cannot be read from an inspection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChildReadingGap {
    /// A plugin reply carried a preview only: no canonical history and no typed
    /// live stream. Its preview text is status metadata, never a conversation.
    Uncaptured,
    /// A capture reply supplied neither canonical history nor a typed live stream.
    HistoryAbsent,
    /// The hydrated history has no usable active ancestry (duplicate IDs, cycle).
    AncestryRejected(String),
}

/// One replay of a child's canonical ancestry plus its producer live tail.
///
/// History effects are discarded: the child conversation is read-only evidence.
/// `canonical` and `live` stay separate identities, so a token-only live update
/// never replays history while a replaced source changes the replay identity and
/// is never adopted as the same reading.
#[derive(Default)]
pub struct ChildConversation {
    state: ConversationState,
    /// Ancestry activities before any live execution is applied.
    canonical_activities: BTreeMap<String, ActivityItem>,
    canonical: String,
    live: String,
    tail: Vec<ObservationStreamMessage>,
    ancestry: usize,
    kind: Option<ChildReadingKind>,
    gap: Option<ChildReadingGap>,
    /// Evidence presence/class last decided; a changed class re-decides the
    /// availability label without replaying an unchanged canonical history.
    evidence: Evidence,
    replayed: bool,
}

/// Presence and class of the evidence an inspection supplied. A typed stream can
/// appear or disappear with an identical projection digest, so this identity is
/// part of the availability decision and not of the canonical content digest.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Evidence {
    history: bool,
    stream: bool,
    captured: bool,
}

impl Evidence {
    fn of(inspection: &ObservationInspection) -> Self {
        Self {
            history: inspection.history.is_some(),
            stream: inspection.reply.stream.is_some(),
            captured: inspection.reply.evidence_producer() == InspectProducer::Capture,
        }
    }
}

impl ChildConversation {
    /// Refresh the retained reading. Replays only committed ancestry, and only
    /// when that identity changes. A plugin reply becomes a conversation only
    /// through the canonical history the history owner already verified; its
    /// preview, live frames and final output never do. A rejected ancestry is
    /// reported instead of narrating a bounded prefix as the whole child.
    /// Returns whether the canonical replay was replaced.
    pub fn update(&mut self, inspection: &ObservationInspection) -> bool {
        let cache = ChildEvidenceCache::derive(Some(inspection));
        // The replay identity covers the typed Backend batch whenever one exists,
        // including a batch hydrated after the producer reply was assembled (the
        // reply's inline history may be absent).
        let canonical = if !cache.canonical_key.is_empty() {
            cache.canonical_key.clone()
        } else if let Some(batch) = inspection.history.as_ref() {
            evidence_key(&(batch, &cache.task_entry_id))
        } else {
            cache.messages_key.clone()
        };
        self.live = if cache.history_key.is_empty() {
            cache.messages_key
        } else {
            cache.history_key
        };
        let evidence = Evidence::of(inspection);
        let replaced = self.canonical != canonical || !self.replayed;
        let labels = replaced || self.evidence != evidence;
        self.canonical = canonical;
        self.evidence = evidence;
        if replaced {
            self.replayed = true;
            self.state = ConversationState::default();
            self.ancestry = 0;
            self.kind = None;
            self.gap = None;
            // `live_projections` already refuses plugin live frames, so the only
            // plugin evidence admitted below is the verified canonical batch.
            if let Some(batch) = inspection.history.as_ref() {
                match batch.child_ancestry() {
                    Ok(selected) => {
                        self.ancestry = selected.entries.len();
                        self.kind = Some(ChildReadingKind::Canonical);
                        let _ = self
                            .state
                            .apply_history_batch(selected, HistoryApplyMode::Full);
                    }
                    Err(error) => self.gap = Some(ChildReadingGap::AncestryRejected(error)),
                }
            }
            self.canonical_activities = self.state.activities.clone();
        }
        if labels && inspection.history.is_none() {
            // Availability without canonical history: classify the absent/empty
            // stream and the producer preview independently of the projection.
            self.kind = None;
            self.gap = None;
            if evidence.stream && evidence.captured {
                self.kind = Some(ChildReadingKind::LiveOnly);
            } else if !evidence.captured {
                self.gap = Some(ChildReadingGap::Uncaptured);
            } else {
                self.gap = Some(ChildReadingGap::HistoryAbsent);
            }
        }
        // Only live execution is re-applied here; the ancestry replay is reused.
        self.state.activities.clone_from(&self.canonical_activities);
        self.tail = if self.gap.is_none() {
            tail_projections(&mut self.state, inspection)
        } else {
            Vec::new()
        };
        labels
    }

    pub fn state(&self) -> &ConversationState {
        &self.state
    }

    /// Identity of the replayed canonical ancestry (history plus task entry).
    pub fn canonical(&self) -> &str {
        &self.canonical
    }

    /// Identity of the canonical rows plus producer live projections.
    pub fn live(&self) -> &str {
        &self.live
    }

    /// Producer projections that belong after the canonical rows, in order.
    pub fn tail(&self) -> &[ObservationStreamMessage] {
        &self.tail
    }

    /// Active ancestry entries replayed in source order; zero when unavailable.
    pub fn ancestry(&self) -> usize {
        self.ancestry
    }

    /// What the produced reading contains; `None` when nothing is readable.
    pub fn kind(&self) -> Option<ChildReadingKind> {
        self.kind
    }

    /// `None` when the canonical reading was produced.
    pub fn gap(&self) -> Option<&ChildReadingGap> {
        self.gap.as_ref()
    }
}

fn parse_role(role: &str) -> MessageRole {
    match role {
        "user" => MessageRole::User,
        "assistant" => MessageRole::Assistant,
        "toolResult" | "tool" => MessageRole::ToolResult,
        "system" => MessageRole::System,
        "bashExecution" => MessageRole::BashExecution,
        "branchSummary" => MessageRole::BranchSummary,
        "compactionSummary" => MessageRole::CompactionSummary,
        other => MessageRole::Custom(other.to_owned()),
    }
}

fn parse_content_block(value: &Value) -> ContentBlock {
    match value.get("type").and_then(Value::as_str) {
        Some("text") => ContentBlock::Text(
            value
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ),
        Some("thinking") => ContentBlock::Thinking(
            value
                .get("thinking")
                .or_else(|| value.get("text"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ),
        Some("toolCall") => ContentBlock::ToolCall {
            id: value
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            name: value
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            arguments: value
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| Value::Object(serde_json::Map::new()))
                .into(),
            argument_buffer: String::new(),
        },
        Some("image") => ContentBlock::Image {
            mime_type: value
                .get("mimeType")
                .or_else(|| value.get("mime_type"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            data: value.get("data").and_then(Value::as_str).map(str::to_owned),
        },
        _ => ContentBlock::Unknown(HistoryRaw::from(value.clone())),
    }
}

fn parse_content_blocks(value: &Value) -> Vec<ContentBlock> {
    match value {
        Value::String(text) => {
            if text.is_empty() {
                Vec::new()
            } else {
                vec![ContentBlock::Text(text.clone())]
            }
        }
        Value::Array(items) => items.iter().map(parse_content_block).collect(),
        _ => Vec::new(),
    }
}

/// Resolves adapter-normalized child message evidence or reconstructs it
/// losslessly from wire fields after IPC deserialization strips `normalized`.
pub(crate) fn resolve_stream_evidence(
    projection: &ObservationStreamMessage,
) -> Cow<'_, ChildMessageEvidence> {
    if let Some(evidence) = projection.normalized.as_deref() {
        return Cow::Borrowed(evidence);
    }

    let message = if let Some(raw) = &projection.raw_message {
        let role = raw
            .get("role")
            .and_then(Value::as_str)
            .map(parse_role)
            .unwrap_or_else(|| parse_role(&projection.role));
        let blocks = raw
            .get("content")
            .map(parse_content_blocks)
            .filter(|blocks| !blocks.is_empty())
            .or_else(|| {
                raw.get("summary")
                    .and_then(Value::as_str)
                    .map(|s| vec![ContentBlock::Text(s.to_owned())])
            })
            .unwrap_or_else(|| {
                projection
                    .content
                    .as_ref()
                    .map(|items| items.iter().map(parse_content_block).collect())
                    .unwrap_or_else(|| {
                        if projection.text.is_empty() {
                            Vec::new()
                        } else {
                            vec![ContentBlock::Text(projection.text.clone())]
                        }
                    })
            });
        let mut msg = NormalizedMessage::new(role, blocks, raw.clone());
        if msg.role == MessageRole::System
            || raw.get("display").and_then(Value::as_bool) == Some(false)
        {
            msg.visibility = MessageVisibility::Hidden;
        }
        msg.reported_at = raw
            .get("timestamp")
            .and_then(Value::as_u64)
            .map(MessageTimestamp::from_millis);
        msg.reported_duration = raw
            .get("durationMs")
            .and_then(Value::as_u64)
            .and_then(|ms| {
                let elapsed = Duration::from_millis(ms);
                match msg.role {
                    MessageRole::ToolResult => Some(MessageDuration::ToolExecution(elapsed)),
                    MessageRole::Assistant => Some(MessageDuration::Response(elapsed)),
                    _ => None,
                }
            });
        msg.tool_call_id = raw
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| projection.tool_call_id.clone());
        msg.tool_name = raw
            .get("toolName")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| projection.name.clone());
        msg.is_error = raw
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(projection.is_error);
        msg.stop_reason = raw
            .get("stopReason")
            .and_then(Value::as_str)
            .map(str::to_owned);
        msg.error_message = raw
            .get("errorMessage")
            .and_then(Value::as_str)
            .map(str::to_owned);
        msg.state = match msg.role {
            MessageRole::ToolResult => Some(if msg.is_error {
                ActivityState::Failed
            } else {
                ActivityState::Succeeded
            }),
            MessageRole::Assistant => match msg.stop_reason.as_deref() {
                Some("error") => Some(ActivityState::Failed),
                Some("aborted") => Some(ActivityState::Cancelled),
                _ if msg
                    .error_message
                    .as_deref()
                    .is_some_and(|e| !e.trim().is_empty()) =>
                {
                    Some(ActivityState::Failed)
                }
                _ => None,
            },
            _ => None,
        };
        msg
    } else if let Some(event) = &projection.tool_event {
        let field = if event.get("type").and_then(Value::as_str) == Some("tool_execution_update") {
            "partialResult"
        } else {
            "result"
        };
        let payload = event.get(field);
        let blocks = payload
            .and_then(|p| p.get("content"))
            .map(parse_content_blocks)
            .filter(|blocks| !blocks.is_empty())
            .unwrap_or_else(|| {
                if projection.text.is_empty() {
                    Vec::new()
                } else {
                    vec![ContentBlock::Text(projection.text.clone())]
                }
            });
        let mut raw = payload
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let tool_call_id = event
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| projection.tool_call_id.clone());
        let tool_name = event
            .get("toolName")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| projection.name.clone());
        let is_error = event
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(projection.is_error);
        let duration_ms = event.get("durationMs").and_then(Value::as_u64);
        raw.insert("role".into(), json!("toolResult"));
        raw.remove("durationMs");
        if let Some(ms) = duration_ms {
            raw.insert("durationMs".into(), json!(ms));
        }
        if let Some(id) = &tool_call_id {
            raw.insert("toolCallId".into(), json!(id));
        }
        if let Some(name) = &tool_name {
            raw.insert("toolName".into(), json!(name));
        }
        raw.insert("isError".into(), json!(is_error));
        let mut msg = NormalizedMessage::new(MessageRole::ToolResult, blocks, Value::Object(raw));
        msg.tool_call_id = tool_call_id;
        msg.tool_name = tool_name;
        msg.is_error = is_error;
        msg.reported_duration =
            duration_ms.map(|ms| MessageDuration::ToolExecution(Duration::from_millis(ms)));
        msg.state = (event.get("type").and_then(Value::as_str) == Some("tool_execution_end"))
            .then_some(if is_error {
                ActivityState::Failed
            } else {
                ActivityState::Succeeded
            });
        msg
    } else {
        let blocks = projection
            .content
            .as_ref()
            .map(|items| items.iter().map(parse_content_block).collect::<Vec<_>>())
            .unwrap_or_else(|| {
                if projection.kind == InspectionMessageKind::ToolCall {
                    let id = projection
                        .tool_call_id
                        .clone()
                        .unwrap_or_else(|| projection.key.clone());
                    let name = projection.name.clone().unwrap_or_else(|| "tool".into());
                    let arguments = serde_json::from_str::<Value>(&projection.text)
                        .unwrap_or_else(|_| Value::String(projection.text.clone()));
                    vec![ContentBlock::ToolCall {
                        id,
                        name,
                        arguments: arguments.into(),
                        argument_buffer: String::new(),
                    }]
                } else if projection.text.is_empty() {
                    Vec::new()
                } else {
                    vec![ContentBlock::Text(projection.text.clone())]
                }
            });
        let mut msg = NormalizedMessage::new(parse_role(&projection.role), blocks, Value::Null);
        msg.tool_call_id = projection.tool_call_id.clone();
        msg.tool_name = projection.name.clone();
        msg.is_error = projection.is_error;
        if projection.kind == InspectionMessageKind::ToolResult
            && projection.phase == ObservationStreamPhase::Complete
        {
            msg.state = Some(if projection.is_error {
                ActivityState::Failed
            } else {
                ActivityState::Succeeded
            });
        }
        msg
    };

    let mut execution = Vec::new();
    let mut append_message = true;
    if let Some(event) = &projection.tool_event {
        let event_type = event.get("type").and_then(Value::as_str);
        let tool_call_id = event
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| projection.tool_call_id.clone())
            .unwrap_or_default();
        let tool_name = event
            .get("toolName")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| projection.name.clone())
            .unwrap_or_default();
        let is_error = event
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(projection.is_error);
        let execution_duration = event
            .get("durationMs")
            .and_then(Value::as_u64)
            .map(Duration::from_millis);
        match event_type {
            Some("tool_execution_start") if !tool_call_id.is_empty() => {
                execution.push(SessionEvent::ToolStart {
                    tool_call_id,
                    tool_name,
                    args: event.get("args").cloned().unwrap_or(Value::Null),
                });
                append_message = false;
            }
            Some("tool_execution_update") if !tool_call_id.is_empty() => {
                execution.push(SessionEvent::ToolUpdate {
                    tool_call_id,
                    tool_name,
                    partial_result: event
                        .get("partialResult")
                        .cloned()
                        .unwrap_or_else(|| json!({"content": []})),
                });
                append_message = false;
            }
            Some("tool_execution_end") if !tool_call_id.is_empty() => {
                execution.push(SessionEvent::ToolEnd {
                    state: if is_error {
                        ActivityState::Failed
                    } else {
                        ActivityState::Succeeded
                    },
                    tool_call_id,
                    tool_name,
                    result: event
                        .get("result")
                        .cloned()
                        .unwrap_or_else(|| json!({"content": []})),
                    is_error,
                    execution_duration,
                    projection: None,
                });
                append_message = true;
            }
            _ => {}
        }
    } else {
        for block in &message.blocks {
            if let ContentBlock::ToolCall {
                id,
                name,
                arguments,
                ..
            } = block
                && !id.is_empty()
            {
                execution.push(SessionEvent::ToolStart {
                    tool_call_id: id.clone(),
                    tool_name: name.clone(),
                    args: arguments.value().into_owned(),
                });
            }
        }
        if projection.kind == InspectionMessageKind::ToolResult
            && let Some(id) = projection.tool_call_id.as_ref().filter(|s| !s.is_empty())
        {
            let name = projection.name.clone().unwrap_or_default();
            if projection.phase == ObservationStreamPhase::Streaming {
                execution.push(SessionEvent::ToolUpdate {
                    tool_call_id: id.clone(),
                    tool_name: name,
                    partial_result: json!({"content": [{"type": "text", "text": projection.text}]}),
                });
                append_message = false;
            } else {
                execution.push(SessionEvent::ToolEnd {
                    state: if projection.is_error {
                        ActivityState::Failed
                    } else {
                        ActivityState::Succeeded
                    },
                    tool_call_id: id.clone(),
                    tool_name: name,
                    result: json!({"content": [{"type": "text", "text": projection.text}]}),
                    is_error: projection.is_error,
                    execution_duration: None,
                    projection: None,
                });
                append_message = true;
            }
        }
    }

    Cow::Owned(ChildMessageEvidence {
        message,
        execution,
        append_message,
    })
}

/// Keep the producer's live tail that the replayed canonical rows do not already
/// represent. Live tool output may still settle a history-owned invocation, so
/// only adapter-normalized execution is applied, never a fabricated message.
fn tail_projections(
    state: &mut ConversationState,
    inspection: &ObservationInspection,
) -> Vec<ObservationStreamMessage> {
    let committed: HashSet<String> = state
        .history_entries
        .iter()
        .filter_map(|entry| entry.id.clone())
        .collect();
    let represented: HashSet<String> = state
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => {
                message.source_entry_id.clone()
            }
            TimelineItem::Compaction(item) => item
                .summary
                .as_ref()
                .and_then(|message| message.source_entry_id.clone()),
            _ => None,
        })
        .collect();
    let mut tail = Vec::new();
    for projection in live_projections(inspection) {
        let evidence = resolve_stream_evidence(&projection);
        let recorded = projection
            .canonical_id
            .as_deref()
            .filter(|id| committed.contains(*id));
        if let Some(id) = recorded
            && !represented.contains(id)
        {
            // A hidden or context-only committed entry must not reappear through
            // the observer's compatibility projection.
            continue;
        }
        if recorded.is_none() {
            apply_execution(state, evidence.as_ref());
            if !evidence.append_message {
                continue;
            }
        }
        tail.push(projection);
    }
    tail
}

/// Admit one exact tool ID/name from the replayed history so a live update can
/// settle it. History may own the invocation while only its output is live.
fn apply_execution(conversation: &mut ConversationState, evidence: &ChildMessageEvidence) {
    use morino_domain::session::{event::SessionEvent, message::ContentBlock};
    for event in &evidence.execution {
        if let SessionEvent::ToolUpdate {
            tool_call_id: id,
            tool_name: expected,
            ..
        }
        | SessionEvent::ToolEnd {
            tool_call_id: id,
            tool_name: expected,
            ..
        }
        | SessionEvent::ToolPresentationUpdated {
            tool_call_id: id,
            tool_name: expected,
            ..
        }
        | SessionEvent::ToolOutputUpdated {
            tool_call_id: id,
            tool_name: expected,
            ..
        } = event
            && !conversation.activities.contains_key(id)
        {
            let mut calls = conversation
                .timeline
                .iter()
                .filter_map(|item| match item {
                    TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => {
                        Some(message)
                    }
                    _ => None,
                })
                .flat_map(|message| {
                    message.blocks.iter().filter_map(move |block| match block {
                        ContentBlock::ToolCall {
                            id: actual,
                            name,
                            arguments,
                            ..
                        } if actual == id => Some((
                            name.clone(),
                            arguments.clone(),
                            message.tool_presentations.get(id).cloned(),
                        )),
                        _ => None,
                    })
                });
            let call = calls
                .next()
                .filter(|(name, _, _)| name == expected && calls.next().is_none());
            if let Some((name, args, presentation)) = call {
                conversation.apply(SessionEvent::ToolStart {
                    tool_call_id: id.clone(),
                    tool_name: name.clone(),
                    args: args.value().into_owned(),
                });
                if let Some(presentation) = presentation {
                    conversation.apply(SessionEvent::ToolPresentationUpdated {
                        tool_call_id: id.clone(),
                        tool_name: name,
                        presentation,
                    });
                }
            }
        }
        conversation.apply(event.clone());
    }
}

#[cfg(test)]
mod tests {
    use morino_domain::session::subagents::observation::ObservationInspectReply;
    use serde_json::json;

    use super::*;

    #[test]
    fn pinned_attempt_ignores_successor_records_during_live_handoff() {
        let inspection = ObservationInspection {
            reply: serde_json::from_value(json!({
                "kind":"morino.subagents.inspect-reply","version":1,"requestId":"request","revision":1,
                "target":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node","epoch":"epoch"},
                "fields":{"task":"absent","transcript":"available","output":"absent"},
                "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
                "history":{"version":1,"sessionId":"child","executionLeafId":"A","entries":[],"leafId":null,
                    "truncated":{"earlier":true,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}},
                "stream":{"attempt":"attempt","sequence":1,"sessionId":"child","messages":[
                    {"key":"one","role":"assistant","kind":"text","text":"A","phase":"complete","canonicalId":"A"},
                    {"key":"two","role":"toolResult","kind":"toolResult","text":"progress","phase":"streaming"}]}
            })).unwrap(),
            history: Some(morino_pi::history::entry::decode_history_batch(json!({"leafId":"A","entries":[
                {"type":"message","id":"A","parentId":null,"message":{"role":"assistant","content":"A"}},
                {"type":"message","id":"B","parentId":"A","message":{"role":"user","content":"resume"}}
            ]}))), source: String::new(),
        };
        assert!(coherent_inspection(None, &inspection).history.is_some());
    }

    #[test]
    fn content_loss_recovers_only_from_adopted_active_ancestry() {
        let mut inspection = ObservationInspection {
            reply: serde_json::from_value(json!({
                "kind":"morino.subagents.inspect-reply","version":1,"requestId":"request","revision":1,
                "target":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node","epoch":"epoch"},
                "fields":{"task":"absent","transcript":"available","output":"absent"},
                "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
                "stream":{"attempt":"attempt","sequence":1,"sessionId":"child","committedThrough":"lost",
                    "contentLoss":{"canonicalIds":["lost"],"unidentified":false},"messages":[]}
            })).unwrap(), history: None, source: String::new(),
        };
        assert!(ChildEvidenceCache::derive(Some(&inspection)).unrecovered_content_loss);
        let entries = json!([
            {"type":"message","id":"lost","parentId":null,"message":{"role":"assistant","content":"same"}},
            {"type":"message","id":"other","parentId":null,"message":{"role":"assistant","content":"same"}}
        ]);
        inspection.history = Some(morino_pi::history::entry::decode_history_batch(
            json!({"entries":entries,"leafId":"other"}),
        ));
        assert!(
            has_unrecovered_content_loss(&inspection),
            "equal text and abandoned branches do not recover loss"
        );
        inspection.history.as_mut().unwrap().leaf_id = Some("lost".into());
        assert!(!ChildEvidenceCache::derive(Some(&inspection)).unrecovered_content_loss);
        inspection
            .reply
            .stream
            .as_mut()
            .unwrap()
            .content_loss
            .as_mut()
            .unwrap()
            .unidentified = true;
        assert!(
            has_unrecovered_content_loss(&inspection),
            "unknown loss cannot be cleared by a cursor or terminal state"
        );
    }

    #[test]
    fn live_only_revision_includes_message_identity_and_commit_receipts() {
        let mut reply: ObservationInspectReply = serde_json::from_value(json!({
            "kind":"morino.subagents.inspect-reply","version":1,"requestId":"request","revision":1,
            "target":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node","epoch":"epoch"},
            "fields":{"task":"absent","transcript":"available","output":"absent"},
            "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
            "stream":{"attempt":"attempt","sequence":1,"sessionId":"child","messages":[
                {"key":"first","role":"assistant","kind":"text","text":"same","phase":"complete"}
            ]}
        })).unwrap();
        let key = |reply: &ObservationInspectReply| {
            ChildEvidenceCache::derive(Some(&ObservationInspection {
                history: None,
                source: String::new(),
                reply: reply.clone(),
            }))
            .messages_key
        };
        let first = key(&reply);
        reply.stream.as_mut().unwrap().messages[0].key = "second".into();
        let second = key(&reply);
        assert_ne!(first, second);
        reply.stream.as_mut().unwrap().messages[0].canonical_id = Some("record".into());
        assert_ne!(second, key(&reply));
    }
}
