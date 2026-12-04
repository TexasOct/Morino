use octarium_domain::{
    ActivityState, ConversationSnapshot, ConversationState, HistoryApplyMode, TimelineItem,
    session::{
        history::CanonicalEntryKind,
        message::{ContentBlock, MessageRole},
    },
};

use super::*;

#[test]
fn internal_hooks_do_not_escape_live_or_native_history_output() {
    let (root, mut host, session, wake) = host("hooks");
    let started = host
        .start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    host.send(&session, prompt()).unwrap();
    let live = wait(&mut host, &wake, settled);
    assert!(
        !live.iter().any(|event| matches!(
            &event.kind,
            AgentEvent::Session(
                SessionEvent::HookObserved(_)
                    | SessionEvent::HookRetentionUpdated(_)
                    | SessionEvent::Unknown { .. }
            ) | AgentEvent::Unknown { .. }
        )),
        "internal hook frames must not become stream or raw fallback events"
    );
    assert!(live.iter().any(|event|matches!(&event.kind,AgentEvent::Session(SessionEvent::ToolEnd{state:ActivityState::Succeeded,result,..}) if result["content"][0]["text"]=="tool still ran")));
    let mut conversation = ConversationState::default();
    for event in &live {
        if let AgentEvent::Session(event) = &event.kind {
            conversation.apply(event.clone());
        }
    }
    assert!(!conversation.timeline.iter().any(|item| matches!(
        item,
        TimelineItem::Hook(_) | TimelineItem::HookRetention(_) | TimelineItem::Unknown(_)
    )));
    assert!(
        conversation
            .activities
            .values()
            .any(|activity| activity.state == ActivityState::Succeeded)
    );
    let native = started.native.locator.clone();
    for generation in 1..=3 {
        let receipt = host
            .send(
                &session,
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::Head,
                },
            )
            .unwrap();
        let events = wait(&mut host, &wake, |events| {
            events.iter().any(|event|matches!(&event.kind,AgentEvent::Response(response) if response.id.as_deref()==Some(receipt.as_str())))
        });
        let batch = events
            .iter()
            .find_map(|event| match &event.kind {
                AgentEvent::Response(response) => match &response.payload {
                    ResponsePayload::History(Some(batch)) => Some(batch),
                    _ => None,
                },
                _ => None,
            })
            .unwrap();
        assert_eq!(
            batch.entries.len(),
            4,
            "hook notifications are not native item/cursor entries"
        );
        assert!(
            batch.hooks.is_empty(),
            "internal hooks do not reappear on history reads"
        );
        let retention = batch.hook_retention.as_ref().unwrap();
        assert_eq!(retention.revision, 0);
        assert!(retention.retained_ids.is_empty());
        assert_eq!(retention.omitted_observations, 0);
        assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
        let saved = registration::registration(CodexConfig::new(root.path().join("codex fixture")))
            .catalog
            .unwrap()
            .open_saved(root.path(), &started.native.session_id, &native)
            .unwrap();
        assert!(
            saved.history.batch.hooks.is_empty(),
            "native items did not persist hook notifications"
        );
        assert_eq!(saved.history.batch.entries.len(), batch.entries.len());
        for (recovered, observed) in saved.history.batch.entries.iter().zip(&batch.entries) {
            assert_eq!(recovered.kind, observed.kind);
            assert_eq!(recovered.meta.id, observed.meta.id);
            assert_eq!(recovered.meta.parent_id, observed.meta.parent_id);
            assert_eq!(recovered.meta.timestamp, observed.meta.timestamp);
            let mut metadata = recovered.meta.raw.value().into_owned();
            assert!(
                metadata
                    .get("completedAtMs")
                    .is_some_and(serde_json::Value::is_u64),
                "public history independently supplies the completion receipt"
            );
            if observed.meta.raw.value().get("completedAtMs").is_none() {
                assert_eq!(
                    generation, 1,
                    "later live batches already use public history metadata"
                );
                metadata.as_object_mut().unwrap().remove("completedAtMs");
            }
            assert_eq!(metadata, *observed.meta.raw.value());
        }
        if generation < 3 {
            host.start(
                AgentLaunchRequest::new(session.clone(), root.path()).resuming(native.clone()),
            )
            .unwrap();
        }
    }
}

