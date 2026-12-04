use super::*;

#[test]
fn returned_result_enters_the_stream_completed_with_its_actual_content() {
    for output in [
        json!("returned body, process still running"),
        json!([{"type":"input_text","text":"returned body"}]),
    ] {
        let mut p = projection();
        p.notification("item/started", &json!({"threadId":"thread","turnId":"turn","item":{"id":"call","type":"commandExecution","command":"work","status":"inProgress","aggregatedOutput":"older partial","processId":"42"}})).unwrap();
        let receipt = json!({"threadId":"thread","turnId":"turn","item":{"type":"function_call_output","call_id":"call","output":output}});
        let events = p
            .notification("rawResponseItem/completed", &receipt)
            .unwrap();
        let expected = if output.is_string() {
            json!([{"type":"text","text":output}])
        } else {
            output
        };
        assert!(events.iter().any(|event| matches!(event,
            SessionEvent::ToolEnd { state: octarium_domain::ActivityState::Succeeded, result, execution_duration: None, .. }
                if result["content"] == expected
        )), "the returned result must carry its own content and completion state: {events:?}");
        assert!(
            p.notification("rawResponseItem/completed", &receipt)
                .unwrap()
                .is_empty()
        );
        assert_eq!(p.items.len(), 1, "process exit remains independently owned");
        assert!(p.history(None).unwrap().entries.is_empty());
    }
}

