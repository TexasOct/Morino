//! Lifetime transcript size must not be confused with in-flight record limits.
use super::*;
use crate::stream::AcpStream;

#[test]
fn cold_messages_and_tools_survive_old_lifetime_limits_and_keep_exact_joins() {
    let mut projection = StreamProjection::new(acp::SessionId::new("native"), "spill".into());
    projection
        .begin_prompt(
            1,
            &[acp::ContentBlock::Text(acp::TextContent::new("begin"))],
        )
        .unwrap();
    for index in 0..600 {
        let mut value = text(
            "agent_thought_chunk",
            &format!("{index}:{}", "x".repeat(20 * 1024)),
        );
        value["messageId"] = json!(format!("message-{index}"));
        projection
            .notification(&updates(vec![value]).remove(0))
            .unwrap();
        assert!(projection.turn.as_ref().unwrap().messages.len() <= 16);
    }
    let mut original_join = None;
    for index in 0..1100 {
        let value = json!({"sessionUpdate":"tool_call","toolCallId":format!("tool-{index}"),
            "title":"Read", "kind":"read", "status":"in_progress", "rawInput":{"path":format!("file-{index}")}});
        let events = projection
            .notification(&updates(vec![value]).remove(0))
            .unwrap();
        if index == 0 {
            original_join = events.iter().find_map(|event| match event {
                SessionEvent::ToolStart { tool_call_id, .. } => Some(tool_call_id.clone()),
                _ => None,
            });
        }
    }
    let late = json!({"sessionUpdate":"tool_call_update", "toolCallId":"tool-0", "status":"completed",
        "content":[{"type":"content","content":{"type":"text","text":"late exact output"}}]});
    let events = projection
        .notification(&updates(vec![late]).remove(0))
        .unwrap();
    assert!(events.iter().any(|event| matches!(event, SessionEvent::ToolEnd { tool_call_id, .. } if Some(tool_call_id) == original_join.as_ref())));
    assert!(projection.tool("tool-1099").unwrap().is_some());
    let terminal = projection
        .finish_prompt(1, &Ok(acp::PromptResponse::new(acp::StopReason::EndTurn)))
        .unwrap();
    let ended: Vec<_> = terminal
        .iter()
        .filter_map(|event| match event {
            SessionEvent::MessageEnd { message } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(ended.len(), 600);
    for (index, message) in ended.iter().enumerate() {
        assert_eq!(
            message.blocks,
            vec![ContentBlock::Thinking(format!(
                "{index}:{}",
                "x".repeat(20 * 1024)
            ))]
        );
        assert_eq!(message.state, Some(ActivityState::Succeeded));
    }
    assert!(projection.turn.is_none());
}

#[test]
fn a_broken_cold_record_still_settles_every_exact_preview_once() {
    let mut projection = StreamProjection::new(acp::SessionId::new("native"), "failure".into());
    let mut state = octarium_domain::ConversationState::default();
    for event in projection
        .begin_prompt(
            1,
            &[acp::ContentBlock::Text(acp::TextContent::new("begin"))],
        )
        .unwrap()
    {
        state.apply(event);
    }
    for index in 0..20 {
        let mut value = text("agent_thought_chunk", &format!("thought-{index}"));
        value["messageId"] = json!(format!("message-{index}"));
        for event in projection
            .notification(&updates(vec![value]).remove(0))
            .unwrap()
        {
            state.apply(event);
        }
    }
    let turn = projection.turn.as_ref().unwrap();
    let cold = turn
        .order
        .iter()
        .find(|key| !turn.messages.contains_key(*key))
        .unwrap()
        .clone();
    projection
        .tools
        .put(
            "messages",
            &cold,
            &json!({"invalid":"unreadable normalized record"}),
        )
        .unwrap();
    assert!(matches!(
        projection.finish_prompt(1, &Ok(acp::PromptResponse::new(acp::StopReason::EndTurn))),
        Err(StreamError::Storage(_))
    ));
    assert!(
        projection.turn.is_some(),
        "a failed read must not consume the receipt"
    );
    let terminal = projection.refuse_prompt("cold history unavailable".into());
    assert_eq!(
        terminal
            .iter()
            .filter(|event| matches!(event, SessionEvent::MessageEnd { .. }))
            .count(),
        20
    );
    assert_eq!(
        terminal
            .iter()
            .filter(|event| matches!(event, SessionEvent::AgentSettled))
            .count(),
        1
    );
    for event in terminal {
        state.apply(event);
    }
    assert!(state.streaming.is_none());
    assert!(state.suspended_streams.is_empty());
    assert_eq!(
        state.phase,
        octarium_domain::session::conversation::ConversationPhase::Failed
    );
    assert!(projection.refuse_prompt("same fault".into()).is_empty());
}

fn completion_stream(
    count: usize,
) -> (
    AcpStream,
    octarium_domain::ConversationState,
    tempfile::TempDir,
) {
    let directory = tempfile::tempdir().unwrap();
    let config = crate::protocol::AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        "complete".into(),
    ]);
    let mut stream = AcpStream::connect(
        config,
        crate::connection::SessionOptions::new(directory.path()),
        "completion".into(),
    )
    .unwrap();
    let mut state = octarium_domain::ConversationState::default();
    for event in stream
        .projection
        .begin_prompt(
            1,
            &[acp::ContentBlock::Text(acp::TextContent::new("begin"))],
        )
        .unwrap()
    {
        state.apply(event);
    }
    for index in 0..count {
        let notification =
            serde_json::from_value(json!({"sessionId":stream.session_id(),"update":{
                "sessionUpdate":"agent_thought_chunk", "messageId":format!("message-{index}"),
                "content":{"type":"text","text":format!("thought-{index}")}
            }}))
            .unwrap();
        let events = stream.projection.notification(&notification).unwrap();
        if count <= 40 {
            for event in events {
                state.apply(event);
            }
        }
    }
    stream.pending.clear();
    stream.sources.push_back(Event::PromptFinished {
        id: 1,
        result: Ok(acp::PromptResponse::new(acp::StopReason::EndTurn)),
    });
    stream.sources.push_back(Event::ForeignSession {
        session: acp::SessionId::new("later-source"),
    });
    stream.batch_open = true;
    (stream, state, directory)
}

