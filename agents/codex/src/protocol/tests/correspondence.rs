use octarium_domain::{ActivityState, ConversationPhase, ConversationState, TimelineItem};

use super::*;

fn notify(
    p: &mut Projection,
    state: &mut ConversationState,
    method: &str,
    turn: &str,
    item: Value,
) -> Vec<SessionEvent> {
    let events = p
        .notification(
            method,
            &json!({"threadId":"thread","turnId":turn,"item":item}),
        )
        .unwrap();
    for event in events.clone() {
        state.apply(event);
    }
    events
}
fn terminal(p: &mut Projection, state: &mut ConversationState, turn: &str, status: &str) {
    for event in p
        .notification(
            "turn/completed",
            &json!({"threadId":"thread","turn":{"id":turn,"status":status}}),
        )
        .unwrap()
    {
        state.apply(event);
    }
}

#[test]
fn output_only_snapshot_enters_as_one_completed_result() {
    let mut p = projection();
    let params = json!({"threadId":"thread","turnId":"turn","item":{"id":"result","type":"functionCallOutput","name":"tool","output":"returned body"}});
    let events = p.notification("item/started", &params).unwrap();
    assert!(
        !events.iter().any(|event| matches!(
            event,
            SessionEvent::ToolStart { .. } | SessionEvent::ToolEnd { .. }
        )),
        "an output-only record has no native call identity"
    );
    let history = p.history(None).unwrap();
    assert_eq!(history.entries.len(), 1);
    let SessionEntryKind::Message(message) = &history.entries[0].kind else {
        panic!("expected a completed result");
    };
    assert_eq!(message.state, Some(ActivityState::Succeeded));
    assert_eq!(message.plain_text(), "returned body");
    assert!(message.tool_call_id.is_none());
    assert!(p.items.is_empty());
    assert!(
        p.notification("item/completed", &params)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn terminal_tool_snapshot_enters_the_stream_as_completed() {
    for (status, exit_code, expected) in [
        ("completed", 0, ActivityState::Succeeded),
        ("failed", 7, ActivityState::Failed),
    ] {
        let mut p = projection();
        let item = json!({"id":"tool","type":"commandExecution","command":"work","status":status,"aggregatedOutput":"result","exitCode":exit_code,"durationMs":12});
        let params = json!({"threadId":"thread","turnId":"turn","item":item});
        let events = p.notification("item/started", &params).unwrap();
        assert!(
            events.iter().any(|event| matches!(event,
                SessionEvent::ToolEnd { state, .. } if *state == expected
            )),
            "an already terminal snapshot must not enter as Running: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, SessionEvent::ToolStart { .. }))
        );
        assert!(p.items.is_empty());
        assert_eq!(p.active_bytes, 0);
        assert_eq!(p.history(None).unwrap().entries.len(), 2);
        assert!(
            p.notification("item/completed", &params)
                .unwrap()
                .is_empty()
        );
    }

    let mut p = projection();
    let events = p.notification("item/started", &json!({"threadId":"thread","turnId":"turn","item":{"id":"active","type":"commandExecution","command":"work","status":"inProgress","aggregatedOutput":"partial output"}})).unwrap();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolStart { .. }))
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolEnd { .. }))
    );
    assert!(p.history(None).unwrap().entries.is_empty());
}

#[test]
fn interrupted_item_is_not_reconciled_with_identical_item_in_a_later_turn() {
    let mut p = projection();
    let mut state = ConversationState::default();
    let item = json!({"id":"same","type":"agentMessage","text":"same bytes"});
    notify(&mut p, &mut state, "item/started", "one", item.clone());
    terminal(&mut p, &mut state, "one", "interrupted");
    notify(&mut p, &mut state, "item/started", "two", item.clone());
    notify(&mut p, &mut state, "item/completed", "two", item);
    terminal(&mut p, &mut state, "two", "completed");
    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|row| matches!(row, TimelineItem::Message(message) if message.was_aborted()))
            .count(),
        1,
        "old partial has no canonical replacement in a different turn"
    );
    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|row| matches!(row, TimelineItem::HistoryMessage(_)))
            .count(),
        1
    );
}

#[test]
fn both_interleave_completion_orders_preserve_the_other_preview_and_exact_history() {
    for first in ["reason", "answer"] {
        let mut p = projection();
        let mut state = ConversationState::default();
        let reason = json!({"id":"reason","type":"reasoning","summary":["think"],"content":[]});
        let answer = json!({"id":"answer","type":"agentMessage","text":"answer"});
        notify(&mut p, &mut state, "item/started", "turn", reason.clone());
        notify(&mut p, &mut state, "item/started", "turn", answer.clone());
        let (first_item, second_item, remaining) = if first == "reason" {
            (reason, answer, ContentBlock::Text("answer".into()))
        } else {
            (answer, reason, ContentBlock::Thinking("think".into()))
        };
        notify(&mut p, &mut state, "item/completed", "turn", first_item);
        assert_eq!(
            state
                .streaming
                .as_ref()
                .and_then(|stream| stream.blocks.get(&0))
                .map(|block| block.to_content_block()),
            Some(remaining),
            "the other native item is still active: first={first}"
        );
        notify(&mut p, &mut state, "item/completed", "turn", second_item);
        assert!(state.streaming.is_none());
        assert_eq!(
            state
                .timeline
                .iter()
                .filter(|row| matches!(row, TimelineItem::HistoryMessage(_)))
                .count(),
            2
        );
        assert!(
            !state
                .timeline
                .iter()
                .any(|row| matches!(row, TimelineItem::Message(_))),
            "no orphaned live rows"
        );
    }
}

