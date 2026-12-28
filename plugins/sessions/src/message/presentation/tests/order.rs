//! Live receive order is independent of canonical completion order.
use std::time::{Duration, Instant};

use morino_domain::{
    ActivityState,
    session::{
        conversation::HistoryApplyMode,
        event::SessionEvent,
        history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
        message::{HistoryReconciliation, MessageDelta, MessageVisibility, PayloadCoverage},
        projection::{ConversationState, StreamingMessage},
        provenance::StreamEpoch,
    },
};
mod aggregate;
mod canonical_payload;

use super::*;
use crate::message::presentation::DisplayRow;

fn identified(id: &str, block: ContentBlock) -> NormalizedMessage {
    let mut message = NormalizedMessage::new(MessageRole::Assistant, vec![block], json!({}));
    message.producer_message_id = Some(id.into());
    message
}

fn observed(state: &ConversationState, revision: u64) -> TranscriptRead<'_> {
    let mut input = read(&state.timeline, &state.activities)
        .with_observation_order(&state.timeline_sequences, &state.suspended_streams);
    input.streaming = state.streaming.as_ref();
    input.streaming_hidden = state.streaming_hidden;
    input.phase = &state.phase;
    input.work_started_at = state.work_started_at;
    input.sources = TranscriptRevision::Canonical(revision);
    input.stream = TranscriptRevision::Canonical(revision);
    input
}

fn row_text(row: &DisplayRow) -> String {
    match &row.body {
        DisplayBody::Prose { blocks, .. } => blocks
            .iter()
            .filter_map(|block| block.text.as_deref())
            .collect(),
        DisplayBody::Information(info) => info
            .sections
            .iter()
            .flat_map(|section| &section.contents)
            .map(|content| content.text.to_string())
            .collect(),
        _ => String::new(),
    }
}

fn anonymous(text: &str) -> NormalizedMessage {
    NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(text.into())],
        json!({"text":text}),
    )
}

#[test]
fn anonymous_switched_preview_keeps_local_keys_sparse_slots_and_old_body() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::MessageStart {
        message: anonymous("first"),
    });
    let mut presentation = Presentation::default();
    presentation.update_read(observed(&state, 1), |_, _| true);
    let first = presentation
        .rows
        .iter()
        .find(|row| row_text(row) == "first")
        .expect("first anonymous preview");
    let (first_key, first_source) = (first.key, first.sources[0].key);

    state.apply(SessionEvent::MessageUpdate {
        delta: MessageDelta::Thinking {
            index: 4,
            delta: "tail".into(),
        },
    });
    presentation.update_read(observed(&state, 2), |_, _| true);
    let tail = presentation
        .rows
        .iter()
        .find(|row| row_text(row) == "tail")
        .expect("sparse anonymous slot");
    let (tail_key, tail_block) = (tail.key, tail.sources[0].block_index);
    assert_eq!(tail_block, 4);

    state.apply(SessionEvent::MessageStart {
        message: anonymous("second"),
    });
    presentation.update_read(observed(&state, 3), |_, _| true);
    let first = presentation
        .rows
        .iter()
        .find(|row| row_text(row) == "first")
        .expect("switched preview remains readable");
    assert_eq!(
        first.key, first_key,
        "local display identity survives switch"
    );
    assert_eq!(first.sources[0].key, first_source);
    let tail = presentation
        .rows
        .iter()
        .find(|row| row_text(row) == "tail")
        .expect("switched sparse slot remains readable");
    assert_eq!(tail.key, tail_key);
    assert_eq!(tail.sources[0].block_index, 4, "sparse slot stays sparse");
    let second = presentation
        .rows
        .iter()
        .find(|row| row_text(row) == "second")
        .expect("current anonymous preview");
    assert_ne!(second.key, first_key);
    assert_ne!(second.key, tail_key);
    let second_key = second.key;

    state.apply(SessionEvent::MessageEnd {
        message: anonymous("second final"),
    });
    presentation.update_read(observed(&state, 4), |_, _| true);
    assert!(
        presentation
            .rows
            .iter()
            .any(|row| row_text(row) == "first" && row.key == first_key),
        "ending the current anonymous slot cannot delete the switched preview"
    );
    assert!(
        presentation
            .rows
            .iter()
            .any(|row| row_text(row) == "tail" && row.key == tail_key),
        "ending the current anonymous slot cannot delete its sparse sibling"
    );
    assert_eq!(
        presentation
            .rows
            .iter()
            .filter(|row| row_text(row) == "second final")
            .count(),
        1,
        "the local receiving row replaces only the current preview"
    );
    assert!(
        !presentation.rows.iter().any(|row| row.key == second_key),
        "the consumed current preview is replaced, not retained as a second body"
    );
}

