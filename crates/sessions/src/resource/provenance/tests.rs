use serde_json::json;

use crate::{
    domain::{
        DiagnosticOrigin, RuntimeState, SessionId, SessionSummary, TimelineItem,
        session::message::{
            ContentBlock, MessageDelta, MessageRole, MessageVisibility, NormalizedMessage,
        },
    },
    pi::{
        process::{RuntimeEvent, RuntimeEventKind},
        protocol::{DecodedRecord, PiEvent},
    },
    sessions::resource::{BlockIdentity, EventRejection, RoutedEvent, SessionResource},
};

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
//             let message = crate::pi::protocol::normalize_message(raw.clone());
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
//             let record = crate::pi::protocol::decode_record(if name.is_null() {
//                 json!({"type":"session_info_changed"})
//             } else {
//                 json!({"type":"session_info_changed","name":name})
//             });
//             assert!(matches!(
//                 r.route_runtime_event(
//                     (RuntimeEvent {
//                         observation: octarium_agent_protocol::AgentObservation::synthetic(),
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
    for (session_id, generation) in [(SessionId::new("foreign"), 1), (r.session_id().clone(), 2)] {
        assert!(matches!(
            r.route_runtime_event(
                (RuntimeEvent {
                    observation: octarium_agent_protocol::AgentObservation::synthetic(),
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
        r.apply_session_event(
            octarium_domain::session::event::SessionEvent::MessageStart {
                message: identified(id),
            },
        )
    };
    start(&mut r, "a");
    let a = r.transcript_revision().active.as_ref().unwrap().epoch;
    start(&mut r, "b");
    let b = r.transcript_revision().active.as_ref().unwrap().epoch;
    assert_ne!(a, b);
    start(&mut r, "a");
    assert_eq!(r.transcript_revision().active.as_ref().unwrap().epoch, a);
    r.apply_session_event(octarium_domain::session::event::SessionEvent::MessageEnd {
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
    r.apply_session_event(octarium_domain::session::event::SessionEvent::MessageEnd {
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
    let mut revision = super::super::TranscriptRevision::default();
    let mut message = message(
        MessageRole::Assistant,
        vec![ContentBlock::Thinking("same".into())],
    );
    message.producer_message_id = Some("producer".into());
    revision.start_message(Some(1), &message);
    revision.complete(
        Some(&std::collections::BTreeMap::from([(
            0,
            BlockIdentity::Thinking,
        )])),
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
                    observation: octarium_agent_protocol::AgentObservation::synthetic(),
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
    use crate::domain::session::activity::{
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
    let mut revision = super::super::TranscriptRevision::default();
    revision.start(Some(1), MessageRole::Assistant);
    let final_message = message(
        MessageRole::Assistant,
        vec![ContentBlock::Text("text".into())],
    );
    let blocks = std::collections::BTreeMap::from([(0, BlockIdentity::Text)]);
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
