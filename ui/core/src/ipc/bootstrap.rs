//! Establish an authenticated lane and verify the daemon's served catalog.
use std::sync::Arc;

use morino_api::ServiceId;
use morino_protocol::{Hello, ServerIdentity};
use morino_transport::{FrameLane, Session};
use morino_wire::{
    catalog::{OPERATION_BOOTSTRAP, WireBootstrap},
    error::WireBackendError,
};

use crate::ipc::{
    Connection, LaneHandshakeError,
    control_lane::{ControlLane, Wake},
    inbound::{Invalidation, InvalidationReason, ReaderStartError, spawn_reader},
    negotiate_lane,
    outbound::{LinkHealthSnapshot, Outbound},
    request::{RequestError, Requests},
};

#[derive(Debug)]
pub enum ConnectError {
    Handshake(LaneHandshakeError),
    Reader(ReaderStartError),
    Bootstrap(RequestError),
    ServiceChanged,
}

pub struct ConnectedLane {
    pub session: Session,
    pub control_lane: Arc<ControlLane>,
    pub outbound: Arc<Outbound>,
    pub requests: Arc<Requests>,
}

impl ConnectedLane {
    pub fn connect(
        lane: FrameLane,
        hello: &Hello,
        expected: Option<&ServiceId>,
        revoke_output: impl Fn(&str) -> Vec<Wake> + Send + Sync + 'static,
        report_health: impl Fn(&ServerIdentity, LinkHealthSnapshot) + Send + 'static,
    ) -> Result<(Self, WireBootstrap), ConnectError> {
        let (session, lane) =
            negotiate_lane(lane, hello, expected).map_err(ConnectError::Handshake)?;
        let FrameLane {
            reader,
            writer,
            cancel,
        } = lane;
        let connection = Connection::from_parts(reader, session.clone());
        let control_lane = Arc::new(ControlLane::new(cancel, revoke_output));
        let outbound = Arc::new(Outbound::new_with_wire_schema(
            writer,
            session.limits,
            control_lane.clone(),
            session.wire_schema,
        ));
        if let Err(error) = spawn_reader(
            connection,
            control_lane.clone(),
            outbound.heartbeat_events(),
        ) {
            control_lane.cancel_io();
            return Err(ConnectError::Reader(error));
        }
        let requests = Arc::new(Requests::new(outbound.clone(), session.server.clone()));
        let server = session.server.clone();
        outbound.start_monitor(move |snapshot| report_health(&server, snapshot));
        let bootstrap = bootstrap(&requests, expected).inspect_err(|_| {
            // The reader owns independent I/O. Revoke its lane when bootstrap fails.
            control_lane.close(Invalidation {
                reason: InvalidationReason::Transport,
                error_code: None,
                detail: "backend bootstrap was refused".into(),
            });
        })?;
        requests.set_sync_features(&bootstrap.capabilities.features);
        Ok((
            Self {
                session,
                control_lane,
                outbound,
                requests,
            },
            bootstrap,
        ))
    }
}

pub fn read(requests: &Requests) -> Result<WireBootstrap, RequestError> {
    let bootstrap: WireBootstrap = requests.call(OPERATION_BOOTSTRAP, serde_json::json!({}))?;
    bootstrap
        .check_schema()
        .map_err(|error| RequestError::Operation(error.to_api()))?;
    Ok(bootstrap)
}

fn bootstrap(
    requests: &Requests,
    expected: Option<&ServiceId>,
) -> Result<WireBootstrap, ConnectError> {
    let bootstrap = read(requests).map_err(ConnectError::Bootstrap)?;
    let wire_error =
        |error: WireBackendError| ConnectError::Bootstrap(RequestError::Operation(error.to_api()));
    if let Some(expected) = expected
        && &bootstrap.service.to_api().map_err(wire_error)? != expected
    {
        return Err(ConnectError::ServiceChanged);
    }
    Ok(bootstrap)
}