#[test]
fn anonymous_same_text_with_different_local_sequences_stays_distinct() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::MessageStart {
        message: anonymous("same"),
    });
    let mut presentation = Presentation::default();
    presentation.update_read(observed(&state, 1), |_, _| true);
    state.apply(SessionEvent::MessageStart {
        message: anonymous("same"),
    });
    presentation.update_read(observed(&state, 2), |_, _| true);
    let rows = presentation
        .rows
        .iter()
        .filter(|row| row_text(row) == "same")
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 2, "equal bodies are not identity evidence");
    assert_ne!(rows[0].key, rows[1].key);
}

#[test]
fn hidden_anonymous_preview_never_leaks_when_switched() {
    let mut hidden = anonymous("secret");
    hidden.visibility = MessageVisibility::Hidden;
    let mut state = ConversationState::default();
    state.apply(SessionEvent::MessageStart { message: hidden });
    let mut presentation = Presentation::default();
    presentation.update_read(observed(&state, 1), |_, _| true);
    assert!(
        !presentation
            .rows
            .iter()
            .any(|row| row_text(row).contains("secret"))
    );
    state.apply(SessionEvent::MessageStart {
        message: anonymous("shown"),
    });
    presentation.update_read(observed(&state, 2), |_, _| true);
    assert!(
        !presentation
            .rows
            .iter()
            .any(|row| row_text(row).contains("secret"))
    );
    assert!(presentation.rows.iter().any(|row| row_text(row) == "shown"));
}

#[test]
fn interleaved_thinking_tool_and_commentary_keep_positions_and_keys_on_completion() {
    let mut state = ConversationState::default();
    let mut presentation = Presentation::default();
    state.apply(SessionEvent::MessageStart {
        message: identified("a", ContentBlock::Thinking("first".into())),
    });
    presentation.update_read(observed(&state, 1), |_, _| true);
    let thinking = presentation.rows[0].key;
    state.apply(SessionEvent::ToolStart {
        tool_call_id: "tool".into(),
        tool_name: "read".into(),
        args: json!({"path":"file"}),
    });
    state.apply(SessionEvent::MessageStart {
        message: identified("b", ContentBlock::Text("commentary".into())),
    });
    presentation.update_read(observed(&state, 2), |_, _| true);
    assert_eq!(presentation.rows.len(), 3);
    assert_eq!(presentation.rows[0].key, thinking);
    assert_eq!(presentation.tool_rows[0].0, 1);
    let keys = presentation
        .rows
        .iter()
        .map(|row| row.key)
        .collect::<Vec<_>>();
    state.apply(SessionEvent::MessageEnd {
        message: identified("b", ContentBlock::Text("final commentary".into())),
    });
    presentation.update_read(observed(&state, 3), |_, _| true);
    assert_eq!(
        presentation
            .rows
            .iter()
            .map(|row| row.key)
            .collect::<Vec<_>>(),
        keys
    );
    state.apply(SessionEvent::MessageEnd {
        message: identified("a", ContentBlock::Thinking("final first".into())),
    });
    presentation.update_read(observed(&state, 4), |_, _| true);
    assert_eq!(
        presentation
            .rows
            .iter()
            .map(|row| row.key)
            .collect::<Vec<_>>(),
        keys
    );
    assert!(
        matches!(&state.timeline[0], TimelineItem::Message(message) if message.producer_message_id.as_deref() == Some("b")),
        "display order must not rewrite completion order"
    );
}

#[test]
fn sparse_native_result_is_one_row_and_keeps_its_key_on_completion() {
    let mut state = ConversationState::default();
    let mut result = NormalizedMessage::new(MessageRole::ToolResult, vec![], json!({}));
    result.producer_message_id = Some("result".into());
    result.tool_call_id = Some("call".into());
    result.tool_name = Some("read".into());
    state.apply(SessionEvent::MessageStart {
        message: result.clone(),
    });
    for index in [2, 7] {
        state.apply(SessionEvent::MessageUpdate {
            delta: MessageDelta::Text {
                index,
                delta: format!("part {index}"),
            },
        });
    }
    let mut presentation = Presentation::default();
    presentation.update_read(observed(&state, 1), |_, _| true);
    assert_eq!(presentation.rows.len(), 1);
    assert_eq!(
        presentation.rows[0]
            .sources
            .iter()
            .map(|source| source.block_index)
            .collect::<Vec<_>>(),
        vec![2, 7]
    );
    let key = presentation.rows[0].key;
    result.blocks = vec![
        ContentBlock::Text("part 2".into()),
        ContentBlock::Text("part 7".into()),
    ];
    result.state = Some(ActivityState::Succeeded);
    state.apply(SessionEvent::MessageEnd { message: result });
    presentation.update_read(observed(&state, 2), |_, _| true);
    assert_eq!(presentation.rows.len(), 1);
    assert_eq!(presentation.rows[0].key, key);
}

