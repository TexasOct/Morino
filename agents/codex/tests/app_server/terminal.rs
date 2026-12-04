//! Deterministic process-level cross-turn write_stdin ownership.
use octarium_domain::{ActivityState, ConversationState, session::message::ContentBlock};

use super::*;

#[test]
fn cross_turn_stdin_and_late_receipts_keep_original_command_live_and_in_public_history() {
    for (status, expected) in [
        ("completed", ActivityState::Succeeded),
        ("failed", ActivityState::Failed),
        ("declined", ActivityState::Cancelled),
    ] {
        let (root, mut host, session, wake) = host(&format!("terminal-{status}"));
        let started = host
            .start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap();
        host.send(&session, prompt()).unwrap();
        let first = wait(&mut host, &wake, settled);
        assert!(!first.iter().any(|event| matches!(
            &event.kind,
            AgentEvent::Session(SessionEvent::ToolEnd { .. })
        )));
        let mut state = ConversationState::default();
        for event in first {
            if let AgentEvent::Session(event) = event.kind {
                state.apply(event);
            }
        }
        assert_eq!(state.activities.len(), 1);
        let (id, activity) = state.activities.iter().next().unwrap();
        let id = id.clone();
        let invocation = activity.invocation_args.clone().unwrap();
        assert_eq!(
            activity.state,
            ActivityState::Running,
            "successful turn does not settle its background command"
        );
        host.send(&session, prompt()).unwrap();
        let second = wait(&mut host, &wake, settled);
        assert!(second.iter().any(|event| matches!(&event.kind, AgentEvent::Session(SessionEvent::ToolPresentationUpdated { tool_call_id, presentation, .. }) if tool_call_id == &id && presentation.terminal.as_ref().is_some_and(|terminal| terminal.last_input.as_deref() == Some("yes\n")))));
        assert!(second.iter().any(|event| matches!(&event.kind, AgentEvent::Session(SessionEvent::ToolEnd { tool_call_id, state, result, .. }) if tool_call_id == &id && state == &expected && result["durationMs"] == 12)));
        assert!(
            !second.iter().any(|event| matches!(
                &event.kind,
                AgentEvent::Session(SessionEvent::ToolStart { .. })
            )),
            "stdin is not another invocation"
        );
        for event in second {
            if let AgentEvent::Session(event) = event.kind {
                state.apply(event);
            }
        }
        assert_eq!(state.activities.len(), 1);
        let activity = &state.activities[&id];
        assert!(Arc::ptr_eq(
            activity.invocation_args.as_ref().unwrap(),
            &invocation
        ));
        assert_eq!(activity.state, expected);
        assert_eq!(
            activity.output.as_ref().unwrap(),
            &[ContentBlock::Text("final output".into())]
        );
        let receipt = host
            .send(
                &session,
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::Head,
                },
            )
            .unwrap();
        let events = wait(&mut host, &wake, |events| {
            events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(response) if response.id.as_deref() == Some(receipt.as_str())))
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
        let result = batch
            .entries
            .iter()
            .find_map(|entry| match &entry.kind {
                SessionEntryKind::Message(message)
                    if message.tool_call_id.as_deref() == Some(&id) =>
                {
                    Some(message)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(result.state, Some(expected));
        assert_eq!(result.blocks, *activity.output.as_ref().unwrap());
        assert_eq!(result.raw.value()["turnId"], "turn-1");
        assert_eq!(
            result.raw.value()["item"]["exitCode"],
            if status == "failed" { 1 } else { 0 }
        );
        assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
        let saved = registration::registration(CodexConfig::new(root.path().join("codex fixture")))
            .catalog
            .unwrap()
            .open_saved(
                root.path(),
                &started.native.session_id,
                &started.native.locator,
            )
            .unwrap();
        let recovered = saved
            .history
            .batch
            .entries
            .iter()
            .find_map(|entry| match &entry.kind {
                SessionEntryKind::Message(message)
                    if message.tool_call_id.as_deref() == Some(&id) =>
                {
                    Some(message)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(recovered.state, result.state);
        assert_eq!(recovered.blocks, result.blocks);
        assert_eq!(
            recovered.result_presentation.as_ref().unwrap().state,
            Some(expected)
        );
        assert_eq!(recovered.raw.value()["turnId"], "turn-1");
    }
}
