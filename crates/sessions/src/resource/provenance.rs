//! Transient presentation invalidation and verified stream completion locations.
use std::collections::BTreeMap;

use morino_domain::{
    TimelineItem,
    session::{
        message::{ContentBlock, MessageRole, NormalizedMessage},
        provenance::{BlockIdentity, CompletionHandoff, StreamEpoch, TranscriptSnapshot},
    },
};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use morino_domain::{
        DiagnosticOrigin, RuntimeState, SessionId, SessionSummary, TimelineItem,
        session::{
            event::SessionEvent,
            message::{
                ContentBlock, MessageDelta, MessageRole, MessageVisibility, NormalizedMessage,
            },
            provenance::BlockIdentity,
        },
    };
    use morino_pi::{
        process::{RuntimeEvent, RuntimeEventKind},
        protocol::{DecodedRecord, PiEvent},
    };
    use serde_json::json;

    use super::super::TranscriptRevision;
    use crate::resource::{EventRejection, RoutedEvent, SessionResource};

    fn resource() -> SessionResource {
        let mut r = SessionResource::new(SessionSummary {
            id: SessionId::new("provenance"),
            session_file: None,
            workspace_root: "/workspace".into(),
            name: None,
            first_message: None,
            name_display: None,
            last_activity: 0,
            runtime_state: RuntimeState::Idle,
            unread_activity: false,
        });
        r.attach_runtime(1).unwrap();
        r
    }

    // #[test]
    // fn live_titles_follow_sdk_fixtures_and_metadata_preserves_provenance() {
    //     let fixtures: serde_json::Value = serde_json::from_str(include_str!(concat!(
    //         env!("CARGO_MANIFEST_DIR"),
    //         "/../pi/tests/fixtures/pi-session-titles.json"
    //     )))
    //     .unwrap();
    //     for fixture in fixtures.as_array().unwrap() {
    //         let mut r = resource();
    //         for raw in fixture["messages"].as_array().unwrap() {
    //             let message = morino_pi::protocol::normalize_message(raw.clone());
    //             r.apply_session_event(
    //                 (PiEvent::MessageStart {
    //                     message: message.clone(),
    //                 })
    //                 .into(),
    //             );
    //             r.apply_session_event((PiEvent::MessageEnd { message }).into());
    //         }
    //         let sources = r.transcript_revision().sources;
    //         let stream = r.transcript_revision().stream;
    //         let timeline = r.conversation().timeline.clone();
    //         let runtime = r.runtime_state().clone();
    //         r.drafts_mut().prompt = "draft".into();
    //         for name in fixture["names"].as_array().into_iter().flatten() {
    //             let record = morino_pi::protocol::decode_record(if name.is_null() {
    //                 json!({"type":"session_info_changed"})
    //             } else {
    //                 json!({"type":"session_info_changed","name":name})
    //             });
    //             assert!(matches!(
    //                 r.route_runtime_event(
    //                     (RuntimeEvent {
    //                         observation: morino_agent_protocol::AgentObservation::synthetic(),
    //                         session_id: r.session_id().clone(),
    //                         generation: 1,
    //                         kind: RuntimeEventKind::Record(record)
    //                     })
    //                     .into()
    //                 ),
    //                 RoutedEvent::Applied
    //             ));
    //         }
    //         assert_eq!(
    //             r.summary().display_name_or("(no messages)"),
    //             fixture["display"].as_str().unwrap_or("(no messages)"),
    //             "{}",
    //             fixture["id"]
    //         );
    //         assert_eq!(r.transcript_revision().sources, sources);
    //         assert_eq!(r.transcript_revision().stream, stream);
    //         assert_eq!(r.conversation().timeline, timeline);
    //         assert_eq!(r.runtime_state(), &runtime);
    //         assert_eq!(r.drafts().prompt, "draft");
    //         assert_eq!(r.summary().name.as_deref(), fixture["name"].as_str());
    //         assert!(!r.summary().unread_activity);
    //     }
    // }

    #[test]
    fn stale_and_foreign_name_events_cannot_mutate_metadata() {
        let mut r = resource();
        r.set_observed_name(Some("Saved".into()));
        for (session_id, generation) in
            [(SessionId::new("foreign"), 1), (r.session_id().clone(), 2)]
        {
            assert!(matches!(
                r.route_runtime_event(
                    (RuntimeEvent {
                        observation: morino_agent_protocol::AgentObservation::synthetic(),
                        session_id,
                        generation,
                        kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(
                            PiEvent::SessionInfoChanged { name: None }
                        )))
                    })
                    .into()
                ),
                RoutedEvent::Rejected(_)
            ));
            assert_eq!(r.summary().name.as_deref(), Some("Saved"));
        }
    }
    fn message(role: MessageRole, blocks: Vec<ContentBlock>) -> NormalizedMessage {
        NormalizedMessage::new(role, blocks, json!({"role":"assistant"}))
    }
    fn update(r: &mut SessionResource, index: usize) {
        r.apply_session_event(
            (PiEvent::MessageUpdate {
                delta: MessageDelta::Text {
                    index,
                    delta: "text".into(),
                },
            })
            .into(),
        );
    }

    #[test]
    fn api_transcript_snapshot_preserves_sparse_production_completion_and_epoch() {
        let mut r = resource();
        update(&mut r, 3);
        let active = r.transcript_revision().snapshot();
        assert_eq!(active.active.as_ref().unwrap().generation, Some(1));
        r.apply_session_event(
            (PiEvent::MessageEnd {
                message: message(
                    MessageRole::Assistant,
                    vec![
                        ContentBlock::Text("zero".into()),
                        ContentBlock::Text("one".into()),
                        ContentBlock::Text("two".into()),
                        ContentBlock::Text("text".into()),
                    ],
                ),
            })
            .into(),
        );
        let completed = r.transcript_revision().snapshot();
        assert!(completed.active.is_none());
        assert_eq!(completed.completed.len(), 1);
        let handoff = &completed.completed[0];
        assert_eq!(handoff.stream.epoch, active.active.unwrap().epoch);
        assert_eq!(handoff.stream.generation, Some(1));
        assert_eq!(handoff.timeline_index, 0);
        assert_eq!(handoff.blocks.keys().copied().collect::<Vec<_>>(), vec![3]);
        assert_eq!(handoff.blocks[&3], BlockIdentity::Text);
        r.apply_session_event(
            (PiEvent::Diagnostic {
                message: "later diagnostic".into(),
                origin: DiagnosticOrigin::Unspecified,
            })
            .into(),
        );
        assert!(r.transcript_revision().sources > completed.sources);
        assert_eq!(completed.completed[0].blocks.len(), 1);
    }

    #[test]
    fn producer_identity_survives_slot_switches_but_never_crosses_messages() {
        let mut r = resource();
        let identified = |id: &str| {
            let mut message = message(
                MessageRole::Assistant,
                vec![ContentBlock::Thinking("same".into())],
            );
            message.producer_message_id = Some(id.into());
            message
        };
        let start = |r: &mut SessionResource, id| {
            r.apply_session_event(SessionEvent::MessageStart {
                message: identified(id),
            })
        };
        start(&mut r, "a");
        let a = r.transcript_revision().active.as_ref().unwrap().epoch;
        start(&mut r, "b");
        let b = r.transcript_revision().active.as_ref().unwrap().epoch;
        assert_ne!(a, b);
        start(&mut r, "a");
        assert_eq!(r.transcript_revision().active.as_ref().unwrap().epoch, a);
        r.apply_session_event(SessionEvent::MessageEnd {
            message: identified("b"),
        });
        assert!(
            r.transcript_revision().completed.is_empty(),
            "same block kind is not message identity"
        );
        assert_eq!(
            r.transcript_revision().active.as_ref().unwrap().epoch,
            a,
            "an unrelated completion cannot consume the active identity"
        );
        start(&mut r, "a");
        r.apply_session_event(SessionEvent::MessageEnd {
            message: identified("a"),
        });
        assert_eq!(r.transcript_revision().completed.len(), 1);
        assert_eq!(
            r.transcript_revision().completed[0]
                .stream
                .producer_message_id
                .as_deref(),
            Some("a")
        );
    }

    #[test]
    fn revisions_classify_source_stream_and_noncontent_events() {
        let mut r = resource();
        let sources = r.transcript_revision().sources;
        let stream = r.transcript_revision().stream;
        r.drafts_mut().prompt = "draft".into();
        r.set_expanded("display", true);
        r.apply_session_event((PiEvent::AgentStart).into());
        r.apply_session_event((PiEvent::TurnStart).into());
        assert_eq!(r.transcript_revision().sources, sources);
        assert_eq!(r.transcript_revision().stream, stream);
        update(&mut r, 3);
        assert_eq!(r.transcript_revision().sources, sources);
        assert_eq!(r.transcript_revision().stream, stream + 1);
        assert!(r.transcript_revision().active.is_some());
        r.apply_session_event(
            (PiEvent::MessageEnd {
                message: message(
                    MessageRole::Assistant,
                    vec![ContentBlock::Text("text".into())],
                ),
            })
            .into(),
        );
        assert_eq!(r.transcript_revision().sources, sources + 1);
        assert_eq!(r.transcript_revision().stream, stream + 2);
        r.apply_session_event(
            (PiEvent::Diagnostic {
                message: "error".into(),
                origin: DiagnosticOrigin::Unspecified,
            })
            .into(),
        );
        assert_eq!(r.transcript_revision().sources, sources + 2);
        assert_eq!(r.transcript_revision().stream, stream + 2);
        r.conversation_mut();
        assert_eq!(r.transcript_revision().sources, sources + 3);
        assert!(r.transcript_revision().completed.is_empty());
    }

    #[test]
    fn canonical_handoff_is_fenced_to_its_learned_source_record() {
        let mut revision = TranscriptRevision::default();
        let mut message = message(
            MessageRole::Assistant,
            vec![ContentBlock::Thinking("same".into())],
        );
        message.producer_message_id = Some("producer".into());
        revision.start_message(Some(1), &message);
        revision.complete(
            Some(&BTreeMap::from([(0, BlockIdentity::Thinking)])),
            &[TimelineItem::Message(message.clone())],
            0,
            Some(1),
        );
        message.source_entry_id = Some("canonical-a".into());
        revision.rebind(&[TimelineItem::Message(message.clone())]);
        assert_eq!(revision.completed.len(), 1);
        // The same opaque producer string is insufficient to inherit another
        // canonical record's disclosure after that original record disappears.
        message.source_entry_id = Some("canonical-b".into());
        revision.rebind(&[TimelineItem::Message(message)]);
        assert!(revision.completed.is_empty());
    }

    #[test]
    fn batched_visible_completions_survive_settlement_next_start_and_append() {
        let mut r = resource();
        for _ in 0..3 {
            update(&mut r, 0);
            r.apply_session_event(
                (PiEvent::MessageEnd {
                    message: message(
                        MessageRole::Assistant,
                        vec![ContentBlock::Text("text".into())],
                    ),
                })
                .into(),
            );
            r.apply_session_event((PiEvent::TurnEnd { raw: json!({}) }).into());
            r.apply_session_event((PiEvent::AgentSettled).into());
        }
        let completed = &r.transcript_revision().completed;
        assert_eq!(completed.len(), 3);
        assert_eq!(
            completed
                .iter()
                .map(|h| h.timeline_index)
                .collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert!(
            completed
                .windows(2)
                .all(|pair| pair[0].stream.epoch < pair[1].stream.epoch)
        );
        assert!(
            completed
                .iter()
                .all(|h| h.blocks.get(&0) == Some(&BlockIdentity::Text))
        );
        r.apply_session_event(
            (PiEvent::MessageStart {
                message: message(MessageRole::Assistant, vec![]),
            })
            .into(),
        );
        r.apply_session_event(
            (PiEvent::Diagnostic {
                message: "later".into(),
                origin: DiagnosticOrigin::Unspecified,
            })
            .into(),
        );
        assert_eq!(r.transcript_revision().completed.len(), 3);
    }

    #[test]
    fn hidden_empty_marker_and_role_change_never_authorize_stream_identity() {
        let mut r = resource();
        for _ in 0..100 {
            update(&mut r, 0);
            let mut hidden = message(
                MessageRole::Assistant,
                vec![ContentBlock::Text("hidden".into())],
            );
            hidden.visibility = MessageVisibility::Hidden;
            r.apply_session_event((PiEvent::MessageEnd { message: hidden }).into());
            assert!(r.transcript_revision().active.is_none());
        }
        assert!(r.transcript_revision().completed.is_empty());
        assert!(r.conversation().timeline.is_empty());
        update(&mut r, 0);
        r.apply_session_event(
            (PiEvent::MessageEnd {
                message: message(
                    MessageRole::User,
                    vec![ContentBlock::Text("different role".into())],
                ),
            })
            .into(),
        );
        assert!(r.transcript_revision().completed.is_empty());
        assert!(matches!(
            r.conversation().timeline.as_slice(),
            [TimelineItem::Message(_)]
        ));
    }

    #[test]
    fn sparse_changed_kind_and_duplicate_tool_indexes_are_not_verified() {
        let mut r = resource();
        update(&mut r, 3);
        r.apply_session_event(
            (PiEvent::MessageEnd {
                message: message(
                    MessageRole::Assistant,
                    vec![ContentBlock::Text("text".into())],
                ),
            })
            .into(),
        );
        assert!(r.transcript_revision().completed.is_empty());
        r.apply_session_event(
            (PiEvent::MessageStart {
                message: message(
                    MessageRole::Assistant,
                    vec![ContentBlock::Thinking("old".into())],
                ),
            })
            .into(),
        );
        r.apply_session_event(
            (PiEvent::MessageEnd {
                message: message(
                    MessageRole::Assistant,
                    vec![ContentBlock::Text("new".into())],
                ),
            })
            .into(),
        );
        assert!(r.transcript_revision().completed.is_empty());
        let call = ContentBlock::ToolCall {
            id: "a".into(),
            name: "read".into(),
            arguments: json!({}).into(),
            argument_buffer: String::new(),
        };
        r.apply_session_event(
            (PiEvent::MessageStart {
                message: message(MessageRole::Assistant, vec![call.clone(), call.clone()]),
            })
            .into(),
        );
        r.apply_session_event(
            (PiEvent::MessageEnd {
                message: message(MessageRole::Assistant, vec![call.clone(), call]),
            })
            .into(),
        );
        assert!(r.transcript_revision().completed.is_empty());
    }

    #[test]
    fn rejection_and_runtime_generation_do_not_steal_retained_partial_stream() {
        let mut r = resource();
        update(&mut r, 0);
        let revision = r.transcript_revision().stream;
        for (session, generation, rejection) in [
            (SessionId::new("foreign"), 1, EventRejection::ForeignSession),
            (r.session_id().clone(), 0, EventRejection::StaleGeneration),
        ] {
            assert_eq!(
                r.route_runtime_event(
                    (RuntimeEvent {
                        observation: morino_agent_protocol::AgentObservation::synthetic(),
                        session_id: session,
                        generation,
                        kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(
                            PiEvent::MessageUpdate {
                                delta: MessageDelta::Text {
                                    index: 0,
                                    delta: "rejected".into()
                                }
                            }
                        )))
                    })
                    .into()
                ),
                RoutedEvent::Rejected(rejection)
            );
            assert_eq!(r.transcript_revision().stream, revision);
        }
        r.note_exit(Some(1));
        assert!(r.conversation().streaming.is_some());
        assert!(r.transcript_revision().active.is_none());
        r.attach_runtime(2).unwrap();
        r.apply_session_event(
            (PiEvent::MessageEnd {
                message: message(
                    MessageRole::Assistant,
                    vec![ContentBlock::Text("text".into())],
                ),
            })
            .into(),
        );
        assert!(r.transcript_revision().completed.is_empty());
    }

    #[test]
    fn detached_marker_empty_and_mixed_completion_ranges_never_store_handoffs() {
        use morino_domain::session::activity::{
            DetachedActivityKind, DetachedActivitySnapshot, DetachedActivityState,
        };
        let mut r = resource();
        for state in [
            DetachedActivityState::Running,
            DetachedActivityState::Succeeded,
        ] {
            update(&mut r, 0);
            let mut final_message = message(
                MessageRole::Assistant,
                vec![ContentBlock::Text("content".into())],
            );
            final_message.detached_custom = Some(vec![DetachedActivitySnapshot {
                kind: DetachedActivityKind::BackgroundTask,
                external_id: format!("{state:?}"),
                label: "task".into(),
                state,
                source_tool_call_id: None,
                output_path: None,
                error: None,
                details: json!({"output":"completed"}),
            }]);
            r.apply_session_event(
                (PiEvent::MessageEnd {
                    message: final_message,
                })
                .into(),
            );
            assert!(r.transcript_revision().active.is_none());
            assert!(r.transcript_revision().completed.is_empty());
        }
        assert!(
            r.conversation()
                .timeline
                .iter()
                .all(|item| matches!(item, TimelineItem::Marker(_)))
        );
        let mut revision = TranscriptRevision::default();
        revision.start(Some(1), MessageRole::Assistant);
        let final_message = message(
            MessageRole::Assistant,
            vec![ContentBlock::Text("text".into())],
        );
        let blocks = BTreeMap::from([(0, BlockIdentity::Text)]);
        revision.complete(
            Some(&blocks),
            &[
                TimelineItem::Message(final_message),
                TimelineItem::Diagnostic {
                    message: "unexpected".into(),
                    origin: DiagnosticOrigin::Unspecified,
                },
            ],
            0,
            Some(1),
        );
        assert!(revision.completed.is_empty());
    }
}

