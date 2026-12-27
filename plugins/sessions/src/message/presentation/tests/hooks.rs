use std::time::Duration;

use morino_domain::{
    ActivityState,
    session::{
        hook::{HookEntry, HookEntryKind, HookObservation, HookState},
        message::PayloadCoverage,
    },
};

use super::*;
use crate::message::groups::ActivityGroups;

fn observation(state: HookState) -> TimelineItem {
    TimelineItem::Hook(HookObservation {
        id: "opaque-source-run".into(),
        event_name: "preToolUse".into(),
        state,
        entries: vec![HookEntry {
            kind: HookEntryKind::Error,
            text: "hook timed out after 10s".into(),
        }],
        status_message: None,
        duration: Some(Duration::from_millis(10001)),
        live: true,
        raw: json!({"retained":"hook evidence"}),
    })
}
fn message(role: MessageRole) -> NormalizedMessage {
    let mut value = NormalizedMessage::new(
        role.clone(),
        if role == MessageRole::ToolResult {
            vec![ContentBlock::Text("tool output".into())]
        } else {
            vec![ContentBlock::ToolCall {
                id: "call".into(),
                name: "agent-defined".into(),
                arguments: json!({}).into(),
                argument_buffer: String::new(),
            }]
        },
        json!({}),
    );
    value.coverage = PayloadCoverage::normalized(vec![]);
    if role == MessageRole::ToolResult {
        value.tool_name = Some("agent-defined".into());
        value.tool_call_id = Some("call".into());
        value.state = Some(ActivityState::Succeeded);
    }
    value
}

#[test]
fn hook_state_updates_preserve_disclosure_identity_and_do_not_break_tool_pairing() {
    let activities = BTreeMap::new();
    let mut timeline = vec![
        TimelineItem::Message(message(MessageRole::Assistant)),
        observation(HookState::Running),
        TimelineItem::Message(message(MessageRole::ToolResult)),
    ];
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(
        p.rows.len(),
        2,
        "known hook observations cannot sever an exact call/result pair"
    );
    let hook=p.rows.iter().find(|row| matches!(&row.body,DisplayBody::Information(info) if matches!(info.kind,InformationKind::Hook{..}))).unwrap();
    let key = hook.key;
    let source = hook.sources[0].key;
    timeline[1] = observation(HookState::Failed);
    let mut input = read(&timeline, &activities);
    input.sources = TranscriptRevision::Canonical(1);
    assert!(p.update_read(input, |_, _| true));
    let hook=p.rows.iter().find(|row| matches!(&row.body,DisplayBody::Information(info) if matches!(info.kind,InformationKind::Hook{state:HookState::Failed,..}))).unwrap();
    assert_eq!(
        hook.key, key,
        "status-only updates retain disclosure ownership"
    );
    assert_eq!(hook.sources[0].key, source);
    let DisplayBody::Information(info) = &hook.body else {
        unreachable!()
    };
    assert!(info.error);
    assert!(
        info.sections
            .iter()
            .flat_map(|s| &s.contents)
            .any(|c| c.text.contains("hook evidence"))
    );
    assert!(p.rows.iter().any(|row|matches!(&row.body,DisplayBody::Information(info) if info.state==Some(ActivityState::Succeeded))));
}

#[test]
fn pre_tool_hook_is_grouped_auxiliary_without_an_operation_counter() {
    let activities = BTreeMap::new();
    for state in [
        HookState::Running,
        HookState::Completed,
        HookState::Failed,
        HookState::Blocked,
    ] {
        let timeline = vec![observation(state)];
        let mut presentation = Presentation::default();
        presentation.update_read(read(&timeline, &activities), |_, _| true);
        assert_eq!(presentation.rows.len(), 1);
        let DisplayBody::Information(info) = &presentation.rows[0].body else {
            panic!("hook")
        };
        assert!(!info.kind.is_tool());
        assert!(presentation.tool_rows.is_empty());
        let mut groups = ActivityGroups::default();
        groups.rebuild(&presentation.rows, |_| false);
        assert_eq!(groups.headers.len(), 1);
        let group = groups.headers.values().next().unwrap();
        assert_eq!(
            group.operations_label(&crate::message::locale::SessionLocale::new(
                Default::default()
            )),
            "0 operations"
        );
        assert_eq!(group.children[0].key, presentation.rows[0].key);
    }
}