#[test]
fn large_prompt_completion_is_drained_before_its_receipt_without_expanding_the_queue() {
    let (mut stream, _state, _directory) = completion_stream(2100);
    let mut ended = 0;
    let mut settled = 0;
    let mut receipt = 0;
    let mut later = 0;
    while let Some(event) = stream.next_in_batch() {
        assert!(
            stream.pending.len() <= 3,
            "cold transcript must not become an unbounded pending queue"
        );
        match event {
            StreamEvent::Session(event) => {
                if let SessionEvent::MessageEnd { message } = &event {
                    assert_eq!(
                        message.blocks,
                        vec![ContentBlock::Thinking(format!("thought-{ended}"))]
                    );
                    assert_eq!(message.state, Some(ActivityState::Succeeded));
                    ended += 1;
                }
                if matches!(event, SessionEvent::AgentSettled) {
                    settled += 1;
                }
            }
            StreamEvent::Source(Event::PromptFinished { id: 1, .. }) => {
                assert_eq!((ended, settled), (2100, 1));
                receipt += 1;
            }
            StreamEvent::Source(Event::ForeignSession { .. }) => {
                assert_eq!(receipt, 1);
                later += 1;
            }
            other => panic!("unexpected completion event: {other:?}"),
        }
    }
    assert_eq!((ended, settled, receipt, later), (2100, 1, 1, 1));
    assert!(stream.projection.turn.is_none());
    assert!(!stream.batch_pending());
}

#[test]
fn incremental_cold_read_failure_retires_previews_before_one_refusal_and_original_receipt() {
    let (mut stream, mut state, _directory) = completion_stream(40);
    let cold = stream.projection.turn.as_ref().unwrap().order[1].clone();
    stream
        .projection
        .tools
        .put("messages", &cold, &json!({"invalid":"cold record"}))
        .unwrap();
    let mut ended = 0;
    let mut failed = 0;
    let mut settled = 0;
    let mut refused = 0;
    let mut receipt = 0;
    while let Some(event) = stream.next_in_batch() {
        assert!(stream.pending.len() <= 3);
        match event {
            StreamEvent::Session(event) => {
                if let SessionEvent::MessageEnd { message } = &event {
                    if ended != 1 {
                        assert_eq!(
                            message.blocks,
                            vec![ContentBlock::Thinking(format!("thought-{ended}"))],
                            "an unrelated cold-record fault must not erase readable content"
                        );
                    }
                    ended += 1;
                    failed += usize::from(message.state == Some(ActivityState::Failed));
                }
                if matches!(event, SessionEvent::AgentSettled) {
                    settled += 1;
                }
                state.apply(event);
            }
            StreamEvent::Refused(StreamError::Storage(_)) => {
                assert_eq!((ended, settled), (40, 1));
                refused += 1;
            }
            StreamEvent::Source(Event::PromptFinished { id: 1, .. }) => {
                assert_eq!(refused, 1);
                receipt += 1;
            }
            StreamEvent::Source(Event::ForeignSession { .. }) => assert_eq!(receipt, 1),
            other => panic!("unexpected failure event: {other:?}"),
        }
    }
    assert_eq!(
        (ended, failed, settled, refused, receipt),
        (40, 39, 1, 1, 1)
    );
    assert!(stream.projection.turn.is_none());
    assert!(state.streaming.is_none());
    assert!(state.suspended_streams.is_empty());
    assert_eq!(
        state.phase,
        octarium_domain::session::conversation::ConversationPhase::Failed
    );
    assert!(stream.poisoned);
}

