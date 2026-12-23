//! Resolution is fenced by resource generation and exact dialog identity.
use octarium_agent_protocol::{AgentEnvelope, AgentEvent, AgentObservation};
use octarium_domain::{
    RuntimeState, SessionId,
    session::{
        event::SessionEvent,
        message::{ExtensionMethod, ExtensionRequest},
    },
};
use serde_json::json;

use super::super::{EventRejection, RoutedEvent, SessionResource, resource};

#[test]
fn resolution_only_resumes_the_owned_waiting_resource() {
    let mut r = resource("owner");
    r.attach_runtime(7).unwrap();
    let route = |r: &mut SessionResource, owner: &str, generation, e| {
        r.route_runtime_event(AgentEnvelope {
            session_id: SessionId::new(owner),
            generation,
            observation: AgentObservation::synthetic(),
            kind: AgentEvent::Session(e),
        })
    };
    route(
        &mut r,
        "owner",
        7,
        SessionEvent::ExtensionRequest(ExtensionRequest {
            id: "current".into(),
            method: ExtensionMethod::Confirm,
            title: None,
            message: None,
            options: vec![],
            placeholder: None,
            prefill: None,
            timeout_ms: Some(60_000),
            raw: json!({}),
        }),
    );
    let deadline = r.conversation().pending_extension_deadline;
    for (owner, generation, id, expected) in [
        (
            "other",
            7,
            "current",
            RoutedEvent::Rejected(EventRejection::ForeignSession),
        ),
        (
            "owner",
            6,
            "current",
            RoutedEvent::Rejected(EventRejection::StaleGeneration),
        ),
        ("owner", 7, "old", RoutedEvent::Applied),
    ] {
        assert_eq!(
            route(
                &mut r,
                owner,
                generation,
                SessionEvent::ExtensionRequestResolved { id: id.into() }
            ),
            expected
        );
        assert_eq!(r.runtime_state(), &RuntimeState::WaitingForInput);
        assert_eq!(
            r.conversation()
                .pending_extension_request
                .as_ref()
                .unwrap()
                .id,
            "current"
        );
        assert_eq!(r.conversation().pending_extension_deadline, deadline);
    }
    for _ in 0..2 {
        assert_eq!(
            route(
                &mut r,
                "owner",
                7,
                SessionEvent::ExtensionRequestResolved {
                    id: "current".into()
                }
            ),
            RoutedEvent::Applied
        );
        assert_eq!(r.runtime_state(), &RuntimeState::Running);
        assert!(r.conversation().pending_extension_request.is_none());
        assert!(r.conversation().pending_extension_deadline.is_none());
    }
}