#[test]
fn completion_without_start_does_not_restart_unrelated_preview() {
    let mut p = projection();
    let mut state = ConversationState::default();
    notify(
        &mut p,
        &mut state,
        "item/started",
        "turn",
        json!({"id":"answer","type":"agentMessage","text":"active"}),
    );
    let events = notify(
        &mut p,
        &mut state,
        "item/completed",
        "turn",
        json!({"id":"other","type":"plan","text":"already completed"}),
    );
    assert!(!events.iter().any(|event| matches!(
        event,
        SessionEvent::MessageStart { .. } | SessionEvent::MessageEnd { .. }
    )));
    assert_eq!(
        state.streaming.as_ref().unwrap().blocks[&0].to_content_block(),
        ContentBlock::Text("active".into())
    );
}

#[test]
fn unfinished_tools_are_terminal_without_fabricated_canonical_results() {
    for status in ["failed", "interrupted"] {
        let mut p = projection();
        let mut state = ConversationState::default();
        notify(
            &mut p,
            &mut state,
            "item/started",
            "turn",
            json!({"id":"shell","type":"commandExecution","status":"inProgress","command":"work","cwd":"/fixture"}),
        );
        terminal(&mut p, &mut state, "turn", status);
        assert_eq!(
            state.activities.values().next().unwrap().state,
            ActivityState::Interrupted,
            "missing tool completion must not fabricate a tool outcome: {status}"
        );
        assert!(p.history(None).unwrap().entries.is_empty());
        assert!(p.items.is_empty());
        assert_eq!(p.active_bytes, 0);
        assert!(p.notification("item/completed", &json!({"threadId":"thread","turnId":"turn","item":{"id":"shell","type":"commandExecution","status":"completed","exitCode":0}})).is_err());
    }
}

#[test]
fn background_command_receipts_after_turn_completion_do_not_reopen_the_turn() {
    for next_turn in ["none", "running", "completed", "failed", "interrupted"] {
        let mut p = projection();
        let mut state = ConversationState::default();
        let started = json!({"id":"background","type":"commandExecution","status":"inProgress","command":"sleep 2; printf done","cwd":"/fixture"});
        notify(&mut p, &mut state, "item/started", "one", started.clone());
        terminal(&mut p, &mut state, "one", "completed");
        let id = crate::tools::key("thread", "one", "background");
        assert_eq!(state.activities[&id].state, ActivityState::Running);
        assert_eq!(state.phase, ConversationPhase::Settled);
        assert!(p.history(None).unwrap().entries.is_empty());
        if next_turn != "none" {
            notify(
                &mut p,
                &mut state,
                "item/started",
                "two",
                json!({"id":"answer","type":"agentMessage","text":"new turn"}),
            );
            if next_turn != "running" {
                terminal(&mut p, &mut state, "two", next_turn);
            }
        }
        assert_eq!(state.activities[&id].state, ActivityState::Running);
        let phase = state.phase.clone();
        let active_turn = p.turn.clone();
        assert!(notify(&mut p, &mut state, "item/started", "one", started.clone()).is_empty());
        assert_eq!(p.turn, active_turn);
        assert_eq!(state.phase, phase);
        let before_bytes = p.active_bytes;
        assert!(
            p.notification(
                "item/commandExecution/outputDelta",
                &json!({"threadId":"thread","turnId":"other","itemId":"background","delta":"late prior turn"}),
            )
            .is_err()
        );
        assert_eq!(p.active_bytes, before_bytes);
        assert!(
            p.notification(
                "item/fileChange/outputDelta",
                &json!({"threadId":"thread","turnId":"one","itemId":"background","delta":"bad"})
            )
            .is_err()
        );
        assert!(p.notification("item/completed", &json!({"threadId":"thread","turnId":"one","item":{"id":"background","type":"fileChange","status":"completed","changes":[]}})).is_err());
        assert!(
            p.notification(
                "item/completed",
                &json!({"threadId":"thread","turnId":"one","item":started})
            )
            .is_err()
        );
        assert_eq!(state.activities[&id].state, ActivityState::Running);
        let progress =
            json!({"threadId":"thread","turnId":"one","itemId":"background","delta":"done"});
        let events = p
            .notification("item/commandExecution/outputDelta", &progress)
            .unwrap();
        assert!(events.iter().any(|event| matches!(
            event,
            SessionEvent::ToolOutputUpdated {
                final_output: false,
                ..
            }
        )));
        for event in events {
            state.apply(event);
        }
        let mut completed = started;
        completed["status"] = json!("completed");
        completed["exitCode"] = json!(0);
        completed["aggregatedOutput"] = json!("done");
        let events = notify(
            &mut p,
            &mut state,
            "item/completed",
            "one",
            completed.clone(),
        );
        assert!(events.iter().any(|event| matches!(
            event,
            SessionEvent::ToolEnd {
                is_error: false,
                ..
            }
        )));
        assert!(!events.iter().any(|event| matches!(
            event,
            SessionEvent::AgentStart | SessionEvent::TurnStart | SessionEvent::AgentSettled
        )));
        assert_eq!(state.activities[&id].state, ActivityState::Succeeded);
        assert_eq!(state.phase, phase);
        assert_eq!(p.turn, active_turn);
        assert_eq!(
            p.active_bytes,
            serde_json::to_vec(&json!({"id":"answer","type":"agentMessage","text":"new turn"}))
                .unwrap()
                .len()
                * 2 // original start plus mutable preview
                * usize::from(next_turn == "running")
        );
        assert_eq!(p.history(None).unwrap().entries.len(), 2);
        assert!(notify(&mut p, &mut state, "item/completed", "one", completed).is_empty());
        assert!(p.notification("item/started", &json!({"threadId":"thread","turnId":"one","item":{"id":"new","type":"commandExecution"}})).is_err());
        assert!(p.notification("item/completed", &json!({"threadId":"thread","turnId":"one","item":{"id":"unowned","type":"commandExecution","status":"completed"}})).is_err());
        assert!(
            p.notification(
                "item/commandExecution/outputDelta",
                &json!({"threadId":"foreign","turnId":"one","itemId":"background","delta":"bad"})
            )
            .is_err()
        );
    }
}