#[derive(Debug, Default)]
pub struct TranscriptRevision {
    pub sources: u64,
    pub stream: u64,
    pub active: Option<StreamEpoch>,
    /// Presentation semantics for an unchanged partial draft after runtime exit.
    /// This closed epoch never authorizes a completion handoff.
    pub retained: Option<StreamEpoch>,
    pub completed: Vec<CompletionHandoff>,
    next_epoch: u64,
    /// Bounded identities only, never draft contents. A switched producer may
    /// return to the single stream slot without becoming a new message.
    suspended: Vec<StreamEpoch>,
    /// Once learned, a canonical receipt cannot move to another source record.
    completion_sources: BTreeMap<u64, String>,
}

impl TranscriptRevision {
    pub fn snapshot(&self) -> TranscriptSnapshot {
        TranscriptSnapshot {
            sources: self.sources,
            stream: self.stream,
            active: self.active.clone(),
            retained: self.retained.clone(),
            completed: self.completed.clone(),
        }
    }
    pub(super) fn invalidate(&mut self) {
        self.sources += 1;
        self.stream += 1;
        self.active = None;
        self.retained = None;
        self.completed.clear();
        self.completion_sources.clear();
        self.suspended.clear();
    }

    pub(super) fn retire(&mut self) {
        if let Some(stream) = self.active.take() {
            self.retained = Some(stream);
        }
        self.suspended.clear();
        self.stream += 1;
    }