#[test]
fn returned_command_invocation_finishes_before_its_background_process() {
    let mut p = projection();
    let mut state = octarium_domain::ConversationState::default();
    let start = json!({"threadId":"thread","turnId":"turn","item":{"id":"call","type":"commandExecution","command":"sleep 12; printf done","status":"inProgress","processId":"42"}});
    for event in p.notification("item/started", &start).unwrap() {
        state.apply(event);
    }
    let visible = |state: &octarium_domain::ConversationState| {
        use octarium_api::{BackendId, SessionKey, WorkspaceKey, snapshots::SessionSnapshot};
        use octarium_domain::{RuntimeState, SessionId, SessionSummary, workspace::WorkspaceId};
        let id = SessionId::new("window-probe");
        let snapshot = SessionSnapshot {
            key: SessionKey {
                workspace: WorkspaceKey {
                    backend: BackendId::parse("local").unwrap(),
                    workspace: WorkspaceId::new(),
                },
                session: id.clone(),
            },
            summary: SessionSummary {
                id,
                session_file: None,
                workspace_root: "/tmp".into(),
                name: None,
                name_display: None,
                first_message: None,
                last_activity: 0,
                runtime_state: RuntimeState::Idle,
                unread_activity: false,
            },
            opening: None,
            generation: Some(1),
            input_capabilities: None,
            permissions: vec![],
            permission_timeout: None,
            commands: None,
            transition_prepared: false,
            extension_request_version: None,
            editor_text: None,
            revision: 1,
            transcript: Default::default(),
            conversation: state.into(),
            reading_window: None,
            read_state: Default::default(),
            settings: Default::default(),
            runtime: RuntimeState::Idle,
            queue: vec![],
            queue_state: None,
        };
        snapshot
            .windowed(300)
            .conversation
            .activities
            .keys()
            .cloned()
            .collect::<Vec<_>>()
    };
    let tool = crate::tools::key("thread", "turn", "call");
    assert_eq!(visible(&state), std::slice::from_ref(&tool));
    let receipt = json!({"threadId":"thread","turnId":"turn","item":{"type":"function_call_output","call_id":"call","output":"Process running with session ID 42"}});
    let events = p
        .notification("rawResponseItem/completed", &receipt)
        .unwrap();
    assert!(
        events.iter().any(|event| matches!(
            event,
            SessionEvent::ToolEnd {
                state: octarium_domain::ActivityState::Succeeded,
                execution_duration: None,
                ..
            }
        )),
        "a returned invocation must finish without waiting for process exit"
    );
    for event in events {
        state.apply(event);
    }
    assert_eq!(
        state.activities.values().next().unwrap().state,
        octarium_domain::ActivityState::Succeeded
    );
    assert_eq!(
        visible(&state),
        std::slice::from_ref(&tool),
        "invocation return is not process exit"
    );
    assert_eq!(p.items.len(), 1, "retain the background process owner");
    assert!(
        p.notification("rawResponseItem/completed", &receipt)
            .unwrap()
            .is_empty()
    );
    assert!(
        p.history(None).unwrap().entries.is_empty(),
        "returning is not a canonical process exit"
    );

    let poll =
        json!({"threadId":"thread","turnId":"turn","itemId":"call","processId":"42","stdin":""});
    for event in p
        .notification("item/commandExecution/terminalInteraction", &poll)
        .unwrap()
    {
        state.apply(event);
    }
    let activity = state.activities.values().next().unwrap();
    assert_eq!(activity.state, octarium_domain::ActivityState::Succeeded);
    assert_eq!(
        activity.presentation.as_ref().unwrap().state,
        Some(octarium_domain::ActivityState::Succeeded)
    );
    for event in p
        .notification(
            "item/commandExecution/outputDelta",
            &json!({"threadId":"thread","turnId":"turn","itemId":"call","delta":"later output"}),
        )
        .unwrap()
    {
        state.apply(event);
    }
    assert_eq!(
        state
            .activities
            .values()
            .next()
            .unwrap()
            .output
            .as_ref()
            .unwrap(),
        &[ContentBlock::Text("later output".into())]
    );
    let exit = json!({"threadId":"thread","turnId":"turn","item":{"id":"call","type":"commandExecution","command":"sleep 12; printf done","status":"failed","exitCode":7,"durationMs":12000,"aggregatedOutput":"later output"}});
    for event in p.notification("item/completed", &exit).unwrap() {
        state.apply(event);
    }
    assert_eq!(state.activities.len(), 1);
    assert_eq!(visible(&state), [tool]);
    assert!(
        state
            .activities
            .values()
            .all(|activity| !activity.awaiting_process_exit)
    );
    assert_eq!(
        state.activities.values().next().unwrap().state,
        octarium_domain::ActivityState::Failed
    );
    assert!(p.items.is_empty());
    assert_eq!(p.active_bytes, 0);
    assert!(
        p.notification("rawResponseItem/completed", &receipt)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn raw_output_receipts_require_the_exact_observed_command_owner() {
    let mut p = projection();
    assert!(
        p.notification(
            "rawResponse/completed",
            &json!({"threadId":"thread","turnId":"turn","responseId":"response","usage":{}})
        )
        .unwrap()
        .is_empty()
    );
    p.notification("item/started", &json!({"threadId":"thread","turnId":"turn","item":{"id":"call","type":"commandExecution","command":"original","status":"inProgress"}})).unwrap();
    for item in [
        json!({"type":"message","role":"system","content":[{"type":"input_text","text":"must not enter the transcript"}]}),
        json!({"type":"function_call_output","call_id":null,"output":"done"}),
        json!({"type":"function_call_output","call_id":"unknown","output":"done"}),
    ] {
        assert!(
            p.notification(
                "rawResponseItem/completed",
                &json!({"threadId":"thread","turnId":"turn","item":item})
            )
            .unwrap()
            .is_empty()
        );
    }
    assert!(p.notification("rawResponseItem/completed", &json!({"threadId":"thread","turnId":"other","item":{"type":"function_call_output","call_id":"call","output":"done"}})).unwrap().is_empty());
    assert!(p.notification("rawResponseItem/completed", &json!({"threadId":"foreign","turnId":"turn","item":{"type":"function_call_output","call_id":"call","output":"done"}})).is_err());
}

#[test]
fn terminal_interactions_update_the_original_command_without_changing_input_or_output() {
    let mut p = projection();
    let mut state = octarium_domain::ConversationState::default();
    let start = json!({"threadId":"thread","turnId":"turn","item":{"id":"command","type":"commandExecution","command":"original","cwd":"/fixture","source":"unifiedExecStartup","processId":"42","status":"inProgress"}});
    for event in p.notification("item/started", &start).unwrap() {
        state.apply(event);
    }
    let invocation = state
        .activities
        .values()
        .next()
        .unwrap()
        .invocation_args
        .clone()
        .unwrap();
    let output =
        json!({"threadId":"thread","turnId":"turn","itemId":"command","delta":"actual output"});
    for event in p
        .notification("item/commandExecution/outputDelta", &output)
        .unwrap()
    {
        state.apply(event);
    }
    for input in ["", "yes\n"] {
        let params = json!({"threadId":"thread","turnId":"turn","itemId":"command","processId":"42","stdin":input});
        let events = p
            .notification("item/commandExecution/terminalInteraction", &params)
            .unwrap();
        assert!(matches!(
            events.as_slice(),
            [SessionEvent::ToolPresentationUpdated { .. }]
        ));
        for event in events {
            state.apply(event);
        }
        assert_eq!(state.activities.len(), 1);
        let activity = state.activities.values().next().unwrap();
        assert!(std::sync::Arc::ptr_eq(
            activity.invocation_args.as_ref().unwrap(),
            &invocation
        ));
        assert_eq!(
            activity.output.as_ref().unwrap(),
            &[ContentBlock::Text("actual output".into())]
        );
        assert_eq!(activity.state, octarium_domain::ActivityState::Running);
        let facts = activity.presentation.as_ref().unwrap();
        assert_eq!(facts.command.as_deref(), Some("original"));
        assert_eq!(
            facts.terminal.as_ref().unwrap().last_input.as_deref(),
            Some(input)
        );
    }
    for event in p
        .notification(
            "turn/completed",
            &json!({"threadId":"thread","turn":{"id":"turn","status":"completed"}}),
        )
        .unwrap()
    {
        state.apply(event);
    }
    let poll =
        json!({"threadId":"thread","turnId":"turn","itemId":"command","processId":"42","stdin":""});
    for event in p
        .notification("item/commandExecution/terminalInteraction", &poll)
        .unwrap()
    {
        state.apply(event);
    }
    let complete = json!({"threadId":"thread","turnId":"turn","item":{"id":"command","type":"commandExecution","command":"original","cwd":"/fixture","processId":"42","status":"completed","exitCode":0,"aggregatedOutput":"final output"}});
    for event in p.notification("item/completed", &complete).unwrap() {
        state.apply(event);
    }
    assert_eq!(state.activities.len(), 1);
    let activity = state.activities.values().next().unwrap();
    assert_eq!(activity.state, octarium_domain::ActivityState::Succeeded);
    assert_eq!(
        activity
            .presentation
            .as_ref()
            .unwrap()
            .terminal
            .as_ref()
            .unwrap()
            .last_input
            .as_deref(),
        Some("")
    );
    assert_eq!(
        activity.output.as_ref().unwrap(),
        &[ContentBlock::Text("final output".into())]
    );
    assert!(p.terminals.is_empty());
    assert_eq!(p.active_bytes, 0);
    let history = p.history(None).unwrap();
    assert_eq!(history.entries.len(), 2);
    for entry in history.entries {
        let SessionEntryKind::Message(message) = entry.kind else {
            panic!("message")
        };
        let facts = message
            .result_presentation
            .as_ref()
            .or_else(|| message.tool_presentations.values().next())
            .unwrap();
        assert_eq!(
            facts.terminal.as_ref().unwrap().last_input.as_deref(),
            Some("")
        );
    }
    assert!(
        p.notification("item/commandExecution/terminalInteraction", &poll)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn first_terminal_handle_binds_later_observations_when_start_has_none() {
    let mut p = projection();
    p.notification("item/started", &json!({"threadId":"thread","turnId":"turn","item":{"id":"command","type":"commandExecution","command":"original","status":"inProgress"}})).unwrap();
    let mut poll = json!({"threadId":"thread","turnId":"turn","itemId":"command","processId":"first","stdin":""});
    p.notification("item/commandExecution/terminalInteraction", &poll)
        .unwrap();
    let bytes = p.active_bytes;
    poll["processId"] = json!("other");
    assert!(
        p.notification("item/commandExecution/terminalInteraction", &poll)
            .is_err()
    );
    assert_eq!(p.active_bytes, bytes);
    assert_eq!(p.terminals.values().next().unwrap()["processId"], "first");
}

#[test]
fn terminal_identity_and_payload_bounds_fail_without_mutating_the_command() {
    let mut p = projection();
    p.notification("item/started", &json!({"threadId":"thread","turnId":"turn","item":{"id":"command","type":"commandExecution","command":"original","processId":"42","status":"inProgress"}})).unwrap();
    let original_bytes = p.active_bytes;
    for changes in [
        json!({"threadId":"foreign"}),
        json!({"turnId":"other"}),
        json!({"itemId":"other"}),
        json!({"processId":"wrong"}),
        json!({"stdin":null}),
        json!({"stdin":"x".repeat(65536)}),
    ] {
        let mut params = json!({"threadId":"thread","turnId":"turn","itemId":"command","processId":"42","stdin":""});
        params
            .as_object_mut()
            .unwrap()
            .extend(changes.as_object().unwrap().clone());
        assert!(
            p.notification("item/commandExecution/terminalInteraction", &params)
                .is_err()
        );
        assert_eq!(p.active_bytes, original_bytes);
        assert!(p.terminals.is_empty());
    }
}

#[test]
fn cross_turn_stdin_preserves_original_command_and_late_terminal_receipt() {
    for (status, exit, expected) in [
        ("completed", 0, octarium_domain::ActivityState::Succeeded),
        ("failed", 1, octarium_domain::ActivityState::Failed),
        ("declined", 0, octarium_domain::ActivityState::Cancelled),
    ] {
        let mut p = projection();
        let mut state = octarium_domain::ConversationState::default();
        let start = json!({"threadId":"thread","turnId":"original","item":{"id":"command","type":"commandExecution","command":"original invocation","processId":"42","status":"inProgress"}});
        for event in p.notification("item/started", &start).unwrap() {
            state.apply(event);
        }
        for event in p
            .notification(
                "turn/completed",
                &json!({"threadId":"thread","turn":{"id":"original","status":"completed"}}),
            )
            .unwrap()
        {
            state.apply(event);
        }
        assert_eq!(
            state.activities.values().next().unwrap().state,
            octarium_domain::ActivityState::Running
        );
        p.notification(
            "turn/started",
            &json!({"threadId":"thread","turn":{"id":"polling"}}),
        )
        .unwrap();
        let poll = json!({"threadId":"thread","turnId":"polling","itemId":"command","processId":"42","stdin":"yes\n"});
        let events = p
            .notification("item/commandExecution/terminalInteraction", &poll)
            .unwrap();
        let original_id = crate::tools::key("thread", "original", "command");
        assert!(
            matches!(events.as_slice(), [SessionEvent::ToolPresentationUpdated { tool_call_id, .. }] if tool_call_id == &original_id)
        );
        for event in events {
            state.apply(event);
        }
        assert_eq!(
            p.terminals[&("original".into(), "command".into())],
            poll,
            "retain exact polling envelope"
        );
        let output = json!({"threadId":"thread","turnId":"original","itemId":"command","delta":"late output"});
        for event in p
            .notification("item/commandExecution/outputDelta", &output)
            .unwrap()
        {
            state.apply(event);
        }
        let complete = json!({"threadId":"thread","turnId":"original","item":{"id":"command","type":"commandExecution","command":"original invocation","processId":"42","status":status,"exitCode":exit,"durationMs":12,"aggregatedOutput":"final output"}});
        let events = p.notification("item/completed", &complete).unwrap();
        assert!(events.iter().any(|event| matches!(event, SessionEvent::ToolEnd { tool_call_id, state, result, .. } if tool_call_id == &original_id && state == &expected && result["exitCode"] == exit)));
        for event in events {
            state.apply(event);
        }
        assert_eq!(p.turn.as_deref(), Some("polling"));
        assert_eq!(state.activities.len(), 1, "stdin never allocates a command");
        let activity = &state.activities[&original_id];
        assert_eq!(activity.state, expected);
        assert_eq!(
            activity.output.as_ref().unwrap(),
            &[ContentBlock::Text("final output".into())]
        );
        let history = p.history(None).unwrap();
        assert_eq!(history.entries.len(), 2);
        for entry in &history.entries {
            let SessionEntryKind::Message(message) = &entry.kind else {
                panic!("message")
            };
            assert_eq!(message.state, Some(expected));
            let facts = message
                .result_presentation
                .as_ref()
                .or_else(|| message.tool_presentations.get(&original_id))
                .unwrap();
            assert_eq!(facts.state, Some(expected));
            assert_eq!(
                facts.terminal.as_ref().unwrap().last_input.as_deref(),
                Some("yes\n")
            );
            assert_eq!(message.raw.value()["item"]["exitCode"], exit);
            assert_eq!(message.raw.value()["item"]["durationMs"], 12);
            if message.role == MessageRole::ToolResult {
                assert_eq!(message.tool_call_id.as_deref(), Some(original_id.as_str()));
                assert_eq!(message.blocks, *activity.output.as_ref().unwrap());
            }
        }
        assert!(
            p.notification("item/commandExecution/terminalInteraction", &poll)
                .unwrap()
                .is_empty(),
            "completed command cannot reopen on a late cross-turn input"
        );
        assert!(p.terminals.is_empty());
    }
}

#[test]
fn cross_turn_stdin_requires_unique_exact_item_and_bound_process() {
    let mut p = projection();
    p.notification("item/started", &json!({"threadId":"thread","turnId":"original","item":{"id":"command","type":"commandExecution","command":"original","processId":"42","status":"inProgress"}})).unwrap();
    p.notification(
        "turn/completed",
        &json!({"threadId":"thread","turn":{"id":"original","status":"completed"}}),
    )
    .unwrap();
    p.notification(
        "turn/started",
        &json!({"threadId":"thread","turn":{"id":"polling"}}),
    )
    .unwrap();
    let poll = json!({"threadId":"thread","turnId":"polling","itemId":"command","processId":"42","stdin":""});
    for changes in [
        json!({"turnId":"unowned"}),
        json!({"processId":"wrong"}),
        json!({"itemId":"wrong"}),
    ] {
        let mut invalid = poll.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .extend(changes.as_object().unwrap().clone());
        assert!(
            p.notification("item/commandExecution/terminalInteraction", &invalid)
                .is_err()
        );
        assert!(p.terminals.is_empty());
    }
    p.notification("item/started", &json!({"threadId":"thread","turnId":"polling","item":{"id":"unbound","type":"commandExecution","command":"unbound","status":"inProgress"}})).unwrap();
    p.notification(
        "turn/completed",
        &json!({"threadId":"thread","turn":{"id":"polling","status":"completed"}}),
    )
    .unwrap();
    p.notification(
        "turn/started",
        &json!({"threadId":"thread","turn":{"id":"new"}}),
    )
    .unwrap();
    let unbound =
        json!({"threadId":"thread","turnId":"new","itemId":"unbound","processId":"42","stdin":""});
    assert!(
        p.notification("item/commandExecution/terminalInteraction", &unbound)
            .is_err()
    );
    p.notification("item/started", &json!({"threadId":"thread","turnId":"new","item":{"id":"command","type":"commandExecution","command":"different invocation","processId":"42","status":"inProgress"}})).unwrap();
    let bytes = p.active_bytes;
    assert!(
        p.notification("item/commandExecution/terminalInteraction", &poll)
            .is_err(),
        "ambiguous native item/process pair is not ownership"
    );
    assert_eq!(p.active_bytes, bytes);
    assert!(p.terminals.is_empty());
}

#[test]
fn write_stdin_failure_diagnostic_does_not_supply_a_command_completion_receipt() {
    let mut p = projection();
    let mut state = octarium_domain::ConversationState::default();
    for event in p.notification("item/started", &json!({"threadId":"thread","turnId":"turn","item":{"id":"command","type":"commandExecution","command":"original","processId":"42","status":"inProgress"}})).unwrap() { state.apply(event); }
    for event in p
        .notification(
            "turn/completed",
            &json!({"threadId":"thread","turn":{"id":"turn","status":"completed"}}),
        )
        .unwrap()
    {
        state.apply(event);
    }
    let message =
        "write_stdin failed: Unified exec process failed: Operation not permitted (os error 1)";
    let events = p.notification("error", &json!({"threadId":"thread","turnId":"turn","error":{"message":message},"willRetry":false})).unwrap();
    assert!(
        matches!(events.as_slice(), [SessionEvent::Diagnostic { message: actual, .. }] if actual == message)
    );
    for event in events {
        state.apply(event);
    }
    assert_eq!(
        state.activities.values().next().unwrap().state,
        octarium_domain::ActivityState::Running
    );
    assert!(p.history(None).unwrap().entries.is_empty());
    assert!(p.items.contains_key(&("turn".into(), "command".into())));
}

#[test]
fn cross_turn_stdin_uses_first_bound_handle_and_preserves_evidence_on_capacity_refusal() {
    let mut p = projection();
    p.notification("item/started", &json!({"threadId":"thread","turnId":"original","item":{"id":"command","type":"commandExecution","command":"original","status":"inProgress"}})).unwrap();
    let first = json!({"threadId":"thread","turnId":"original","itemId":"command","processId":"42","stdin":"first"});
    p.notification("item/commandExecution/terminalInteraction", &first)
        .unwrap();
    p.notification(
        "turn/completed",
        &json!({"threadId":"thread","turn":{"id":"original","status":"completed"}}),
    )
    .unwrap();
    p.notification(
        "turn/started",
        &json!({"threadId":"thread","turn":{"id":"polling"}}),
    )
    .unwrap();
    let poll = json!({"threadId":"thread","turnId":"polling","itemId":"command","processId":"42","stdin":"longer input"});
    let key = ("original".into(), "command".into());
    let bytes = p.active_bytes;
    p.active_bytes = MAX_HISTORY;
    assert!(
        p.notification("item/commandExecution/terminalInteraction", &poll)
            .is_err()
    );
    assert_eq!(p.active_bytes, MAX_HISTORY);
    assert_eq!(p.terminals[&key], first);
    p.active_bytes = bytes;
    p.notification("item/commandExecution/terminalInteraction", &poll)
        .unwrap();
    assert_eq!(p.terminals[&key], poll);
    let bytes = p.active_bytes;
    let complete = json!({"threadId":"thread","turnId":"original","item":{"id":"command","type":"commandExecution","command":"original","status":"completed","exitCode":0,"aggregatedOutput":"final output"}});
    p.history_bytes = MAX_HISTORY;
    assert!(p.notification("item/completed", &complete).is_err());
    assert_eq!(p.active_bytes, bytes);
    assert_eq!(p.terminals[&key], poll);
    assert!(p.items.contains_key(&key));
    assert!(!p.committed.contains(&key));
    p.history_bytes = 0;
    p.notification("item/completed", &complete).unwrap();
    assert_eq!(p.active_bytes, 0);
    assert!(p.terminals.is_empty());
    assert!(
        p.notification("item/commandExecution/terminalInteraction", &poll)
            .unwrap()
            .is_empty(),
        "committed owner can be bound by the retained first-handle sidecar"
    );
}

#[test]
fn first_cross_turn_stdin_after_completion_uses_original_start_process_binding() {
    let mut p = projection();
    let mut state = octarium_domain::ConversationState::default();
    for event in p.notification("item/started", &json!({"threadId":"thread","turnId":"original","item":{"id":"command","type":"commandExecution","command":"original","processId":"42","status":"inProgress"}})).unwrap() { state.apply(event); }
    p.notification(
        "turn/completed",
        &json!({"threadId":"thread","turn":{"id":"original","status":"completed"}}),
    )
    .unwrap();
    p.notification(
        "turn/started",
        &json!({"threadId":"thread","turn":{"id":"polling"}}),
    )
    .unwrap();
    let item = json!({"id":"command","type":"commandExecution","command":"original","status":"completed","exitCode":0,"aggregatedOutput":"final output"});
    for event in p
        .notification(
            "item/completed",
            &json!({"threadId":"thread","turnId":"original","item":item}),
        )
        .unwrap()
    {
        state.apply(event);
    }
    assert_eq!(p.active_bytes, 0);
    assert!(p.terminals.is_empty(), "no prior terminal interaction");
    assert_eq!(
        p.records[0]["item"], item,
        "native completion is not rewritten"
    );
    let before = p.history(None).unwrap().entries;
    let bytes = p.history_bytes;
    let poll = json!({"threadId":"thread","turnId":"polling","itemId":"command","processId":"42","stdin":"late"});
    assert!(
        p.notification("item/commandExecution/terminalInteraction", &poll)
            .unwrap()
            .is_empty()
    );
    assert_eq!(p.turn.as_deref(), Some("polling"));
    assert_eq!(p.history(None).unwrap().entries, before);
    assert_eq!(p.history_bytes, bytes);
    assert_eq!(p.active_bytes, 0);
    assert!(p.terminals.is_empty());
    assert_eq!(state.activities.len(), 1);
    assert_eq!(
        state.activities.values().next().unwrap().state,
        octarium_domain::ActivityState::Succeeded
    );
    let mut wrong = poll.clone();
    wrong["processId"] = json!("wrong");
    assert!(
        p.notification("item/commandExecution/terminalInteraction", &wrong)
            .is_err()
    );
    p.notification("item/started", &json!({"threadId":"thread","turnId":"polling","item":{"id":"command","type":"commandExecution","command":"other","processId":"42","status":"inProgress"}})).unwrap();
    p.notification(
        "turn/completed",
        &json!({"threadId":"thread","turn":{"id":"polling","status":"completed"}}),
    )
    .unwrap();
    p.notification(
        "turn/started",
        &json!({"threadId":"thread","turn":{"id":"new"}}),
    )
    .unwrap();
    let mut ambiguous = poll;
    ambiguous["turnId"] = json!("new");
    assert!(
        p.notification("item/commandExecution/terminalInteraction", &ambiguous)
            .is_err(),
        "retained committed binding participates in ambiguity refusal"
    );
}

#[test]
fn retained_start_process_commit_is_byte_bounded_atomic_and_not_hydratable() {
    let mut p = projection();
    p.notification("item/started", &json!({"threadId":"thread","turnId":"original","item":{"id":"command","type":"commandExecution","command":"original","processId":"42","status":"inProgress"}})).unwrap();
    p.notification(
        "turn/completed",
        &json!({"threadId":"thread","turn":{"id":"original","status":"completed"}}),
    )
    .unwrap();
    let item = json!({"id":"command","type":"commandExecution","command":"original","status":"completed","exitCode":0,"aggregatedOutput":"final output"});
    let native = json!({"turnId":"original","item":item});
    let native_bytes = serde_json::to_vec(&native).unwrap().len();
    p.history_bytes = MAX_HISTORY - native_bytes;
    let bytes = p.active_bytes;
    let completion = json!({"threadId":"thread","turnId":"original","item":item});
    assert!(
        p.notification("item/completed", &completion).is_err(),
        "private binding bytes must participate in admission"
    );
    assert_eq!(p.history_bytes, MAX_HISTORY - native_bytes);
    assert_eq!(p.active_bytes, bytes);
    assert!(p.records.is_empty());
    assert!(p.committed.is_empty());
    assert_eq!(
        p.items[&("original".into(), "command".into())]["processId"],
        "42"
    );
    p.history_bytes = 0;
    let placeholder = SessionEntry {
        meta: EntryMeta::new(None, None, None, json!({})),
        kind: SessionEntryKind::CompactionMarker,
    };
    p.history = vec![placeholder; 4095];
    assert!(
        p.notification("item/completed", &completion).is_err(),
        "binding and canonical entries share count admission"
    );
    assert_eq!(p.active_bytes, bytes);
    assert!(p.records.is_empty());
    assert!(p.committed.is_empty());
    p.history.clear();
    p.notification("item/completed", &completion).unwrap();
    assert_eq!(p.active_bytes, 0);
    assert_eq!(p.records.len(), 1);
    assert_eq!(p.history.len(), 2);
    assert_eq!(p.committed.len(), 1);
    let record = &p.records[0];
    assert_eq!(record[OBSERVED_COMMAND_PROCESS], "42");
    assert_eq!(record["item"], item);
    assert_eq!(p.history_bytes, serde_json::to_vec(record).unwrap().len());
    p.notification("item/completed", &completion).unwrap();
    assert_eq!(
        p.records.len(),
        1,
        "completion replay cannot duplicate binding evidence"
    );
    assert_eq!(
        p.history_bytes,
        serde_json::to_vec(&p.records[0]).unwrap().len()
    );
    let forged = p.records[0].clone();
    let mut resumed = projection();
    resumed
        .hydrate_terminal_turn(&json!({"id":"original","status":"completed"}))
        .unwrap();
    assert!(
        resumed.hydrate_record(&forged).is_err(),
        "private process evidence needs admitted active owner"
    );
    resumed.hydrate_saved_record(&forged, None).unwrap();
    assert!(resumed.records[0].get(OBSERVED_COMMAND_PROCESS).is_none());
    assert_eq!(resumed.history_bytes, native_bytes);
    resumed
        .notification(
            "turn/started",
            &json!({"threadId":"thread","turn":{"id":"polling"}}),
        )
        .unwrap();
    let poll = json!({"threadId":"thread","turnId":"polling","itemId":"command","processId":"42","stdin":""});
    assert!(
        resumed
            .notification("item/commandExecution/terminalInteraction", &poll)
            .is_err(),
        "public history cannot manufacture start binding"
    );
}

#[test]
fn exact_polling_key_cannot_bypass_active_or_committed_process_owner_ambiguity() {
    for completed in [false, true] {
        let mut p = projection();
        p.notification("item/started", &json!({"threadId":"thread","turnId":"original","item":{"id":"command","type":"commandExecution","command":"original","processId":"42","status":"inProgress"}})).unwrap();
        p.notification(
            "turn/completed",
            &json!({"threadId":"thread","turn":{"id":"original","status":"completed"}}),
        )
        .unwrap();
        p.notification(
            "turn/started",
            &json!({"threadId":"thread","turn":{"id":"polling"}}),
        )
        .unwrap();
        if completed {
            p.notification("item/completed", &json!({"threadId":"thread","turnId":"original","item":{"id":"command","type":"commandExecution","command":"original","status":"completed","exitCode":0}})).unwrap();
        }
        p.notification("item/started", &json!({"threadId":"thread","turnId":"polling","item":{"id":"command","type":"commandExecution","command":"new invocation","processId":"42","status":"inProgress"}})).unwrap();
        let items = p.items.clone();
        let starts = p.item_starts.clone();
        let records = p.records.clone();
        let committed = p.committed.clone();
        let history = p.history(None).unwrap().entries;
        let active_bytes = p.active_bytes;
        let history_bytes = p.history_bytes;
        let poll = json!({"threadId":"thread","turnId":"polling","itemId":"command","processId":"42","stdin":"late"});
        assert_eq!(
            p.notification("item/commandExecution/terminalInteraction", &poll)
                .unwrap_err(),
            "ambiguous Codex terminal interaction owner"
        );
        assert_eq!(p.items, items);
        assert_eq!(p.item_starts, starts);
        assert_eq!(p.records, records);
        assert_eq!(p.committed, committed);
        assert_eq!(p.history(None).unwrap().entries, history);
        assert_eq!(p.active_bytes, active_bytes);
        assert_eq!(p.history_bytes, history_bytes);
        assert_eq!(p.turn.as_deref(), Some("polling"));
        assert!(p.terminals.is_empty());
    }
}