#[test]
fn final_payload_enrichment_keeps_exact_producer_reading_identity() {
    let mut state = ConversationState::default();
    let mut presentation = Presentation::default();
    state.apply(SessionEvent::MessageStart {
        message: identified("a", ContentBlock::Thinking("preview".into())),
    });
    presentation.update_read(observed(&state, 1), |_, _| true);
    let key = presentation.rows[0].key;
    state.apply(SessionEvent::MessageEnd {
        message: identified("a", ContentBlock::Thinking("final".into())),
    });
    presentation.update_read(observed(&state, 2), |_, _| true);
    assert_eq!(presentation.rows[0].key, key);
    let TimelineItem::Message(mut message) = state.timeline[0].clone() else {
        panic!("message")
    };
    message.blocks = vec![ContentBlock::Thinking("canonical enriched final".into())];
    message.source_entry_id = Some("canonical".into());
    state.timeline[0] = TimelineItem::HistoryMessage(message);
    presentation.update_read(observed(&state, 3), |_, _| true);
    assert_eq!(presentation.rows[0].key, key);
    let TimelineItem::HistoryMessage(mut foreign) = state.timeline[0].clone() else {
        panic!("message")
    };
    foreign.producer_message_id = Some("foreign".into());
    state.timeline[0] = TimelineItem::HistoryMessage(foreign);
    presentation.update_read(observed(&state, 4), |_, _| true);
    assert_ne!(presentation.rows[0].key, key);
}

#[test]
fn settled_work_footer_precedes_prompt_observed_after_agent_end() {
    let start = Instant::now();
    let elapsed = Duration::from_secs(138);
    let mut state = ConversationState::default();
    let reply = identified("previous", ContentBlock::Text("previous reply".into()));
    let mut user = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("next request".into())],
        json!({}),
    );
    user.producer_message_id = Some("next-user".into());
    state.start_work(start);
    state.apply(SessionEvent::MessageEnd {
        message: reply.clone(),
    });
    state.apply(SessionEvent::AgentEnd { will_retry: false });
    state.apply(SessionEvent::MessageEnd {
        message: user.clone(),
    });
    state.apply(SessionEvent::AgentSettled);
    state.finish_work(start + elapsed);
    state.start_work(start + elapsed);
    state.apply(SessionEvent::MessageStart {
        message: identified("next", ContentBlock::Thinking("next thinking".into())),
    });

    let mut presentation = Presentation::default();
    let assert_order = |presentation: &Presentation| {
        let rows = &presentation.rows;
        assert_eq!(row_text(&rows[0]), "previous reply");
        assert!(matches!(rows[1].body, DisplayBody::WorkDuration(value) if value == elapsed));
        assert_eq!(row_text(&rows[2]), "next request");
        assert!(matches!(
            rows.last().unwrap().body,
            DisplayBody::LiveWorkTimer
        ));
    };
    presentation.update_read(observed(&state, 1), |_, _| true);
    assert_order(&presentation);

    let saved = |id: &str, message| SessionEntry {
        meta: EntryMeta::new(Some(id.into()), None, None, json!({})),
        kind: SessionEntryKind::Message(message),
    };
    state.apply_history_batch(
        HistoryBatch {
            entries: vec![saved("reply", reply), saved("user", user)],
            leaf_id: Some("user".into()),
            usage: None,
            hooks: vec![],
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );
    presentation.update_read(observed(&state, 2), |_, _| true);
    assert_order(&presentation);
}