    pub(super) fn start(&mut self, generation: Option<u64>, role: MessageRole) {
        self.next_epoch += 1;
        self.retained = None;
        self.active = Some(StreamEpoch {
            epoch: self.next_epoch,
            generation,
            producer_message_id: None,
            role,
            tool_call_id: None,
            tool_name: None,
            is_error: false,
        });
    }

    pub(super) fn start_message(&mut self, generation: Option<u64>, message: &NormalizedMessage) {
        let identity = message
            .producer_message_id
            .as_deref()
            .filter(|id| !id.trim().is_empty());
        let matches = |stream: &StreamEpoch| {
            identity.is_some()
                && stream.producer_message_id.as_deref() == identity
                && stream.generation == generation
                && stream.role == message.role
                && stream.tool_call_id == message.tool_call_id
                && stream.tool_name == message.tool_name
        };
        let resumed = if self.active.as_ref().is_some_and(matches) {
            self.active.take()
        } else {
            self.suspended
                .iter()
                .position(matches)
                .map(|index| self.suspended.remove(index))
        };
        if let Some(previous) = self.active.take()
            && previous.producer_message_id.is_some()
            && previous.generation == generation
            && previous
                .producer_message_id
                .as_ref()
                .is_some_and(|id| id.len() <= 4096)
            && previous
                .tool_call_id
                .as_ref()
                .is_none_or(|id| id.len() <= 4096)
            && previous
                .tool_name
                .as_ref()
                .is_none_or(|name| name.len() <= 4096)
        {
            if self.suspended.len() >= 128 {
                self.suspended.remove(0);
            }
            self.suspended.push(previous);
        }
        self.suspended
            .retain(|stream| stream.generation == generation);
        if let Some(stream) = resumed {
            self.retained = None;
            self.active = Some(stream);
        } else {
            self.start(generation, message.role.clone());
            if let Some(active) = &mut self.active {
                active.producer_message_id = identity.map(str::to_owned);
                active.tool_call_id = message.tool_call_id.clone();
                active.tool_name = message.tool_name.clone();
                active.is_error = message.is_error;
            }
        }
    }

