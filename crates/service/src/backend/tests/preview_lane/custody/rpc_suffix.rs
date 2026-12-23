//! A correlated history response queued behind a refused preview head.
//!
//! A correlated read for an independent session can complete without freeing
//! a preview slot. An earlier envelope of the response's own session still
//! fences it.

use octarium_agent_protocol::HistoryAnchor;
use octarium_domain::session::history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind};

use super::*;
use crate::backend::tests::Harness;

fn retained_events(h: &Harness) -> Vec<AgentEnvelope> {
    h.worker
        .state
        .services
        .runtime
        .test_retained_events()
        .cloned()
        .collect()
}

#[test]
fn independent_history_response_can_pass_a_blocked_preview_head() {
    history_response_under_pressure(false, false, false, 0);
}

#[test]
fn an_earlier_event_from_the_read_session_prevents_overtaking() {
    history_response_under_pressure(true, false, false, 0);
}

#[test]
fn late_independent_history_response_completes_without_a_new_general_poll() {
    history_response_under_pressure(false, true, false, 0);
}

#[test]
fn late_history_response_waits_for_an_earlier_provider_event_in_its_session() {
    history_response_under_pressure(true, true, false, 0);
}

#[test]
fn late_history_response_completes_under_byte_pressure() {
    history_response_under_pressure(false, true, true, 0);
}

#[test]
fn independent_history_response_can_pass_more_than_one_scan_quantum() {
    history_response_under_pressure(false, false, false, 70);
}