#[test]
fn live_work_timer_stays_after_new_user_when_earlier_previews_remain() {
    let mut state = ConversationState::default();
    state.start_work(Instant::now());
    let mut presentation = Presentation::default();
    for id in ["a", "b", "c"] {
        state.apply(SessionEvent::MessageStart {
            message: identified(id, ContentBlock::Thinking(id.into())),
        });
    }
    presentation.update_read(observed(&state, 1), |_, _| true);
    let timer_key = presentation.rows.last().unwrap().key;
    let mut user = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("new user message".into())],
        json!({}),
    );
    user.producer_message_id = Some("user".into());
    state.apply(SessionEvent::MessageStart {
        message: user.clone(),
    });
    state.apply(SessionEvent::MessageEnd { message: user });
    presentation.update_read(observed(&state, 2), |_, _| true);
    assert_eq!(state.suspended_streams.len(), 3);
    assert!(matches!(
        presentation.rows[3].body,
        DisplayBody::Prose {
            role: MessageRole::User,
            ..
        }
    ));
    assert!(matches!(
        presentation.rows[4].body,
        DisplayBody::LiveWorkTimer
    ));
    assert_eq!(presentation.rows[4].key, timer_key);

    // The order must already be correct before another assistant receipt arrives.
    state.apply(SessionEvent::MessageStart {
        message: identified("reply", ContentBlock::Text("reply".into())),
    });
    presentation.update_read(observed(&state, 3), |_, _| true);
    assert!(matches!(
        presentation.rows[3].body,
        DisplayBody::Prose {
            role: MessageRole::User,
            ..
        }
    ));
    assert!(matches!(
        presentation.rows[5].body,
        DisplayBody::LiveWorkTimer
    ));
    assert_eq!(presentation.rows[5].key, timer_key);
}

#[test]
fn live_work_timer_stays_after_new_user_when_earlier_tools_remain() {
    let mut state = ConversationState::default();
    state.start_work(Instant::now());
    let mut presentation = Presentation::default();
    for id in ["a", "b", "c"] {
        state.apply(SessionEvent::ToolStart {
            tool_call_id: id.into(),
            tool_name: "read".into(),
            args: json!({"path": id}),
        });
    }
    presentation.update_read(observed(&state, 1), |_, _| true);
    let timer_key = presentation.rows.last().unwrap().key;
    state.apply(SessionEvent::MessageEnd {
        message: NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text("new user message".into())],
            json!({}),
        ),
    });
    presentation.update_read(observed(&state, 2), |_, _| true);
    assert!(matches!(
        presentation.rows[3].body,
        DisplayBody::Prose {
            role: MessageRole::User,
            ..
        }
    ));
    assert!(matches!(
        presentation.rows[4].body,
        DisplayBody::LiveWorkTimer
    ));
    assert_eq!(presentation.rows[4].key, timer_key);
}