    /// Canonical append reconciliation may move rows. Only an exact, unique
    /// typed producer identity can preserve a completion across that mutation.
    pub(super) fn rebind(&mut self, timeline: &[TimelineItem]) {
        self.completed.retain_mut(|handoff| {
            let Some(id) = &handoff.stream.producer_message_id else {
                return false;
            };
            let mut matches = timeline
                .iter()
                .enumerate()
                .filter_map(|(index, item)| match item {
                    TimelineItem::Message(message) | TimelineItem::HistoryMessage(message)
                        if message.producer_message_id.as_ref() == Some(id) =>
                    {
                        Some((index, message))
                    }
                    _ => None,
                });
            let Some((index, message)) = matches.next() else {
                return false;
            };
            if matches.next().is_some()
                || message.role != handoff.stream.role
                || (message.role == MessageRole::ToolResult
                    && (message.tool_call_id != handoff.stream.tool_call_id
                        || message.tool_name != handoff.stream.tool_name))
                || self
                    .completion_sources
                    .get(&handoff.stream.epoch)
                    .is_some_and(|known| message.source_entry_id.as_ref() != Some(known))
            {
                return false;
            }
            if let Some(source) = &message.source_entry_id {
                if source.len() > 4096 {
                    return false;
                }
                self.completion_sources
                    .insert(handoff.stream.epoch, source.clone());
            }
            handoff.blocks.retain(|position, identity| {
                message
                    .blocks
                    .get(*position)
                    .is_some_and(|block| BlockIdentity::of(block) == *identity)
            });
            handoff.timeline_index = index;
            !handoff.blocks.is_empty()
        });
        self.completion_sources.retain(|epoch, _| {
            self.completed
                .iter()
                .any(|handoff| handoff.stream.epoch == *epoch)
        });
    }