fn history_response_under_pressure(
    earlier_same_session_event: bool,
    late: bool,
    byte_pressure: bool,
    padding: usize,
) {
    let mut h = harness();
    let preview = open_and_attach(&mut h, "rpc-suffix-preview");
    let canonical = open_and_attach(&mut h, "rpc-suffix-canonical");
    let preview_generation = h.worker.attached_generation(&preview).unwrap();
    let canonical_generation = h.worker.attached_generation(&canonical).unwrap();
    let cursor_before = h.worker.state.sessions.sessions[&canonical.session]
        .conversation()
        .last_entry_id
        .clone();
    let reads_before = h.command_count("get_entries");

    let receipt = h
        .worker
        .send_history_read(
            &canonical.session,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap()
        .expect("the history read is accepted while no preview head blocks the FIFO");
    assert_eq!(
        h.command_count("get_entries"),
        reads_before + 1,
        "the canonical read is sent exactly once"
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .test_pending_command(&canonical.session, &receipt)
            .is_some(),
        "the accepted read keeps its exact pending receipt"
    );

    let cap = if byte_pressure {
        1
    } else {
        PREVIEW_COUNT_LIMIT
    };
    let bodies: Vec<String> = if byte_pressure {
        vec!["p".repeat(8 * 1024 * 1024), "refused".into()]
    } else {
        (0..=cap)
            .map(|index| format!("rpc-suffix-preview-{index}"))
            .collect()
    };
    let starts: Vec<AgentEnvelope> = bodies
        .iter()
        .enumerate()
        .map(|(index, body)| start_envelope(&preview, preview_generation, index, body.clone()))
        .collect();
    let refused_head = starts[cap].clone();
    let suffix =
        vec![preview_envelope(&preview, preview_generation, SessionEvent::AgentStart); padding];

    let mut canonical_message = message("rpc-suffix canonical");
    canonical_message.source_entry_id = Some("rpc-suffix-native".into());
    let batch = HistoryBatch {
        entries: vec![SessionEntry {
            meta: EntryMeta::new(
                Some("rpc-suffix-native".into()),
                None,
                None,
                canonical_message.raw.clone(),
            ),
            kind: SessionEntryKind::Message(canonical_message),
        }],
        leaf_id: Some("rpc-suffix-native".into()),
        usage: None,
        hooks: Vec::new(),
        hook_retention: None,
    };
    let response = AgentEnvelope {
        session_id: canonical.session.clone(),
        generation: canonical_generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Response(Box::new(AgentResponse {
            id: Some(receipt.clone()),
            command: Some(SessionOperation::ReadHistory),
            success: true,
            error: None,
            payload: ResponsePayload::History(Some(batch)),
            selection_metadata: None,
            output: None,
        })),
    };

    let earlier = preview_envelope(&canonical, canonical_generation, SessionEvent::AgentStart);
    {
        let mut trace = h.trace.lock().unwrap();
        trace.neutral_events.extend(starts.iter().cloned());
        trace.neutral_events.extend(suffix.iter().cloned());
        if !late {
            if earlier_same_session_event {
                trace.neutral_events.push(earlier.clone());
            }
            trace.neutral_events.push(response.clone());
        }
    }
    h.drain_runtime();
    if late {
        assert_eq!(retained_events(&h), vec![refused_head.clone()]);
        {
            let mut trace = h.trace.lock().unwrap();
            if earlier_same_session_event {
                trace.neutral_events.push(earlier.clone());
            }
            trace.neutral_events.push(response.clone());
        }
        h.drain_runtime();
        assert_eq!(
            h.trace.lock().unwrap().neutral_events.len(),
            if earlier_same_session_event { 2 } else { 0 }
        );
    }
    if padding != 0 {
        // A later frame may continue scanning; the refused head stays put.
        h.drain_runtime();
    }
    let mut expected_queue = vec![refused_head];
    expected_queue.extend(suffix);
    if earlier_same_session_event && !late {
        expected_queue.extend([earlier, response]);
    }

    for pump in 0..3 {
        if pump > 0 {
            h.drain_runtime();
        }
        assert_eq!(
            preview_count(&h, &preview),
            cap,
            "pump {pump}: the refused head admits no draft beyond the cap"
        );
        assert_each_body_owned_once(&bodies, &text_owners(&h, &preview));
        assert_eq!(
            retained_events(&h),
            expected_queue,
            "pump {pump}: exact retained envelopes remain in order"
        );
        assert_eq!(
            h.worker.state.sessions.sessions[&canonical.session]
                .conversation()
                .last_entry_id
                .as_deref(),
            if earlier_same_session_event {
                cursor_before.as_deref()
            } else {
                Some("rpc-suffix-native")
            },
            "pump {pump}: only an independent reply may advance the cursor"
        );
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .test_pending_command(&canonical.session, &receipt)
                .is_some(),
            earlier_same_session_event,
            "pump {pump}: only normal routing retires the exact receipt"
        );
    }

    let commands_before_end = h.trace.lock().unwrap().commands.len();
    let mut released = message(&bodies[0]);
    released.producer_message_id = Some("producer-0".into());
    let released = preview_envelope(
        &preview,
        preview_generation,
        SessionEvent::MessageEnd { message: released },
    );
    assert_eq!(
        h.worker
            .state
            .sessions
            .get_mut(&preview.session)
            .unwrap()
            .route_runtime_event(released),
        octarium_sessions::resource::RoutedEvent::Applied
    );
    assert_eq!(
        h.trace.lock().unwrap().commands.len(),
        commands_before_end,
        "the controlled End issues no command"
    );
    assert_eq!(
        preview_count(&h, &preview),
        cap - 1,
        "the controlled End alone frees one preview slot"
    );

    h.drain_runtime();
    if late && earlier_same_session_event {
        h.drain_runtime();
    }

    assert!(
        retained_events(&h).is_empty(),
        "the pump drains the previously blocked suffix"
    );
    assert_eq!(
        preview_count(&h, &preview),
        cap,
        "the previously refused head becomes the next admitted draft"
    );
    assert_each_body_owned_once(&bodies, &text_owners(&h, &preview));
    assert!(
        h.worker
            .state
            .services
            .runtime
            .test_pending_command(&canonical.session, &receipt)
            .is_none(),
        "the unblocked history response consumes its exact receipt"
    );

    let conversation = h.worker.state.sessions.sessions[&canonical.session].conversation();
    assert_eq!(
        conversation.last_entry_id.as_deref(),
        Some("rpc-suffix-native"),
        "the history response advances the cursor only after it is delivered"
    );
    assert_eq!(
        conversation.leaf_id.as_deref(),
        Some("rpc-suffix-native"),
        "the history response applies its claimed leaf"
    );
    let history_rows: Vec<_> = conversation
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::HistoryMessage(message) => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(
        history_rows.len(),
        1,
        "the canonical history projects exactly one history row"
    );
    assert_eq!(
        history_rows[0].source_entry_id.as_deref(),
        Some("rpc-suffix-native"),
        "the history row keeps its exact source entry"
    );
    assert_eq!(
        history_rows[0].blocks,
        vec![ContentBlock::Text("rpc-suffix canonical".into())],
        "the history row keeps the canonical text"
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads_before + 1,
        "the response and the controlled End issue no new history read"
    );
    assert_eq!(
        h.trace.lock().unwrap().commands.len(),
        commands_before_end,
        "the response and the controlled End issue no new command"
    );

    h.drain_runtime();
    let conversation = h.worker.state.sessions.sessions[&canonical.session].conversation();
    let history_rows = conversation
        .timeline
        .iter()
        .filter(|item| matches!(item, TimelineItem::HistoryMessage(_)))
        .count();
    assert_eq!(
        history_rows, 1,
        "a re-pump must not duplicate the delivered history row"
    );
    assert!(
        retained_events(&h).is_empty(),
        "a re-pump leaves nothing retained"
    );
}