#[test]
fn offline_live_item_keys_match_fresh_saved_history() {
    let (root, mut host, session, wake) = host("hooks");
    let started = host
        .start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    host.send(&session, prompt()).unwrap();
    let live = wait(&mut host, &wake, settled);

    let live_entries: Vec<_> = live
        .iter()
        .filter_map(|event| match &event.kind {
            AgentEvent::Session(SessionEvent::EntryAppended { entry }) => Some(entry),
            _ => None,
        })
        .collect();
    assert_eq!(
        live_entries.len(),
        4,
        "live canonical entries must be direct observations: {live:#?}"
    );
    for id in [
        r#"["native-thread","turn-1","shell",0]"#,
        r#"["native-thread","turn-1","shell",1]"#,
        r#"["native-thread","turn-1","answer",0]"#,
    ] {
        assert_eq!(
            live_entries
                .iter()
                .filter(|entry| entry.meta.id.as_deref() == Some(id))
                .count(),
            1,
            "live canonical entry {id} must occur exactly once: {live_entries:#?}"
        );
    }
    let live_entry = |id: &str| {
        live_entries
            .iter()
            .copied()
            .find(|entry| entry.meta.id.as_deref() == Some(id))
            .unwrap_or_else(|| panic!("missing live canonical entry {id}: {live_entries:#?}"))
    };
    let shell_call_entry = live_entry(r#"["native-thread","turn-1","shell",0]"#);
    let shell_result_entry = live_entry(r#"["native-thread","turn-1","shell",1]"#);
    let answer_entry = live_entry(r#"["native-thread","turn-1","answer",0]"#);

    let assistant_ends: Vec<_> = live
        .iter()
        .filter_map(|event| match &event.kind {
            AgentEvent::Session(SessionEvent::MessageEnd { message })
                if message.producer_message_id.as_deref()
                    == Some(r#"["native-thread","turn-1","answer",0]"#) =>
            {
                Some(message)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        assistant_ends.len(),
        1,
        "exact answer MessageEnd must occur once: {live:#?}"
    );
    let ended = assistant_ends[0];
    assert_eq!(ended.role, MessageRole::Assistant);
    assert_eq!(
        ended.producer_message_id.as_deref(),
        Some(r#"["native-thread","turn-1","answer",0]"#)
    );
    assert!(
        matches!(ended.blocks.as_slice(), [ContentBlock::Text(text)] if text == "Codex fixture reply"),
        "ended assistant must carry the fixture answer: {ended:#?}"
    );

    let shell_starts: Vec<_> = live
        .iter()
        .filter_map(|event| match &event.kind {
            AgentEvent::Session(SessionEvent::ToolStart {
                tool_call_id,
                tool_name,
                args,
            }) if tool_call_id == r#"["native-thread","turn-1","shell"]"#
                && tool_name == "shell" =>
            {
                Some((tool_call_id, args))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        shell_starts.len(),
        1,
        "exact shell ToolStart must occur once: {live:#?}"
    );
    let (live_tool_id, shell_args) = shell_starts[0];
    assert_eq!(live_tool_id, r#"["native-thread","turn-1","shell"]"#);
    assert_eq!(shell_args["command"], "fixture-command");

    let shell_ends: Vec<_> = live
        .iter()
        .filter_map(|event| match &event.kind {
            AgentEvent::Session(SessionEvent::ToolEnd {
                state,
                tool_call_id,
                tool_name,
                result,
                is_error,
                ..
            }) if tool_call_id == r#"["native-thread","turn-1","shell"]"#
                && tool_name == "shell" =>
            {
                Some((tool_call_id, state, result, is_error))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        shell_ends.len(),
        1,
        "exact shell ToolEnd must occur once: {live:#?}"
    );
    let (end_tool_id, state, result, is_error) = shell_ends[0];
    assert_eq!(end_tool_id, live_tool_id);
    assert_eq!(state, &ActivityState::Succeeded);
    assert!(!is_error);
    assert_eq!(result["content"][0]["text"], "tool still ran");

    let SessionEntryKind::Message(shell_call) = &shell_call_entry.kind else {
        panic!("shell call projection must be a message: {shell_call_entry:#?}");
    };
    assert_eq!(shell_call.role, MessageRole::Assistant);
    assert_eq!(
        shell_call.producer_message_id.as_deref(),
        Some(r#"["native-thread","turn-1","shell",0]"#)
    );
    let [
        ContentBlock::ToolCall {
            id,
            name,
            arguments,
            ..
        },
    ] = shell_call.blocks.as_slice()
    else {
        panic!("shell call must carry one tool call block: {shell_call:#?}");
    };
    assert_eq!(id, live_tool_id);
    assert_eq!(name, "shell");
    assert_eq!(arguments.value()["command"], "fixture-command");

    let SessionEntryKind::Message(shell_result) = &shell_result_entry.kind else {
        panic!("shell result projection must be a message: {shell_result_entry:#?}");
    };
    assert_eq!(shell_result.role, MessageRole::ToolResult);
    assert_eq!(
        shell_result.tool_call_id.as_deref(),
        Some(live_tool_id.as_str())
    );
    assert_eq!(shell_result.tool_name.as_deref(), Some("shell"));
    assert!(!shell_result.is_error);
    assert!(!shell_result.blocks.is_empty());
    assert_eq!(shell_result.plain_text(), "tool still ran");
    assert_eq!(
        shell_result.producer_message_id.as_deref(),
        Some(r#"["native-thread","turn-1","shell",1]"#)
    );

    let SessionEntryKind::Message(answer) = &answer_entry.kind else {
        panic!("answer projection must be a message: {answer_entry:#?}");
    };
    assert_eq!(answer.role, MessageRole::Assistant);
    assert!(!answer.blocks.is_empty());
    assert_eq!(answer.plain_text(), "Codex fixture reply");
    assert_eq!(
        answer.producer_message_id, ended.producer_message_id,
        "live canonical answer must retain the ended assistant producer"
    );

    let native = started.native.locator.clone();
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    let saved = registration::registration(CodexConfig::new(root.path().join("codex fixture")))
        .catalog
        .unwrap()
        .open_saved(root.path(), &started.native.session_id, &native)
        .unwrap();
    assert_eq!(saved.history.batch.entries.len(), 4);
    for (id, live_entry) in [
        (r#"["native-thread","turn-1","shell",0]"#, shell_call_entry),
        (
            r#"["native-thread","turn-1","shell",1]"#,
            shell_result_entry,
        ),
        (r#"["native-thread","turn-1","answer",0]"#, answer_entry),
    ] {
        let saved_entries: Vec<_> = saved
            .history
            .batch
            .entries
            .iter()
            .filter(|entry| entry.meta.id.as_deref() == Some(id))
            .collect();
        assert_eq!(
            saved_entries.len(),
            1,
            "fresh catalog entry {id} must occur exactly once: {:#?}",
            saved.history.batch.entries
        );
        let saved_entry = saved_entries[0];
        assert_eq!(saved_entry.meta.id, live_entry.meta.id);
        assert_eq!(
            saved_entry.meta.parent_id, live_entry.meta.parent_id,
            "fresh catalog parent must match live entry {id}"
        );
        // Completion timestamps belong to entry metadata; the typed projection
        // must remain the same live canonical message shape.
        assert_eq!(
            saved_entry.kind, live_entry.kind,
            "fresh catalog kind must match live entry {id}\nlive: {live_entry:#?}\nsaved: {saved_entry:#?}"
        );
    }
}

#[test]
fn offline_saved_history_alias_cannot_rekey_live_answer_custody() {
    const ORIGINAL_ANSWER: &str = r#"["native-thread","turn-1","answer",0]"#;
    const ALTERNATE_ANSWER: &str = r#"["native-thread","turn-1","answer-other",0]"#;
    const SHELL_RESULT: &str = r#"["native-thread","turn-1","shell",1]"#;

    let (root, mut host, session, wake) = host("hooks");
    let started = host
        .start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    host.send(&session, prompt()).unwrap();
    let live = wait(&mut host, &wake, settled);

    let assistant_ends: Vec<_> = live
        .iter()
        .filter_map(|event| match &event.kind {
            AgentEvent::Session(SessionEvent::MessageEnd { message })
                if message.producer_message_id.as_deref() == Some(ORIGINAL_ANSWER) =>
            {
                Some(message.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        assistant_ends.len(),
        1,
        "exact original answer MessageEnd must occur once: {live:#?}"
    );
    let ended = assistant_ends[0].clone();
    assert_eq!(ended.role, MessageRole::Assistant);
    assert!(
        matches!(ended.blocks.as_slice(), [ContentBlock::Text(text)] if text == "Codex fixture reply"),
        "ended assistant must carry the fixture answer: {ended:#?}"
    );

    let mut conversation = ConversationState::default();
    for event in &live {
        if let AgentEvent::Session(event) = &event.kind {
            conversation.apply(event.clone());
        }
    }
    let before = ConversationSnapshot::from(&conversation);
    let pending: Vec<_> = before
        .pending_appended_entries
        .iter()
        .filter(|entry| entry.meta.id.as_deref() == Some(ORIGINAL_ANSWER))
        .collect();
    assert_eq!(
        pending.len(),
        1,
        "original answer must stay pending before saved history: {:?}",
        before.pending_appended_entries
    );
    let SessionEntryKind::Message(pending_answer) = &pending[0].kind else {
        panic!("pending original answer must be a message: {pending:#?}");
    };
    assert_eq!(pending_answer.role, ended.role);
    assert_eq!(pending_answer.blocks, ended.blocks);
    assert_eq!(
        pending_answer.producer_message_id.as_deref(),
        Some(ORIGINAL_ANSWER)
    );

    let native = started.native.locator.clone();
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());

    let fixture_path = root.path().join("native-fixture-history.json");
    let mut fixture: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&fixture_path).unwrap()).unwrap();
    let history = fixture["history"]
        .as_array_mut()
        .expect("fixture history must be an array");
    let matches: Vec<_> = history
        .iter()
        .enumerate()
        .filter(|(_, record)| record["turnId"] == "turn-1" && record["item"]["id"] == "answer")
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        matches.len(),
        1,
        "fixture must retain exactly one original answer record: {history:#?}"
    );
    assert!(
        !history
            .iter()
            .any(|record| record["item"]["id"] == "answer-other"),
        "fixture must not already contain the alternate answer: {history:#?}"
    );
    let record = &mut history[matches[0]];
    assert_eq!(record["item"]["type"], "agentMessage");
    assert_eq!(record["item"]["text"], "Codex fixture reply");
    record["item"]["id"] = serde_json::json!("answer-other");
    std::fs::write(&fixture_path, serde_json::to_vec(&fixture).unwrap()).unwrap();

    let saved = registration::registration(CodexConfig::new(root.path().join("codex fixture")))
        .catalog
        .unwrap()
        .open_saved(root.path(), &started.native.session_id, &native)
        .unwrap();
    let entries = &saved.history.batch.entries;
    assert_eq!(
        entries.len(),
        4,
        "fresh history must keep four entries: {entries:#?}"
    );
    assert!(
        !entries
            .iter()
            .any(|entry| entry.meta.id.as_deref() == Some(ORIGINAL_ANSWER)),
        "fresh history must not retain the original exact entry ID: {entries:#?}"
    );
    let alternates: Vec<_> = entries
        .iter()
        .filter(|entry| entry.meta.id.as_deref() == Some(ALTERNATE_ANSWER))
        .collect();
    assert_eq!(
        alternates.len(),
        1,
        "fresh history must expose the alternate exactly once: {entries:#?}"
    );
    let alternate = alternates[0];
    let SessionEntryKind::Message(alternate_message) = &alternate.kind else {
        panic!("alternate saved projection must be a message: {alternate:#?}");
    };
    assert_eq!(alternate_message.role, ended.role);
    assert_eq!(alternate_message.blocks, ended.blocks);
    assert_eq!(
        alternate_message.producer_message_id.as_deref(),
        Some(ALTERNATE_ANSWER)
    );
    assert_eq!(alternate.meta.parent_id.as_deref(), Some(SHELL_RESULT));

    conversation.apply_history_batch(saved.history.batch, HistoryApplyMode::Full);
    let snapshot = ConversationSnapshot::from(&conversation);
    let pending_ids: Vec<_> = snapshot
        .pending_appended_entries
        .iter()
        .map(|entry| entry.meta.id.as_deref().unwrap_or("<missing>"))
        .collect();
    assert_eq!(
        pending_ids,
        vec![ORIGINAL_ANSWER],
        "full replay must preserve the original pending custody only: {:#?}",
        snapshot.pending_appended_entries
    );
    let classify = |id: &str| {
        let matches: Vec<_> = snapshot
            .history_entries
            .iter()
            .filter(|meta| meta.id.as_deref() == Some(id))
            .collect();
        assert_eq!(
            matches.len(),
            1,
            "history metadata {id} must occur exactly once: {:#?}",
            snapshot.history_entries
        );
        matches[0].canonical_kind
    };
    assert_eq!(classify(ORIGINAL_ANSWER), CanonicalEntryKind::Unknown);
    assert_eq!(classify(ALTERNATE_ANSWER), CanonicalEntryKind::Message);

    // EntryAppended projects a history-shaped row before canonical confirmation.
    // Its exact source ID, pending membership, and Unknown metadata above
    // distinguish the original from the confirmed row under the alternate ID.
    let original_rows: Vec<_> = snapshot
        .timeline
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            TimelineItem::HistoryMessage(message)
                if message.source_entry_id.as_deref() == Some(ORIGINAL_ANSWER) =>
            {
                Some((index, message))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        original_rows.len(),
        1,
        "original pending answer must retain one row under its exact ID: {:#?}",
        snapshot.timeline
    );
    let (original_index, original_row) = original_rows[0];
    assert_eq!(original_row.role, MessageRole::Assistant);
    assert_eq!(original_row.blocks, ended.blocks);
    assert_eq!(
        original_row.producer_message_id.as_deref(),
        Some(ORIGINAL_ANSWER)
    );

    let alternate_rows: Vec<_> = snapshot
        .timeline
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            TimelineItem::HistoryMessage(message)
                if message.source_entry_id.as_deref() == Some(ALTERNATE_ANSWER) =>
            {
                Some((index, message))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        alternate_rows.len(),
        1,
        "alternate canonical message must have one distinct row: {:#?}",
        snapshot.timeline
    );
    let (alternate_index, alternate_row) = alternate_rows[0];
    assert_ne!(
        alternate_index, original_index,
        "alternate canonical message must not replace the pending original row"
    );
    assert_eq!(alternate_row.role, ended.role);
    assert_eq!(alternate_row.blocks, ended.blocks);
    assert_eq!(
        alternate_row.producer_message_id.as_deref(),
        Some(ALTERNATE_ANSWER)
    );
}
