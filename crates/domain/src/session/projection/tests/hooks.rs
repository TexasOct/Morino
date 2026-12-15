use serde_json::json;

use crate::session::{
    conversation::{ConversationPhase, HistoryApplyMode, TimelineItem},
    event::SessionEvent,
    history::HistoryBatch,
    hook::{HookObservation, HookState},
    message::{ContentBlock, ExtensionMethod, ExtensionRequest, MessageRole, NormalizedMessage},
    projection::ConversationState,
};

fn hook(id: &str, state: HookState, live: bool) -> HookObservation {
    HookObservation {
        id: id.into(),
        event_name: "source-event".into(),
        state,
        entries: vec![],
        status_message: None,
        duration: None,
        live,
        raw: json!({"evidence":id}),
    }
}

#[test]
fn hooks_merge_exact_identity_without_turn_or_tool_effects_and_reset_only_saved() {
    let mut state = ConversationState {
        phase: ConversationPhase::Streaming,
        ..Default::default()
    };
    state.apply(SessionEvent::HookObserved(hook(
        "live",
        HookState::Running,
        true,
    )));
    state.apply(SessionEvent::HookObserved(hook(
        "live",
        HookState::Failed,
        true,
    )));
    state.apply(SessionEvent::HookObserved(hook(
        "live",
        HookState::Running,
        true,
    )));
    let batch = HistoryBatch {
        entries: vec![],
        leaf_id: None,
        usage: None,
        hooks: vec![
            hook("live", HookState::Completed, false),
            hook("saved", HookState::Running, false),
        ],
        hook_retention: None,
    };
    state.apply_history_batch(batch, HistoryApplyMode::Full);
    assert_eq!(state.timeline.len(), 2);
    assert!(
        matches!(&state.timeline[0], TimelineItem::Hook(h) if h.state == HookState::Failed && h.live)
    );
    assert!(state.activities.is_empty());
    assert_eq!(state.phase, ConversationPhase::Streaming);
    assert!(state.history_entries.is_empty());
    assert!(state.leaf_id.is_none());
    state.reset_history_projection();
    assert_eq!(state.timeline.len(), 1);
    assert!(matches!(&state.timeline[0], TimelineItem::Hook(h) if h.id == "live"));
}

#[test]
fn older_unversioned_history_cannot_resurrect_an_excluded_hook() {
    use crate::session::hook::HookRetention;
    let mut state = ConversationState::default();
    state.apply(SessionEvent::HookObserved(hook(
        "removed",
        HookState::Completed,
        true,
    )));
    state.apply(SessionEvent::HookRetentionUpdated(HookRetention {
        source_id: "native-source".into(),
        revision: 2,
        retained_ids: vec![],
        omitted_observations: 1,
        live: true,
    }));
    assert_eq!(state.timeline_sequences.len(), state.timeline.len());
    assert!(
        state.timeline_sequences[0].is_some(),
        "retention notice is a new live observation even when removal keeps the timeline length unchanged"
    );
    let notice_sequence = state.timeline_sequences[0];
    state.apply_history_batch(
        HistoryBatch {
            entries: vec![],
            leaf_id: None,
            usage: None,
            hooks: vec![hook("removed", HookState::Completed, false)],
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );
    assert!(
        !state
            .timeline
            .iter()
            .any(|item| matches!(item, TimelineItem::Hook(_)))
    );
    assert_eq!(state.hook_retention.as_ref().unwrap().revision, 2);
    assert_eq!(state.timeline_sequences, vec![notice_sequence]);
    assert_eq!(
        state.timeline.len(),
        1,
        "only the explicit loss notice survives"
    );
}

#[test]
fn result_outcome_is_explicit_not_derived_from_error_flags_or_missing_receipts() {
    use crate::session::activity::{ActivityKind, ActivityState};
    let mut state = ConversationState::default();
    state.apply(SessionEvent::ToolStart {
        tool_call_id: "id".into(),
        tool_name: "source".into(),
        args: json!({}),
    });
    let mut result = NormalizedMessage::new(
        MessageRole::ToolResult,
        vec![ContentBlock::Text("partial".into())],
        json!({}),
    );
    result.tool_call_id = Some("id".into());
    result.tool_name = Some("source".into());
    result.is_error = true;
    state.apply(SessionEvent::MessageEnd { message: result });
    assert_eq!(
        state.activities["id"].state,
        ActivityState::Running,
        "unknown outcome is not failure"
    );
    state.apply(SessionEvent::ToolStateUpdated {
        tool_call_id: "id".into(),
        tool_name: "other".into(),
        state: ActivityState::Failed,
    });
    assert_eq!(state.activities["id"].state, ActivityState::Running);
    state.apply(SessionEvent::ToolStateUpdated {
        tool_call_id: "id".into(),
        tool_name: "source".into(),
        state: ActivityState::Interrupted,
    });
    assert_eq!(state.activities["id"].state, ActivityState::Interrupted);
    assert_eq!(state.activities["id"].kind, ActivityKind::Tool);
    assert_eq!(
        state.timeline.len(),
        1,
        "state updates never fabricate result messages"
    );
}

// Producer resolution is exact dialog cleanup, not turn settlement.
#[test]
fn resolution_preserves_replacement_and_clears_only_matching_request() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::ExtensionRequest(ExtensionRequest {
        id: "replacement".into(),
        method: ExtensionMethod::Confirm,
        title: None,
        message: None,
        options: vec![],
        placeholder: None,
        prefill: None,
        timeout_ms: Some(120000),
        raw: json!({}),
    }));
    let deadline = state.pending_extension_deadline;
    state.apply(SessionEvent::ExtensionRequestResolved { id: "old".into() });
    assert_eq!(
        state.pending_extension_request.as_ref().unwrap().id,
        "replacement"
    );
    assert_eq!(state.pending_extension_deadline, deadline);
    assert_eq!(state.phase, ConversationPhase::WaitingForInput);
    state.apply(SessionEvent::ExtensionRequestResolved {
        id: "replacement".into(),
    });
    assert!(state.pending_extension_request.is_none());
    assert!(state.pending_extension_deadline.is_none());
    assert_eq!(state.phase, ConversationPhase::Streaming);
    state.apply(SessionEvent::ExtensionRequestResolved {
        id: "replacement".into(),
    });
    assert_eq!(state.phase, ConversationPhase::Streaming);
    assert!(state.timeline.is_empty());
}