    /// Shift retained completion handoff indices after confirmed timeline rows
    /// are trimmed from the front of the daemon's in-memory hot window.
    pub(super) fn shift_trimmed_timeline(&mut self, removed: usize) {
        self.completed.retain_mut(|handoff| {
            if handoff.timeline_index < removed {
                false
            } else {
                handoff.timeline_index -= removed;
                true
            }
        });
        self.completion_sources.retain(|epoch, _| {
            self.completed
                .iter()
                .any(|handoff| handoff.stream.epoch == *epoch)
        });
    }

    pub(super) fn complete(
        &mut self,
        old_blocks: Option<&BTreeMap<usize, BlockIdentity>>,
        appended: &[TimelineItem],
        timeline_index: usize,
        generation: Option<u64>,
    ) {
        self.retained = None;
        let Some(stream) = self.active.as_ref() else {
            return;
        };
        // The reducer owns MessageEnd's message and moves it unchanged into a
        // visible message row. Other outcomes cannot establish correspondence.
        let [TimelineItem::Message(visible)] = appended else {
            self.active = None;
            return;
        };
        if stream.generation != generation
            || stream.role != visible.role
            || stream.producer_message_id != visible.producer_message_id
        {
            return;
        }
        if stream.role == MessageRole::ToolResult
            && (stream.tool_call_id != visible.tool_call_id
                || stream.tool_name != visible.tool_name)
        {
            return;
        }
        let stream = self.active.take().expect("matched active epoch");
        let Some(old_blocks) = old_blocks else { return };
        let mut blocks = BTreeMap::new();
        for (index, identity) in old_blocks {
            let Some(final_block) = visible.blocks.get(*index) else {
                continue;
            };
            if *identity != BlockIdentity::of(final_block) {
                continue;
            }
            if let BlockIdentity::Tool(id) = identity
                && (id.trim().is_empty()
                    || old_blocks.values().filter(|b| matches!(b, BlockIdentity::Tool(candidate) if candidate == id)).count() != 1
                    || visible.blocks.iter().filter(|b| matches!(b, ContentBlock::ToolCall { id: candidate, .. } if candidate == id)).count() != 1)
                { continue; }
            blocks.insert(*index, identity.clone());
        }
        if blocks.is_empty() {
            return;
        }
        // Handoffs retain bounded identity metadata, never transcript bodies.
        if blocks.len() > 1024
            || blocks
                .values()
                .any(|identity| matches!(identity, BlockIdentity::Tool(id) if id.len() > 4096))
            || stream
                .producer_message_id
                .as_ref()
                .is_some_and(|id| id.len() > 4096)
            || stream
                .tool_call_id
                .as_ref()
                .is_some_and(|id| id.len() > 4096)
            || stream
                .tool_name
                .as_ref()
                .is_some_and(|name| name.len() > 4096)
        {
            return;
        }
        while self.completed.len() >= 128
            || self
                .completed
                .iter()
                .map(|handoff| handoff.blocks.len())
                .sum::<usize>()
                + blocks.len()
                > 1024
        {
            let oldest = self.completed.remove(0);
            self.completion_sources.remove(&oldest.stream.epoch);
        }
        if let Some(source) = &visible.source_entry_id {
            if source.len() > 4096 {
                return;
            }
            self.completion_sources.insert(stream.epoch, source.clone());
        }
        self.completed.push(CompletionHandoff {
            stream,
            timeline_index,
            blocks,
        });
    }
}
