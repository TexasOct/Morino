use std::time::{Duration, Instant};

use serde_json::json;

use crate::session::{
    activity::{ActivityState, ActivityTiming, ObservedToolTiming},
    conversation::HistoryApplyMode,
    event::SessionEvent,
    history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageRole, NormalizedMessage},
    projection::{ConversationSnapshot, ConversationState, stream_blocks::StreamingBlock},
    tool::{ToolCategory, ToolPresentation},
};

fn facts() -> ToolPresentation {
    ToolPresentation {
        category: ToolCategory::Read,
        target: Some("typed.rs".into()),
        // Even a source-declared result status cannot settle a live activity.
        state: Some(ActivityState::Succeeded),
        ..Default::default()
    }
}
fn start(state: &mut ConversationState) {
    state.apply(SessionEvent::ToolStart {
        tool_call_id: "call".into(),
        tool_name: "source-tool".into(),
        args: json!({}),
    });
}
fn annotate(state: &mut ConversationState, id: &str, name: &str, text: &str) {
    state.apply(SessionEvent::ToolPresentationUpdated {
        tool_call_id: id.into(),
        tool_name: name.into(),
        presentation: facts(),
    });
    state.apply(SessionEvent::ToolOutputUpdated {
        tool_call_id: id.into(),
        tool_name: name.into(),
        blocks: vec![ContentBlock::Text(text.into())],
        final_output: true,
    });
}

#[test]
fn tool_start_sequence_is_observation_order_and_survives_snapshot_replacement() {
    let mut state = ConversationState::default();
    for id in ["z", "a"] {
        state.apply(SessionEvent::ToolStart {
            tool_call_id: id.into(),
            tool_name: "tool".into(),
            args: json!({}),
        });
    }
    assert_eq!(state.activities["z"].start_sequence, Some(1));
    assert_eq!(state.activities["a"].start_sequence, Some(2));
    let snapshot = super::super::ConversationSnapshot::from(&state);
    let original = state.activities["z"].clone();
    let mut observer = ConversationState::default();
    observer.replace_observation(snapshot);
    observer.apply(SessionEvent::ToolStart {
        tool_call_id: "z".into(),
        tool_name: "tool".into(),
        args: json!({}),
    });
    assert_eq!(observer.activities["z"].start_sequence, Some(3));
    assert_eq!(original.start_sequence, Some(1));
    observer.apply(SessionEvent::ToolEnd {
        state: ActivityState::Succeeded,
        tool_call_id: "z".into(),
        tool_name: "tool".into(),
        result: json!({}),
        is_error: false,
        execution_duration: None,
        projection: None,
    });
    assert_eq!(observer.activities["z"].start_sequence, Some(3));
}

#[test]
fn annotation_requires_existing_exact_running_invocation_and_never_settles_it() {
    let mut state = ConversationState::default();
    annotate(&mut state, "call", "source-tool", "before start");
    assert!(state.activities.is_empty());
    start(&mut state);
    annotate(&mut state, "foreign", "source-tool", "wrong ID");
    annotate(&mut state, "call", "foreign", "wrong name");
    assert!(state.activities["call"].output.is_none());
    assert!(state.activities["call"].presentation.is_none());
    annotate(&mut state, "call", "source-tool", "exact final output");
    assert_eq!(state.activities["call"].state, ActivityState::Running);
    assert_eq!(
        state.activities["call"].presentation.as_ref(),
        Some(&facts())
    );
    assert!(state.activities["call"].output_final);
    state.apply(SessionEvent::ToolEnd {
        state: ActivityState::Succeeded,
        tool_call_id: "call".into(),
        tool_name: "foreign".into(),
        result: json!({}),
        is_error: false,
        execution_duration: None,
        projection: None,
    });
    assert_eq!(state.activities["call"].state, ActivityState::Running);
    state.apply(SessionEvent::ToolEnd {
        state: ActivityState::Succeeded,
        tool_call_id: "call".into(),
        tool_name: "source-tool".into(),
        result: json!({}),
        is_error: false,
        execution_duration: None,
        projection: None,
    });
    assert_eq!(state.activities["call"].state, ActivityState::Succeeded);
    let settled = state.activities["call"].clone();
    annotate(&mut state, "call", "source-tool", "late overwrite");
    assert_eq!(state.activities["call"], settled);
    assert_eq!(
        state.activities["call"].output.as_ref().unwrap(),
        &[ContentBlock::Text("exact final output".into())]
    );
    assert!(
        state.timeline.is_empty(),
        "presentation must not manufacture chat rows"
    );
}

