//! Canonical routing half of the original AppView split-stream case.
//! UI observation waits separately exercise composition; they do not prove Applied.
use octarium_domain::{
    SessionId,
    session::{
        message::{MessageDelta, MessageRole, NormalizedMessage},
        projection::StreamingBlock,
    },
};
use octarium_pi::process::{RuntimeEvent, RuntimeEventKind};
use serde_json::Value;

use super::{DecodedRecord, PiEvent, RoutedEvent, resource};

#[test]
fn original_split_stream_sequence_requires_each_canonical_applied_disposition() {
    let ids = ["left", "right-top", "right-bottom", "hidden"].map(SessionId::new);
    let mut resources = ids.each_ref().map(|id| {
        let mut owner = resource(&id.0);
        owner.attach_runtime(1).unwrap();
        owner
    });
    for (index, resource) in resources.iter_mut().enumerate() {
        for event in [
            PiEvent::AgentStart,
            PiEvent::MessageStart {
                message: NormalizedMessage::new(MessageRole::Assistant, vec![], Value::Null),
            },
            PiEvent::MessageUpdate {
                delta: MessageDelta::Text {
                    index: 0,
                    delta: format!("stream {index}: first"),
                },
            },
        ] {
            assert!(matches!(
                resource.route_runtime_event(
                    (RuntimeEvent {
                        observation: octarium_agent_protocol::AgentObservation::synthetic(),
                        session_id: ids[index].clone(),
                        generation: 1,
                        kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(event))),
                    })
                    .into()
                ),
                RoutedEvent::Applied
            ));
        }
    }
    for (index, resource) in resources.iter_mut().enumerate() {
        assert!(matches!(
            resource.route_runtime_event(
                (RuntimeEvent {
                    observation: octarium_agent_protocol::AgentObservation::synthetic(),
                    session_id: ids[index].clone(),
                    generation: 1,
                    kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(
                        PiEvent::MessageUpdate {
                            delta: MessageDelta::Text {
                                index: 0,
                                delta: " + next".into()
                            },
                        }
                    ))),
                })
                .into()
            ),
            RoutedEvent::Applied
        ));
        assert_eq!(
            resource
                .conversation()
                .streaming
                .as_ref()
                .unwrap()
                .blocks
                .get(&0),
            Some(&StreamingBlock::Text(
                format!("stream {index}: first + next").into()
            ))
        );
    }
}