#[test]
fn thinking_status_follows_only_source_state_including_metadata_only_updates() {
    let activities = BTreeMap::new();
    for block in [
        ContentBlock::Thinking("reason".into()),
        ContentBlock::Text("<thinking>reason</thinking>".into()),
    ] {
        let mut value = NormalizedMessage::new(MessageRole::Assistant, vec![block], json!({}));
        value.coverage = PayloadCoverage::normalized(vec![]);
        let mut timeline = vec![TimelineItem::Message(value.clone())];
        let mut p = Presentation::default();
        p.update_read(read(&timeline, &activities), |_, _| true);
        assert!(p.rows.iter().any(|row|matches!(&row.body,DisplayBody::Information(info) if info.kind==InformationKind::Thinking && info.state.is_none())));
        value.state = Some(ActivityState::Cancelled);
        timeline[0] = TimelineItem::Message(value);
        let mut input = read(&timeline, &activities);
        input.sources = TranscriptRevision::Canonical(1);
        p.update_read(input, |_, _| true);
        assert!(p.rows.iter().any(|row|matches!(&row.body,DisplayBody::Information(info) if info.kind==InformationKind::Thinking && info.state==Some(ActivityState::Cancelled))));
    }
}

#[test]
fn live_hook_updates_and_background_output_refresh_without_restarting_or_duplicating_rows() {
    use morino_domain::{ConversationState, session::event::SessionEvent};
    fn sync(p: &mut Presentation, state: &ConversationState, revision: u64) -> bool {
        let mut input = read(&state.timeline, &state.activities);
        input.phase = &state.phase;
        input.sources = TranscriptRevision::Canonical(revision);
        p.update_read(input, |_, _| true)
    }
    let TimelineItem::Hook(mut hook) = observation(HookState::Running) else {
        unreachable!()
    };
    hook.entries.clear();
    hook.duration = None;
    let mut state = ConversationState::default();
    let mut p = Presentation::default();
    state.apply(SessionEvent::HookObserved(hook.clone()));
    state.apply(SessionEvent::ToolStart {
        tool_call_id: "call".into(),
        tool_name: "shell".into(),
        args: json!({"command":"background"}),
    });
    assert!(sync(&mut p, &state, 0));
    let hook_key = p.rows.iter().find(|row| matches!(&row.body, DisplayBody::Information(info) if matches!(info.kind, InformationKind::Hook{..}))).unwrap().key;
    let tool_key = p
        .rows
        .iter()
        .find(|row| matches!(&row.body, DisplayBody::Information(info) if info.kind.is_tool()))
        .unwrap()
        .key;
    hook.state = HookState::Failed;
    hook.duration = Some(Duration::from_millis(1001));
    hook.entries.push(HookEntry {
        kind: HookEntryKind::Error,
        text: "hook timed out after 1s".into(),
    });
    state.apply(SessionEvent::HookObserved(hook));
    assert_eq!(state.timeline.len(), 1);
    assert!(sync(&mut p, &state, 1));
    assert_eq!(p.rows.len(), 2);
    assert!(p.rows.iter().any(|row| row.key == hook_key && matches!(&row.body, DisplayBody::Information(info) if matches!(info.kind, InformationKind::Hook{state:HookState::Failed,..}) && info.sections.iter().flat_map(|s| &s.contents).any(|c| c.text.contains("hook timed out after 1s")))));
    state.apply(SessionEvent::AgentSettled);
    sync(&mut p, &state, 1);
    assert!(p.rows.iter().any(|row| row.key == tool_key && matches!(&row.body, DisplayBody::Information(info) if info.state == Some(ActivityState::Running))));
    for (text, final_output) in [("late partial", false), ("late final", true)] {
        state.apply(SessionEvent::ToolOutputUpdated {
            tool_call_id: "call".into(),
            tool_name: "shell".into(),
            blocks: vec![ContentBlock::Text(text.into())],
            final_output,
        });
        assert!(p.tool_states_changed(read(&state.timeline, &state.activities)));
        assert!(sync(&mut p, &state, 1));
        assert!(p.rows.iter().any(|row| row.key == tool_key && matches!(&row.body, DisplayBody::Information(info) if info.sections.iter().flat_map(|s| &s.contents).any(|c| c.text.contains(text)))));
    }
    state.apply(SessionEvent::ToolEnd {
        tool_call_id: "call".into(),
        tool_name: "shell".into(),
        state: ActivityState::Succeeded,
        result: json!({}),
        is_error: false,
        execution_duration: Some(Duration::from_secs(2)),
        projection: None,
    });
    assert!(p.tool_states_changed(read(&state.timeline, &state.activities)));
    assert!(sync(&mut p, &state, 1));
    assert!(p.rows.iter().any(|row| row.key == tool_key && matches!(&row.body, DisplayBody::Information(info) if info.state == Some(ActivityState::Succeeded) && info.sections.iter().flat_map(|s| &s.contents).any(|c| c.text.contains("late final")))));
    assert!(
        !sync(&mut p, &state, 1),
        "identical observer pass must become quiescent"
    );
}
