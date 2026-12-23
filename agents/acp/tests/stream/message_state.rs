//! ACP chunks carry content and identity, not a per-message running state.
use super::*;

#[test]
fn interleaved_chunks_keep_unknown_item_state_until_the_matching_prompt_settles() {
    for (result, expected) in [
        (
            Ok(schema::PromptResponse::new(schema::StopReason::EndTurn)),
            ActivityState::Succeeded,
        ),
        (
            Ok(schema::PromptResponse::new(schema::StopReason::Cancelled)),
            ActivityState::Cancelled,
        ),
        (Err("fixture prompt failure".into()), ActivityState::Failed),
    ] {
        let (mut projection, mut state) = projector();
        for (id, kind, value) in [
            ("thought-a", "agent_thought_chunk", "first thought"),
            ("commentary", "agent_message_chunk", "commentary"),
            ("thought-b", "agent_thought_chunk", "second thought"),
            ("thought-a", "agent_thought_chunk", " continued"),
        ] {
            let events = update(
                &mut projection,
                &mut state,
                json!({
                    "sessionUpdate":kind,"messageId":id,
                    "content":{"type":"text","text":value}
                }),
            );
            assert!(
                events.iter().all(|event| !matches!(event,
                SessionEvent::MessageStart { message } if message.state.is_some())),
                "the adapter must not manufacture a per-message running status"
            );
            let previews = state.streaming.iter().chain(state.suspended_streams.iter());
            let messages: Vec<_> = previews
                .filter_map(|preview| preview.message.as_ref())
                .collect();
            assert!(!messages.is_empty());
            assert!(
                messages.iter().all(|message| message.state.is_none()),
                "content arrival does not report a per-message running status"
            );
        }
        update(
            &mut projection,
            &mut state,
            json!({
                "sessionUpdate":"tool_call","toolCallId":"tool","name":"read_file",
                "title":"Read","kind":"read","status":"in_progress","rawInput":{"path":"file"}
            }),
        );
        update(
            &mut projection,
            &mut state,
            json!({
                "sessionUpdate":"tool_call_update","toolCallId":"tool","status":"completed","content":text("done")
            }),
        );
        assert_eq!(
            state.activities.values().next().unwrap().state,
            ActivityState::Succeeded
        );
        assert_ne!(state.phase, ConversationPhase::Settled);
        assert!(
            state
                .streaming
                .iter()
                .chain(state.suspended_streams.iter())
                .filter_map(|preview| preview.message.as_ref())
                .all(|message| message.state.is_none()),
            "a completed tool does not complete an interleaved thought"
        );

        let events = projection.finish_prompt(1, &result).unwrap();
        let ended: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::MessageEnd { message } => Some(message),
                _ => None,
            })
            .collect();
        assert_eq!(ended.len(), 3);
        assert!(ended.iter().all(|message| message.state == Some(expected)));
        assert!(
            ended.iter().any(|message| message.blocks
                == [ContentBlock::Thinking("first thought continued".into())])
        );
        for event in events {
            state.apply(event);
        }
        assert_eq!(
            state.phase,
            if expected == ActivityState::Failed {
                ConversationPhase::Failed
            } else {
                ConversationPhase::Settled
            }
        );
        assert!(state.streaming.is_none());
        assert!(
            state.suspended_streams.is_empty(),
            "all exact producer previews must be reclaimed"
        );
    }
}
