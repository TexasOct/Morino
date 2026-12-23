use octarium_agent_protocol::{AgentEnvelope, AgentEvent, AgentObservation};
use octarium_domain::{
    SessionId, TimelineItem,
    session::{
        event::SessionEvent,
        hook::{HookObservation, HookState},
    },
};

use super::{EventRejection, RoutedEvent, resource};

fn hook(state: HookState) -> HookObservation {
    HookObservation {
        id: "source-run".into(),
        event_name: "preToolUse".into(),
        state,
        entries: vec![],
        status_message: None,
        duration: None,
        live: true,
        raw: serde_json::json!({"source":"kept"}),
    }
}

#[test]
fn same_length_hook_updates_invalidate_sources_only_after_session_generation_admission() {
    let mut owner = resource("hook-owner");
    owner.attach_runtime(1).unwrap();
    let envelope = |generation, state| AgentEnvelope {
        session_id: SessionId::new("hook-owner"),
        generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Session(SessionEvent::HookObserved(hook(state))),
    };
    let before = owner.transcript_revision.snapshot();
    assert_eq!(
        owner.route_runtime_event(envelope(2, HookState::Running)),
        RoutedEvent::Rejected(EventRejection::StaleGeneration)
    );
    assert_eq!(owner.transcript_revision.sources, before.sources);
    assert!(owner.conversation().timeline.is_empty());
    assert_eq!(
        owner.route_runtime_event(envelope(1, HookState::Running)),
        RoutedEvent::Applied
    );
    let running = owner.transcript_revision.snapshot();
    assert_eq!(owner.conversation().timeline.len(), 1);
    assert_eq!(
        owner.route_runtime_event(envelope(1, HookState::Failed)),
        RoutedEvent::Applied
    );
    assert_eq!(owner.conversation().timeline.len(), 1);
    assert!(owner.transcript_revision.sources > running.sources);
    assert_eq!(owner.transcript_revision.stream, running.stream);
    assert!(owner.transcript_revision.active.is_none());
    assert!(running.active.is_none());
    assert!(owner.conversation().activities.is_empty());
    assert!(
        matches!(&owner.conversation().timeline[0],TimelineItem::Hook(h) if h.state==HookState::Failed)
    );
}
