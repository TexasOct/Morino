use octarium_domain::RuntimeState;
use octarium_pi::{
    process::RuntimeEventKind,
    protocol::{DecodedRecord, PiEvent, decode_record},
};
use serde_json::json;

use crate::resource::tests::{event, resource};

#[test]
fn background_message_starts_preserve_delivery_state_and_drafts() {
    for state in [
        RuntimeState::Idle,
        RuntimeState::Starting,
        RuntimeState::Running,
    ] {
        for role in ["custom", "subagent", "system", "user", "toolResult"] {
            let mut resource = resource("continuity");
            resource.attach_runtime(1).unwrap();
            resource.set_runtime_state(state.clone());
            resource.drafts_mut().prompt = "visible \n\t".into();
            resource.drafts_mut().steer = "independent".into();
            let record = decode_record(json!({
                "type":"message_start", "message":{"role":role,"content":"background"}
            }));
            assert!(
                matches!(&record, DecodedRecord::Event(event) if matches!(event.as_ref(), PiEvent::MessageStart { .. }))
            );
            resource.route_runtime_event(
                (event("continuity", 1, RuntimeEventKind::Record(record))).into(),
            );
            assert_eq!(resource.runtime_state(), &state, "{role}");
            assert_eq!(resource.uses_queue_drafts(), state == RuntimeState::Running);
            assert_eq!(resource.drafts().prompt, "visible \n\t");
            assert_eq!(resource.drafts().steer, "independent");
        }
    }
}

#[test]
fn genuine_parent_starts_still_select_queue_delivery_until_settlement() {
    for start in [
        json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
        json!({"type":"agent_start"}),
        json!({"type":"turn_start"}),
    ] {
        let mut resource = resource("continuity");
        resource.attach_runtime(1).unwrap();
        resource.set_runtime_state(RuntimeState::Idle);
        resource.route_runtime_event(
            (event(
                "continuity",
                1,
                RuntimeEventKind::Record(decode_record(start)),
            ))
            .into(),
        );
        assert_eq!(resource.runtime_state(), &RuntimeState::Running);
        assert!(resource.uses_queue_drafts());
        resource.route_runtime_event(
            (event(
                "continuity",
                1,
                RuntimeEventKind::Record(decode_record(json!({"type":"agent_settled"}))),
            ))
            .into(),
        );
        assert_eq!(resource.runtime_state(), &RuntimeState::Idle);
        assert!(!resource.uses_queue_drafts());
    }
}