#[test]
fn nested_delta_batch_keeps_content_and_source_facts_in_order() {
    use crate::session::message::MessageDelta;
    let mut state = ConversationState::default();
    state.apply(SessionEvent::MessageUpdate {
        delta: MessageDelta::Batch(vec![
            MessageDelta::ToolStart {
                index: 3,
                id: "call".into(),
                name: "source-tool".into(),
            },
            MessageDelta::Batch(vec![
                MessageDelta::ToolArguments {
                    index: 3,
                    delta: "original bytes".into(),
                },
                MessageDelta::ToolPresentations(std::collections::BTreeMap::from([(
                    "call".into(),
                    facts(),
                )])),
            ]),
        ]),
    });
    let draft = state.streaming.as_ref().unwrap();
    assert!(
        matches!(&draft.blocks[&3], StreamingBlock::ToolCall {id,argument_buffer,..} if id=="call" && argument_buffer=="original bytes")
    );
    assert_eq!(draft.tool_presentations["call"], facts());
    assert!(
        state.activities.is_empty(),
        "stream presentation is not an execution start"
    );
}

#[test]
fn returned_process_output_can_finish_without_reopening_the_invocation() {
    use crate::session::tool::TerminalObservation;
    for (outcome, process, pending) in [
        (ActivityState::Succeeded, true, true),
        (ActivityState::Succeeded, false, true),
        (ActivityState::Succeeded, true, false),
        (ActivityState::Interrupted, true, false),
        (ActivityState::Cancelled, true, false),
        (ActivityState::Failed, true, false),
    ] {
        let mut state = ConversationState::default();
        start(&mut state);
        let mut presentation = facts();
        if process {
            presentation.terminal = Some(TerminalObservation {
                process_id: Some("provider-handle".into()),
                ..Default::default()
            });
        }
        state.apply(SessionEvent::ToolPresentationUpdated {
            tool_call_id: "call".into(),
            tool_name: "source-tool".into(),
            presentation: presentation.clone(),
        });
        state.apply(SessionEvent::ToolEnd {
            tool_call_id: "call".into(),
            tool_name: "source-tool".into(),
            state: outcome,
            result: json!({}),
            is_error: false,
            execution_duration: None,
            projection: None,
        });
        state.apply(SessionEvent::ToolProcessExitPending {
            tool_call_id: "call".into(),
            tool_name: "source-tool".into(),
            pending,
        });
        let accepts = pending;
        for (text, final_output) in [
            ("partial", false),
            ("final", true),
            ("late partial", false),
            ("conflicting final", true),
        ] {
            state.apply(SessionEvent::ToolOutputUpdated {
                tool_call_id: "call".into(),
                tool_name: "source-tool".into(),
                blocks: vec![ContentBlock::Text(text.into())],
                final_output,
            });
        }
        presentation.target = Some("final target".into());
        state.apply(SessionEvent::ToolPresentationUpdated {
            tool_call_id: "call".into(),
            tool_name: "source-tool".into(),
            presentation,
        });
        let activity = &state.activities["call"];
        assert_eq!(activity.state, outcome);
        assert_eq!(activity.output_final, accepts);
        assert_eq!(
            activity.output.as_ref(),
            accepts
                .then(|| vec![ContentBlock::Text("final".into())])
                .as_ref()
        );
        assert_eq!(
            activity.presentation.as_ref().unwrap().target.as_deref(),
            Some(if accepts { "final target" } else { "typed.rs" })
        );
        assert!(activity.execution_duration.is_none());
        assert_eq!(state.activities.len(), 1);
        assert!(state.timeline.is_empty());
    }
}