#[test]
fn user_precedes_streaming_reply_during_history_handoff() {
    for identified in [false, true] {
        for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
            for history_at in 2..=5 {
                for unknown_at in 0..=5 {
                    let mut state = ConversationState::default();
                    let mut presentation = Presentation::default();
                    let mut user = NormalizedMessage::new(
                        MessageRole::User,
                        vec![ContentBlock::Text("request".into())],
                        json!({"role": "user", "content": "request"}),
                    );
                    let mut reply = NormalizedMessage::new(
                        MessageRole::Assistant,
                        vec![
                            ContentBlock::Thinking("checking".into()),
                            ContentBlock::Text("reply".into()),
                        ],
                        json!({"role": "assistant", "content": "reply"}),
                    );
                    if identified {
                        user.producer_message_id = Some("user".into());
                        reply.producer_message_id = Some("reply".into());
                    }
                    let events = [
                        SessionEvent::MessageStart {
                            message: user.clone(),
                        },
                        SessionEvent::MessageEnd {
                            message: user.clone(),
                        },
                        SessionEvent::MessageStart {
                            message: reply.clone(),
                        },
                        SessionEvent::MessageUpdate {
                            delta: MessageDelta::Text {
                                index: 1,
                                delta: " more".into(),
                            },
                        },
                        SessionEvent::MessageEnd {
                            message: reply.clone(),
                        },
                    ];
                    for step in 0..=5 {
                        if step == unknown_at {
                            state.apply(SessionEvent::Unknown {
                                event_type: Some("session_state".into()),
                                raw: json!({"type":"session_state"}),
                            });
                        }
                        if step == history_at {
                            let mut saved_user = user.clone();
                            saved_user.raw = json!({"role":"user", "content":[{"type":"text","text":"request"}],"timestamp":1}).into();
                            saved_user.history_reconciliation =
                                HistoryReconciliation::NormalizedContent;
                            let mut entries = vec![SessionEntry {
                                meta: EntryMeta::new(
                                    Some("user-entry".into()),
                                    None,
                                    None,
                                    json!({}),
                                ),
                                kind: SessionEntryKind::Message(saved_user),
                            }];
                            if step == 5 {
                                entries.push(SessionEntry {
                                    meta: EntryMeta::new(
                                        Some("reply-entry".into()),
                                        Some("user-entry".into()),
                                        None,
                                        json!({}),
                                    ),
                                    kind: SessionEntryKind::Message(reply.clone()),
                                });
                            }
                            state.apply_history_batch(
                                HistoryBatch {
                                    entries,
                                    leaf_id: None,
                                    usage: None,
                                    hooks: vec![],
                                    hook_retention: None,
                                },
                                mode,
                            );
                        }
                        if let Some(event) = events.get(step) {
                            state.apply(event.clone());
                        }
                        presentation.update_read(observed(&state, step as u64 + 1), |_, _| true);
                        let user_index = presentation.rows.iter().position(|row| {
                            matches!(
                                row.body,
                                DisplayBody::Prose {
                                    role: MessageRole::User,
                                    ..
                                }
                            )
                        });
                        let reply_index = presentation.rows.iter().position(|row| {
                            matches!(
                                row.body,
                                DisplayBody::Prose {
                                    role: MessageRole::Assistant,
                                    ..
                                }
                            )
                        });
                        if let (Some(user), Some(reply)) = (user_index, reply_index) {
                            assert!(
                                user < reply,
                                "identified={identified} mode={mode:?} history_at={history_at} unknown_at={unknown_at} step={step}; timeline={:?}",
                                state.timeline_sequences
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn incremental_user_history_is_a_boundary_for_an_already_observed_reply() {
    for blocks in [
        vec![ContentBlock::Text("request".into())],
        vec![ContentBlock::Image {
            mime_type: Some("image/png".into()),
            data: None,
        }],
        vec![
            ContentBlock::Text("request".into()),
            ContentBlock::Image {
                mime_type: Some("image/png".into()),
                data: None,
            },
        ],
        vec![ContentBlock::Thinking("request".into())],
        vec![ContentBlock::Unknown(json!({"future":[1,2]}).into())],
        vec![],
    ] {
        for identified_reply in [false, true] {
            let mut state = ConversationState::default();
            let mut presentation = Presentation::default();
            let mut user = NormalizedMessage::new(
                MessageRole::User,
                blocks.clone(),
                json!({"role":"user","content":"request"}),
            );
            if blocks.is_empty() {
                user.coverage = PayloadCoverage::source_envelope();
            }
            let mut reply = NormalizedMessage::new(
                MessageRole::Assistant,
                vec![
                    ContentBlock::Thinking("checking".into()),
                    ContentBlock::Text("reply".into()),
                ],
                json!({"role":"assistant","content":"reply"}),
            );
            if identified_reply {
                reply.producer_message_id = Some("reply".into());
            }
            // A retained reader can observe the running assistant before the
            // requested history containing its user prompt has been delivered.
            state.apply(SessionEvent::MessageStart {
                message: reply.clone(),
            });
            state.apply(SessionEvent::Unknown {
                event_type: Some("session_state".into()),
                raw: json!({"type":"session_state"}),
            });
            presentation.update_read(observed(&state, 1), |_, _| true);
            let saved = |id: &str, message| SessionEntry {
                meta: EntryMeta::new(Some(id.into()), None, None, json!({})),
                kind: SessionEntryKind::Message(message),
            };
            state.apply_history_batch(
                HistoryBatch {
                    entries: vec![saved("user", user.clone())],
                    leaf_id: Some("user".into()),
                    usage: None,
                    hooks: vec![],
                    hook_retention: None,
                },
                HistoryApplyMode::Incremental,
            );
            for step in 2..=5 {
                if step == 3 {
                    state.apply(SessionEvent::MessageUpdate {
                        delta: MessageDelta::Text {
                            index: 1,
                            delta: " more".into(),
                        },
                    });
                } else if step == 4 {
                    state.apply(SessionEvent::MessageEnd {
                        message: reply.clone(),
                    });
                } else if step == 5 {
                    state.apply_history_batch(
                        HistoryBatch {
                            entries: vec![
                                saved("user", user.clone()),
                                saved("reply", reply.clone()),
                            ],
                            leaf_id: Some("reply".into()),
                            usage: None,
                            hooks: vec![],
                            hook_retention: None,
                        },
                        HistoryApplyMode::Full,
                    );
                }
                presentation.update_read(observed(&state, step), |_, _| true);
                let user = presentation
                    .rows
                    .iter()
                    .rposition(|row| {
                        row.sources.iter().any(|source| {
                            source
                                .timeline_index
                                .and_then(|index| state.timeline.get(index))
                                .and_then(super::super::message)
                                .is_some_and(|message| message.role == MessageRole::User)
                        })
                    })
                    .unwrap();
                let reply = presentation
                    .rows
                    .iter()
                    .position(|row| {
                        matches!(
                            row.body,
                            DisplayBody::Prose {
                                role: MessageRole::Assistant,
                                ..
                            }
                        )
                    })
                    .unwrap();
                assert!(
                    user < reply,
                    "blocks={blocks:?} identified_reply={identified_reply} step={step}: reply={reply} precedes user={user}; sequences={:?}",
                    state.timeline_sequences
                );
            }
        }
    }
}

#[test]
fn same_topology_with_new_local_order_repositions_rows() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::MessageStart {
        message: identified("a", ContentBlock::Text("a".into())),
    });
    state.apply(SessionEvent::MessageStart {
        message: identified("b", ContentBlock::Text("b".into())),
    });
    let mut presentation = Presentation::default();
    presentation.update_read(observed(&state, 1), |_, _| true);
    let keys = presentation
        .rows
        .iter()
        .map(|row| row.key)
        .collect::<Vec<_>>();
    state.suspended_streams[0]
        .message
        .as_mut()
        .unwrap()
        .block_sequences
        .insert(0, 100);
    let mut input = observed(&state, 1);
    input.stream = TranscriptRevision::Canonical(2);
    presentation.update_read(input, |_, _| true);
    assert_eq!(
        presentation
            .rows
            .iter()
            .map(|row| row.key)
            .collect::<Vec<_>>(),
        vec![keys[1], keys[0]]
    );
}

#[test]
fn anonymous_native_preview_keeps_reducer_order_across_opaque_source_metadata() {
    let mut state = ConversationState::default();
    let mut user = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("request".into())],
        json!({"opaque":"user"}),
    );
    user.coverage = PayloadCoverage::normalized(vec![json!({"timestamp":1})]);
    state.apply(SessionEvent::MessageStart {
        message: user.clone(),
    });
    state.apply(SessionEvent::MessageEnd { message: user });
    state.apply(SessionEvent::MessageStart {
        message: NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text("response".into())],
            json!({"opaque":"reply"}),
        ),
    });
    let epoch = StreamEpoch {
        epoch: 7,
        generation: Some(1),
        producer_message_id: None,
        role: MessageRole::Assistant,
        tool_call_id: None,
        tool_name: None,
        is_error: false,
    };
    let prose = |p: &Presentation| {
        p.rows
            .iter()
            .filter_map(|row| match &row.body {
                DisplayBody::Prose { blocks, .. } => Some(
                    blocks
                        .iter()
                        .filter_map(|b| b.text.as_deref())
                        .collect::<String>(),
                ),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut p = Presentation::default();
    let mut input = observed(&state, 1);
    input.active = Some(&epoch);
    p.update_read(input, |_, _| true);
    assert_eq!(prose(&p), ["request", "response"]);
    let keys = p.rows.iter().map(|r| r.key).collect::<Vec<_>>();
    // No content/topology/revision change: reducer-owned order alone invalidates.
    state
        .streaming
        .as_mut()
        .unwrap()
        .message
        .as_mut()
        .unwrap()
        .block_sequences
        .insert(0, 0);
    let mut input = observed(&state, 1);
    input.active = Some(&epoch);
    assert!(p.update_read(input, |_, _| true));
    assert_eq!(prose(&p), ["response", "request"]);
    assert!(p.rows.iter().all(|r| keys.contains(&r.key)));
    // Missing sequence does not invent order; it retains legacy anchored placement.
    state
        .streaming
        .as_mut()
        .unwrap()
        .message
        .as_mut()
        .unwrap()
        .observation_sequence = None;
    state
        .streaming
        .as_mut()
        .unwrap()
        .message
        .as_mut()
        .unwrap()
        .block_sequences
        .clear();
    let mut input = observed(&state, 1);
    input.active = Some(&epoch);
    p.update_read(input, |_, _| true);
    assert_eq!(prose(&p), ["response", "request"]);
    // A foreign epoch cannot borrow the current draft's sequence.
    state
        .streaming
        .as_mut()
        .unwrap()
        .message
        .as_mut()
        .unwrap()
        .block_sequences
        .insert(0, 100);
    let foreign = StreamEpoch {
        epoch: 8,
        ..epoch.clone()
    };
    let mut input = observed(&state, 1);
    input.active = Some(&foreign);
    assert_eq!(
        p.native_stream_order(input),
        std::collections::HashMap::new()
    );
}

fn settled_preview_state() -> (ConversationState, StreamEpoch) {
    let mut canonical = identified("retained", ContentBlock::Text("settled".into()));
    canonical.observation_sequence = Some(7);
    let mut preview = canonical.clone();
    preview.blocks = vec![ContentBlock::Text("settled".into())];
    let mut state = ConversationState::default();
    state.timeline = vec![TimelineItem::HistoryMessage(canonical)];
    state.timeline_sequences = vec![Some(7)];
    state.streaming = Some(StreamingMessage {
        message: Some(preview),
        blocks: std::collections::BTreeMap::from([(2, ContentBlock::Text("settled".into()))])
            .into(),
        ..Default::default()
    });
    state.phase = ConversationPhase::Streaming;
    let epoch = StreamEpoch {
        epoch: 3,
        generation: Some(1),
        producer_message_id: Some("retained".into()),
        role: MessageRole::Assistant,
        tool_call_id: None,
        tool_name: None,
        is_error: false,
    };
    (state, epoch)
}

fn prose_rows(presentation: &Presentation) -> Vec<String> {
    presentation
        .rows
        .iter()
        .filter_map(|row| match &row.body {
            DisplayBody::Prose { blocks, .. } => Some(
                blocks
                    .iter()
                    .filter_map(|block| block.text.as_deref())
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect()
}

#[test]
fn consumed_native_previews_do_not_fall_back_to_the_legacy_stream() {
    let (state, epoch) = settled_preview_state();
    let mut presentation = Presentation::default();
    let mut input = observed(&state, 1);
    input.active = Some(&epoch);
    presentation.update_read(input, |_, _| true);
    let rendered = prose_rows(&presentation);
    assert_eq!(
        rendered.iter().filter(|text| *text == "settled").count(),
        1,
        "a preview fully represented by its canonical receipt fell back to the legacy stream: {rendered:?}"
    );
}

#[test]
fn mixed_consumed_and_ongoing_native_previews_project_the_ongoing_one() {
    let (mut state, epoch) = settled_preview_state();
    let mut ongoing = identified("ongoing", ContentBlock::Text("ongoing".into()));
    ongoing.observation_sequence = Some(9);
    state.suspended_streams = vec![StreamingMessage {
        message: Some(ongoing),
        blocks: std::collections::BTreeMap::from([(0, ContentBlock::Text("ongoing".into()))])
            .into(),
        ..Default::default()
    }];
    let mut presentation = Presentation::default();
    let mut input = observed(&state, 1);
    input.active = Some(&epoch);
    presentation.update_read(input, |_, _| true);
    let rendered = prose_rows(&presentation);
    assert_eq!(
        rendered.iter().filter(|text| *text == "settled").count(),
        1,
        "the consumed receipt was projected more than once: {rendered:?}"
    );
    assert_eq!(
        rendered.iter().filter(|text| *text == "ongoing").count(),
        1,
        "the unmatched ongoing preview was dropped: {rendered:?}"
    );
}

#[test]
fn unsequenced_native_preview_without_a_producer_stays_visible() {
    let legacy = anonymous("legacy");
    let mut state = ConversationState::default();
    state.streaming = Some(StreamingMessage {
        message: Some(legacy),
        blocks: std::collections::BTreeMap::from([(0, ContentBlock::Text("legacy".into()))]).into(),
        ..Default::default()
    });
    state.phase = ConversationPhase::Streaming;
    let epoch = StreamEpoch {
        epoch: 1,
        generation: None,
        producer_message_id: None,
        role: MessageRole::Assistant,
        tool_call_id: None,
        tool_name: None,
        is_error: false,
    };
    let mut presentation = Presentation::default();
    let mut input = observed(&state, 1);
    input.active = Some(&epoch);
    presentation.update_read(input, |_, _| true);
    let rendered = prose_rows(&presentation);
    assert_eq!(
        rendered.iter().filter(|text| *text == "legacy").count(),
        1,
        "an unsequenced legacy preview without producer identity disappeared: {rendered:?}"
    );
}

#[test]
fn mid_turn_steered_entry_appended_user_stays_after_earlier_previews_and_tools() {
    let entry = |id: &str, parent: Option<&str>, mut msg: NormalizedMessage| {
        msg.source_entry_id = Some(id.into());
        SessionEntry {
            meta: EntryMeta::new(Some(id.into()), parent.map(Into::into), None, json!({})),
            kind: SessionEntryKind::Message(msg),
        }
    };
    let user_msg = |id: &str, text: &str| {
        let mut msg = NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text(text.into())],
            json!({"role": "user", "text": text}),
        );
        msg.producer_message_id = Some(id.into());
        msg
    };

    let mut state = ConversationState::default();
    let mut presentation = Presentation::default();
    let start = Instant::now();
    state.start_work(start);
    let initial = user_msg("u1", "initial prompt");
    state.apply(SessionEvent::EntryAppended {
        entry: entry("u1", None, initial.clone()),
    });
    state.apply(SessionEvent::MessageStart {
        message: identified("seg1", ContentBlock::Text("before tool".into())),
    });
    state.apply(SessionEvent::ToolStart {
        tool_call_id: "tool-1".into(),
        tool_name: "read".into(),
        args: json!({"path": "a.rs"}),
    });
    state.apply(SessionEvent::MessageStart {
        message: identified("seg2", ContentBlock::Text("after tool".into())),
    });
    let steered = user_msg("u2", "steered redirect");
    state.apply(SessionEvent::EntryAppended {
        entry: entry("u2", Some("u1"), steered.clone()),
    });
    state.apply(SessionEvent::MessageUpdate {
        delta: MessageDelta::Text {
            index: 0,
            delta: " continued".into(),
        },
    });
    state.apply(SessionEvent::MessageStart {
        message: identified("seg3", ContentBlock::Text("post steer reply".into())),
    });

    let assert_ordered = |p: &Presentation, label: &str| {
        let texts = prose_rows(p);
        let pos = |needle: &str| {
            texts
                .iter()
                .position(|text| text == needle)
                .unwrap_or_else(|| panic!("{label}: missing {needle:?} in {texts:?}"))
        };
        let u1 = pos("initial prompt");
        let seg1 = pos("before tool");
        let seg2 = texts
            .iter()
            .position(|text| text.starts_with("after tool"))
            .unwrap_or_else(|| panic!("{label}: missing seg2 in {texts:?}"));
        let u2 = pos("steered redirect");
        let seg3 = pos("post steer reply");
        assert!(
            u1 < seg1 && seg1 < seg2 && seg2 < u2 && u2 < seg3,
            "{label}: wrong order u1={u1} seg1={seg1} seg2={seg2} u2={u2} seg3={seg3}; rows={texts:?}"
        );
        let tool_pos = p.tool_rows[0].0;
        let seg1_row = p
            .rows
            .iter()
            .position(|row| row_text(row) == "before tool")
            .unwrap();
        let seg2_row = p
            .rows
            .iter()
            .position(|row| row_text(row).starts_with("after tool"))
            .unwrap();
        let u2_row = p
            .rows
            .iter()
            .position(|row| row_text(row) == "steered redirect")
            .unwrap();
        assert!(
            seg1_row < tool_pos && tool_pos < seg2_row && seg2_row < u2_row,
            "{label}: tool row misplaced seg1={seg1_row} tool={tool_pos} seg2={seg2_row} u2={u2_row}"
        );
    };

    presentation.update_read(observed(&state, 1), |_, _| true);
    assert_ordered(&presentation, "live mid-turn");
    assert!(matches!(
        presentation.rows.last().unwrap().body,
        DisplayBody::LiveWorkTimer
    ));

    let seg1_final = identified("seg1", ContentBlock::Text("before tool".into()));
    let seg2_final = identified("seg2", ContentBlock::Text("after tool continued".into()));
    let seg3_final = identified("seg3", ContentBlock::Text("post steer reply".into()));
    state.apply(SessionEvent::MessageEnd {
        message: seg1_final.clone(),
    });
    state.apply(SessionEvent::MessageEnd {
        message: seg2_final.clone(),
    });
    state.apply(SessionEvent::MessageEnd {
        message: seg3_final.clone(),
    });
    state.apply_history_batch(
        HistoryBatch {
            entries: vec![
                entry("u1", None, initial),
                entry("seg1", Some("u1"), seg1_final),
                entry("seg2", Some("seg1"), seg2_final),
                entry("u2", Some("seg2"), steered),
                entry("seg3", Some("u2"), seg3_final),
            ],
            leaf_id: Some("seg3".into()),
            usage: None,
            hooks: vec![],
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );
    presentation.update_read(observed(&state, 2), |_, _| true);
    let final_texts = prose_rows(&presentation);
    let fpos = |needle: &str| final_texts.iter().position(|t| t == needle).unwrap();
    assert!(
        fpos("initial prompt") < fpos("before tool")
            && fpos("before tool") < fpos("after tool continued")
            && fpos("after tool continued") < fpos("steered redirect")
            && fpos("steered redirect") < fpos("post steer reply"),
        "post-history order broken: {final_texts:?}"
    );
}