#[test]
fn failed_background_command_receipt_keeps_the_reported_error_and_output() {
    let mut p = projection();
    let mut state = ConversationState::default();
    let mut item = json!({"id":"background","type":"commandExecution","status":"inProgress","command":"sleep 2; exit 7","cwd":"/fixture"});
    notify(&mut p, &mut state, "item/started", "one", item.clone());
    terminal(&mut p, &mut state, "one", "completed");
    item["status"] = json!("failed");
    item["exitCode"] = json!(7);
    item["aggregatedOutput"] = json!("reported failure");
    let events = notify(&mut p, &mut state, "item/completed", "one", item);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolEnd { is_error: true, .. }))
    );
    assert!(events.iter().any(|event| matches!(
        event,
        SessionEvent::ToolOutputUpdated {
            final_output: true,
            ..
        }
    )));
    let id = crate::tools::key("thread", "one", "background");
    assert_eq!(state.activities[&id].state, ActivityState::Failed);
    assert_eq!(state.phase, ConversationPhase::Settled);
    assert!(p.turn.is_none());
    assert!(p.items.is_empty());
    assert_eq!(p.active_bytes, 0);
    assert_eq!(p.history(None).unwrap().entries.len(), 2);
}

#[test]
fn hydrated_item_replay_never_restarts_a_turn() {
    let mut p = projection();
    let item = json!({"id":"answer","type":"agentMessage","text":"saved"});
    p.commit(&json!({"turnId":"old","item":item})).unwrap();
    let events = p
        .notification(
            "item/started",
            &json!({"threadId":"thread","turnId":"old","item":item}),
        )
        .unwrap();
    assert!(
        events.is_empty(),
        "covered lifecycle must be checked before starting a turn: {events:?}"
    );
    assert!(p.turn.is_none());
    let events = p
        .notification(
            "item/commandExecution/outputDelta",
            &json!({"threadId":"thread","turnId":"old","itemId":"answer","delta":"covered"}),
        )
        .unwrap();
    assert!(events.is_empty());
}

#[test]
fn contradictory_completion_does_not_discard_the_active_preview() {
    let mut p = projection();
    let mut state = ConversationState::default();
    notify(
        &mut p,
        &mut state,
        "item/started",
        "turn",
        json!({"id":"answer","type":"agentMessage","text":"observed"}),
    );
    assert!(
        p.notification(
            "item/completed",
            &json!({"threadId":"thread","turnId":"turn","item":{"id":"answer","type":"futureItem"}})
        )
        .is_err()
    );
    terminal(&mut p, &mut state, "turn", "interrupted");
    assert!(state.streaming.is_none());
    assert!(state.timeline.iter().any(|row| matches!(row, TimelineItem::Message(message) if message.was_aborted() && message.plain_text()=="observed")));
    assert!(p.history(None).unwrap().entries.is_empty());
}

#[test]
fn successful_turn_missing_item_receipt_retains_partial_but_does_not_invent_failure() {
    let mut p = projection();
    let mut state = ConversationState::default();
    notify(
        &mut p,
        &mut state,
        "item/started",
        "turn",
        json!({"id":"answer","type":"agentMessage","text":"observed partial"}),
    );
    terminal(&mut p, &mut state, "turn", "completed");
    assert_eq!(state.phase, ConversationPhase::Settled);
    assert!(p.history(None).unwrap().entries.is_empty());
    assert!(state.timeline.iter().any(|row| matches!(row, TimelineItem::Message(message) if message.plain_text()=="observed partial" && !message.was_failed())));
}