#[test]
fn tool_invocation_arguments_survive_progress_and_completion() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::ToolStart {
        tool_call_id: "call".into(),
        tool_name: "source-tool".into(),
        args: json!({"path":"original.rs"}),
    });
    state.apply(SessionEvent::ToolUpdate {
        tool_call_id: "call".into(),
        tool_name: "source-tool".into(),
        partial_result: json!({"progress":"observed"}),
    });
    assert_eq!(
        state.activities["call"].invocation_args.as_deref(),
        Some(&json!({"path":"original.rs"}))
    );
    assert_eq!(
        state.activities["call"].latest,
        Some(json!({"progress":"observed"}))
    );
    state.apply(SessionEvent::ToolEnd {
        tool_call_id: "call".into(),
        tool_name: "source-tool".into(),
        state: ActivityState::Failed,
        result: json!({"result":"denied"}),
        is_error: true,
        execution_duration: None,
        projection: None,
    });
    assert_eq!(
        state.activities["call"].invocation_args.as_deref(),
        Some(&json!({"path":"original.rs"}))
    );
    assert_eq!(
        state.activities["call"].latest,
        Some(json!({"result":"denied"}))
    );
    assert!(state.streaming.is_none());
    assert!(state.timeline.is_empty());
}

fn history(name: Option<&str>) -> HistoryBatch {
    let mut message = NormalizedMessage::new(MessageRole::ToolResult, vec![], json!({}));
    message.tool_call_id = Some("call".into());
    message.tool_name = name.map(str::to_owned);
    HistoryBatch {
        entries: vec![SessionEntry {
            meta: EntryMeta::new(Some("result".into()), None, None, json!({})),
            kind: SessionEntryKind::Message(message),
        }],
        leaf_id: Some("result".into()),
        usage: None,
        hooks: vec![],
        hook_retention: None,
    }
}

#[test]
fn tool_timing_full_and_incremental_history_keep_local_completed_observation() {
    for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
        let mut conversation = ConversationState::default();
        let observed = ObservedToolTiming {
            tool_name: "bash".into(),
            timing: ActivityTiming::Completed {
                elapsed: Duration::from_secs(7),
            },
        };
        conversation
            .tool_timings
            .insert("call".into(), observed.clone());
        conversation.apply_history_batch(history(Some("bash")), mode);
        conversation.apply_history_batch(history(Some("bash")), HistoryApplyMode::Full);
        assert_eq!(conversation.tool_timings["call"], observed);
        assert_eq!(
            ConversationSnapshot::from(&conversation).tool_timings["call"],
            observed
        );
    }
}

#[test]
fn tool_timing_history_alone_is_unknown_and_mismatched_identity_omits_local_value() {
    for name in [Some("other"), None] {
        let mut conversation = ConversationState::default();
        conversation.apply_history_batch(history(Some("bash")), HistoryApplyMode::Full);
        assert!(conversation.tool_timings.is_empty());
        conversation.tool_timings.insert(
            "call".into(),
            ObservedToolTiming {
                tool_name: "bash".into(),
                timing: ActivityTiming::Completed {
                    elapsed: Duration::from_secs(7),
                },
            },
        );
        conversation.apply_history_batch(history(name), HistoryApplyMode::Full);
        assert!(conversation.tool_timings.is_empty());
    }
}

#[test]
fn tool_timing_history_terminal_without_live_end_omits_running_clock() {
    let mut conversation = ConversationState::default();
    conversation.tool_timings.insert(
        "call".into(),
        ObservedToolTiming {
            tool_name: "bash".into(),
            timing: ActivityTiming::Running {
                started_at: Instant::now(),
            },
        },
    );
    conversation.apply_history_batch(history(Some("bash")), HistoryApplyMode::Full);
    assert!(conversation.tool_timings.is_empty());
}
