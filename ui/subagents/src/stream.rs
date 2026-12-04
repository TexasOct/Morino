//! Read-only child conversation rendering, without a SessionResource or submit path.
// Removed with the GPUI renderer (2026-11-09): the canonical child-transcript
// view module is kept as reference source (`stream/canonical.rs`), not compiled.

use octarium_domain::session::subagents::{
    InspectionMessage,
    observation::{InspectProducer, ObservationInspection},
};
// ---- markdown view helper (removed with the GPUI renderer, 2026-11-09) ----
// use octarium_ui_text::markdown;

/// Streams `Debug` output directly into a hasher.
pub struct DebugDigest<'a, H>(&'a mut H);
impl<H: std::hash::Hasher> std::fmt::Write for DebugDigest<'_, H> {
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
pub fn evidence_key(value: &impl std::fmt::Debug) -> String {
    use std::{fmt::Write as _, hash::Hasher as _};
    let mut first = std::collections::hash_map::DefaultHasher::new();
    let mut second = std::collections::hash_map::DefaultHasher::new();
    first.write(b"child-evidence:first");
    second.write(b"child-evidence:second");
    let _ = write!(DebugDigest(&mut first), "{value:?}");
    let _ = write!(DebugDigest(&mut second), "{value:?}");
    format!("{:016x}{:016x}", first.finish(), second.finish())
}

/// Canonical history plus live producer projections, as one content key.
pub fn history_evidence(
    batch: &octarium_domain::session::history::HistoryBatch,
    live: &[octarium_domain::session::subagents::observation::ObservationStreamMessage],
) -> String {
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
    pub live: Vec<octarium_domain::session::subagents::observation::ObservationStreamMessage>,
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

pub fn live_projections(
    inspection: &ObservationInspection,
) -> Vec<octarium_domain::session::subagents::observation::ObservationStreamMessage> {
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
    let known: std::collections::HashSet<_> = stream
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

pub fn active_history_ids(
    batch: Option<&octarium_domain::session::history::HistoryBatch>,
) -> std::collections::HashSet<&str> {
    let mut adopted = std::collections::HashSet::new();
    if let Some(batch) = batch {
        let by_id: std::collections::HashMap<_, _> = batch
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
    state: octarium_domain::session::projection::ConversationState,
    /// Ancestry activities before any live execution is applied.
    canonical_activities:
        std::collections::BTreeMap<String, octarium_domain::session::activity::ActivityItem>,
    canonical: String,
    live: String,
    tail: Vec<octarium_domain::session::subagents::observation::ObservationStreamMessage>,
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
            self.state = octarium_domain::session::projection::ConversationState::default();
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
                            .apply_history_batch(selected, octarium_domain::HistoryApplyMode::Full);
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

    pub fn state(&self) -> &octarium_domain::session::projection::ConversationState {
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
    pub fn tail(
        &self,
    ) -> &[octarium_domain::session::subagents::observation::ObservationStreamMessage] {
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

/// Keep the producer's live tail that the replayed canonical rows do not already
/// represent. Live tool output may still settle a history-owned invocation, so
/// only adapter-normalized execution is applied, never a fabricated message.
fn tail_projections(
    state: &mut octarium_domain::session::projection::ConversationState,
    inspection: &ObservationInspection,
) -> Vec<octarium_domain::session::subagents::observation::ObservationStreamMessage> {
    use octarium_domain::TimelineItem;
    let committed: std::collections::HashSet<String> = state
        .history_entries
        .iter()
        .filter_map(|entry| entry.id.clone())
        .collect();
    let represented: std::collections::HashSet<String> = state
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
        let Some(evidence) = &projection.normalized else {
            continue;
        };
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
            apply_execution(state, evidence);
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
fn apply_execution(
    conversation: &mut octarium_domain::session::projection::ConversationState,
    evidence: &octarium_domain::session::subagents::ChildMessageEvidence,
) {
    use octarium_domain::session::{event::SessionEvent, message::ContentBlock};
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
                    octarium_domain::TimelineItem::Message(message)
                    | octarium_domain::TimelineItem::HistoryMessage(message) => Some(message),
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
mod live_revision_tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn pinned_attempt_ignores_successor_records_during_live_handoff() {
        let inspection = ObservationInspection {
            reply: serde_json::from_value(json!({
                "kind":"octarium.subagents.inspect-reply","version":1,"requestId":"request","revision":1,
                "target":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node","epoch":"epoch"},
                "fields":{"task":"absent","transcript":"available","output":"absent"},
                "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
                "history":{"version":1,"sessionId":"child","executionLeafId":"A","entries":[],"leafId":null,
                    "truncated":{"earlier":true,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}},
                "stream":{"attempt":"attempt","sequence":1,"sessionId":"child","messages":[
                    {"key":"one","role":"assistant","kind":"text","text":"A","phase":"complete","canonicalId":"A"},
                    {"key":"two","role":"toolResult","kind":"toolResult","text":"progress","phase":"streaming"}]}
            })).unwrap(),
            history: Some(octarium_pi::history::entry::decode_history_batch(json!({"leafId":"A","entries":[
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
                "kind":"octarium.subagents.inspect-reply","version":1,"requestId":"request","revision":1,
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
        inspection.history = Some(octarium_pi::history::entry::decode_history_batch(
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
        let mut reply: octarium_domain::session::subagents::observation::ObservationInspectReply = serde_json::from_value(json!({
            "kind":"octarium.subagents.inspect-reply","version":1,"requestId":"request","revision":1,
            "target":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node","epoch":"epoch"},
            "fields":{"task":"absent","transcript":"available","output":"absent"},
            "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
            "stream":{"attempt":"attempt","sequence":1,"sessionId":"child","messages":[
                {"key":"first","role":"assistant","kind":"text","text":"same","phase":"complete"}
            ]}
        })).unwrap();
        let key =
            |reply: &octarium_domain::session::subagents::observation::ObservationInspectReply| {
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
