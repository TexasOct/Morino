use octarium_domain::session::subagents::SessionLiveness;
use serde::Deserialize;
use serde_json::Value;

use super::PiEvent;

pub(super) const STATUS_KEY: &str = "octarium-session-liveness";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LivenessWire {
    kind: String,
    version: u32,
    session_id: String,
    active: bool,
    subagents_registered: bool,
}

pub(super) fn decode_status(text: Option<&str>, raw: Value) -> PiEvent {
    let parsed = text.filter(|text| text.len() <= 4096).and_then(|text| {
        serde_json::from_str::<LivenessWire>(text)
            .ok()
            .filter(|wire| {
                wire.kind == "octarium.session-liveness"
                    && wire.version == 1
                    && !wire.session_id.is_empty()
                    && wire.session_id.len() <= 512
                    && !wire.session_id.chars().any(char::is_control)
            })
    });
    let Some(wire) = parsed else {
        return PiEvent::Unknown(raw);
    };
    PiEvent::SessionLiveness {
        session_id: wire.session_id,
        value: SessionLiveness {
            active: wire.active,
            subagents_registered: wire.subagents_registered,
        },
        raw,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::protocol::{DecodedRecord, decode_record};

    fn wire(payload: Value) -> Value {
        json!({"type":"extension_ui_request","method":"setStatus",
            "statusKey":STATUS_KEY,"statusText":payload.to_string()})
    }

    #[test]
    fn liveness_is_a_typed_rpc_observation_with_exact_original_payload() {
        for active in [false, true] {
            let raw = wire(json!({"kind":"octarium.session-liveness","version":1,
                "sessionId":"parent","active":active,"subagentsRegistered":true,
                "compatibleFutureField":[1]}));
            let DecodedRecord::Event(event) = decode_record(raw.clone()) else {
                panic!()
            };
            let PiEvent::SessionLiveness {
                session_id,
                value,
                raw: original,
            } = *event
            else {
                panic!()
            };
            assert_eq!(session_id, "parent");
            assert_eq!(value.active, active);
            assert!(value.subagents_registered);
            assert_eq!(original, raw);
        }
    }

    #[test]
    fn invalid_liveness_cannot_establish_an_idle_boundary() {
        let valid = json!({"kind":"octarium.session-liveness","version":1,
            "sessionId":"parent","active":false,"subagentsRegistered":true});
        for (field, invalid) in [
            ("version", json!(2)),
            ("active", json!("false")),
            ("sessionId", json!("")),
            ("sessionId", json!("foreign\n")),
            ("subagentsRegistered", Value::Null),
        ] {
            let mut payload = valid.clone();
            payload[field] = invalid;
            let raw = wire(payload);
            let DecodedRecord::Event(event) = decode_record(raw.clone()) else {
                panic!()
            };
            assert_eq!(*event, PiEvent::Unknown(raw));
            assert!(!event.establishes_runtime_quiescence());
        }
    }
}