#[test]
fn one_imported_message_still_has_a_working_set_limit() {
    let values = (0..70)
        .map(|_| text("user_message_chunk", &"x".repeat(128 * 1024)))
        .collect();
    let mut projection = StreamProjection::new(acp::SessionId::new("native"), "limit".into());
    assert!(matches!(
        projection.replay(updates(values), "authority".into()),
        Err(StreamError::Capacity)
    ));
}

#[test]
fn large_multi_chunk_replay_keeps_compact_metadata_and_lossless_content() {
    let mut values = Vec::new();
    for _ in 0..400 {
        let mut value = text("agent_message_chunk", &"a".repeat(1024));
        value["messageId"] = json!("big-msg");
        values.push(value);
    }
    let mut projection = StreamProjection::new(acp::SessionId::new("native"), "compact".into());
    let (batch, _) = projection
        .replay(updates(values), "authority".into())
        .unwrap();
    assert_eq!(batch.entries.len(), 1);
    let octarium_domain::session::history::SessionEntryKind::Message(message) =
        &batch.entries[0].kind
    else {
        panic!("expected message entry");
    };
    assert_eq!(message.plain_text().len(), 400 * 1024);
    assert_eq!(message.raw.value()["replayed"], json!(true));
    assert_eq!(message.raw.value()["chunkCount"], json!(400));
    assert!(
        message.raw.value().get("chunks").is_none(),
        "replayed entries must not retain raw chunk arrays"
    );
}

#[test]
fn benign_trailing_updates_and_late_tool_metadata_are_ignored_without_poisoning_stream() {
    let directory = tempfile::tempdir().unwrap();
    let config = crate::protocol::AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        "complete".into(),
    ]);
    let mut stream = AcpStream::connect(
        config,
        crate::connection::SessionOptions::new(directory.path()),
        "benign-ignore".into(),
    )
    .unwrap();
    stream
        .prompt(vec![acp::ContentBlock::Text(acp::TextContent::new(
            "first",
        ))])
        .unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut finished_first = false;
    while !finished_first {
        for event in stream.poll() {
            match event {
                StreamEvent::Refused(error) => panic!("unexpected refusal: {error}"),
                StreamEvent::Source(Event::PromptFinished {
                    id: 1,
                    result: Ok(_),
                }) => {
                    finished_first = true;
                }
                _ => {}
            }
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(stream.projection.turn.is_none());

    let session_id = stream.session_id().clone();
    let late_tool_meta: acp::SessionNotification = serde_json::from_value(json!({
        "sessionId": session_id,
        "update": {
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tool-1",
            "_meta": {"terminal_exit": {"terminal_id": "term-1", "exit_code": 0}}
        }
    }))
    .unwrap();
    let trailing_chunk: acp::SessionNotification = serde_json::from_value(json!({
        "sessionId": stream.session_id(),
        "update": {
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "trailing"}
        }
    }))
    .unwrap();

    stream
        .sources
        .push_back(Event::Update(Box::new(late_tool_meta)));
    stream
        .sources
        .push_back(Event::Update(Box::new(trailing_chunk)));
    stream.batch_open = true;

    let drained = stream.poll();
    assert!(!stream.poisoned);
    assert!(
        !drained
            .iter()
            .any(|event| matches!(event, StreamEvent::Refused(_)))
    );
    assert!(drained.iter().any(|event| matches!(
        event,
        StreamEvent::Ignored(StreamError::LateEndedToolUpdate)
    )));
    assert!(
        drained
            .iter()
            .any(|event| matches!(event, StreamEvent::Ignored(StreamError::NoActivePrompt)))
    );

    stream
        .prompt(vec![acp::ContentBlock::Text(acp::TextContent::new(
            "second",
        ))])
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut finished_second = false;
    while !finished_second {
        for event in stream.poll() {
            match event {
                StreamEvent::Refused(error) => panic!("unexpected refusal: {error}"),
                StreamEvent::Source(Event::PromptFinished {
                    id: 2,
                    result: Ok(_),
                }) => {
                    finished_second = true;
                }
                _ => {}
            }
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(!stream.poisoned);
    stream.shutdown(std::time::Duration::from_secs(3)).unwrap();
}
