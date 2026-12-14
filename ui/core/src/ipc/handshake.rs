use std::time::Duration;

use octarium_api::ServiceId;
use octarium_protocol::{ClientIdentity, Hello, Limits, PROTOCOL_VERSION};
use octarium_transport::{
    FrameLane, HandshakeError, Session, Transport, connect_with_reply_timeout,
};
use octarium_wire::{MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION};

#[derive(Debug)]
pub enum LaneHandshakeError {
    Transport(HandshakeError),
    ServiceChanged,
}

/// Negotiate an opened lane. A pinned service must match both backend and
/// epoch, and gets a bounded Ready wait. Shut down the lane on any refusal.
pub fn negotiate_lane(
    mut lane: FrameLane,
    hello: &Hello,
    expected: Option<&ServiceId>,
) -> Result<(Session, FrameLane), LaneHandshakeError> {
    let reply_timeout = expected.map(|_| Duration::from_secs(5));
    let session = match connect_with_reply_timeout(&mut lane, hello, reply_timeout) {
        Ok((session, _)) => session,
        Err(error) => {
            let _ = lane.shutdown();
            return Err(LaneHandshakeError::Transport(error));
        }
    };
    if expected.is_some_and(|service| {
        session.server.backend_id != service.backend.as_str()
            || session.server.epoch.0 != service.epoch
    }) {
        let _ = lane.shutdown();
        return Err(LaneHandshakeError::ServiceChanged);
    }
    Ok((session, lane))
}

/// Build the default client hello. The caller supplies credentials, if needed.
pub fn hello(client_name: &str, client_version: &str) -> Hello {
    Hello {
        version: PROTOCOL_VERSION,
        wire_schema_min: MIN_WIRE_SCHEMA_VERSION,
        wire_schema_max: WIRE_SCHEMA_VERSION,
        client: ClientIdentity {
            name: client_name.to_owned(),
            version: client_version.to_owned(),
        },
        limits: Limits::default(),
        credential: None,
    }
}
