//! Stop during a real control-lane reconnect must not admit an unsent mutation.
use std::os::unix::net::UnixListener;

use morino_protocol::{
    ChannelId, Epoch, FrameKind, Limits, OperationResult, ServerIdentity, WireSchemaRange,
    decode_payload, deserialize, encode,
};
use morino_transport::{Transport, UnixTransport, accept_with};
use morino_wire::{
    MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION,
    catalog::{OPERATION_BOOTSTRAP, WireBootstrap, WireCapabilities},
};

use super::*;

#[test]
fn stopping_during_control_preparation_refuses_before_sending_the_rename() {
    let peer = peer(|_| None);
    let mut h = Harness::new(peer.control.clone());
    peer.control
        .client()
        .disconnect("force original preparation to reconnect");
    let socket = peer.socket.clone();
    std::fs::remove_file(&socket).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    let (entered, arrived) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let stop = h.worker.stop.clone();
    let stopper = thread::spawn(move || {
        arrived.recv_timeout(Duration::from_secs(3)).unwrap();
        stop.store(true, Ordering::Release);
        release.send(()).unwrap();
    });
    let replacement = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let (session, mut lane) = accept_with(
            UnixTransport::from_stream(stream),
            ServerIdentity {
                backend_id: "settings-import".into(),
                epoch: Epoch(7),
                hostname: None,
                app_version: None,
            },
            Limits::default(),
            WireSchemaRange::new(MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION),
            |hello| hello.check(),
        )
        .unwrap();
        let frame = lane.receive().unwrap();
        let (_, bytes) = decode_payload(&frame, &session.limits).unwrap();
        let request: OperationRequest = deserialize(bytes).unwrap();
        assert_eq!(request.name.as_str(), OPERATION_BOOTSTRAP);
        entered.send(()).unwrap();
        released.recv_timeout(Duration::from_secs(3)).unwrap();
        let response = OperationResult {
            id: request.id,
            outcome: completed(WireBootstrap {
                schema: WIRE_SCHEMA_VERSION,
                service: WireServiceId {
                    backend: WireBackendId {
                        value: "settings-import".into(),
                    },
                    epoch: 7,
                },
                capabilities: WireCapabilities::catalog(),
                can_manage_host: true,
                can_manage_pairing: true,
                route_revision: 0,
                host_info: Default::default(),
            }),
        };
        lane.send(
            &encode(
                FrameKind::Result,
                ChannelId::CONTROL,
                &response,
                &session.limits,
            )
            .unwrap(),
        )
        .unwrap();
        let Ok(frame) = lane.receive_timeout(Duration::from_secs(1)) else {
            return false;
        };
        let (_, bytes) = decode_payload(&frame, &session.limits).unwrap();
        let request: OperationRequest = deserialize(bytes).unwrap();
        assert_eq!(request.name.as_str(), OPERATION_REGISTRY_COMMAND);
        let response = OperationResult {
            id: request.id,
            outcome: Outcome::Unknown {
                reason: "unexpected mutation after stop".into(),
            },
        };
        let _ = lane.send(
            &encode(
                FrameKind::Result,
                ChannelId::CONTROL,
                &response,
                &session.limits,
            )
            .unwrap(),
        );
        true
    });
    let ticket = begin_workspace_rename(&mut h.worker, model().1, "New name".into());
    stopper.join().unwrap();
    let mutation_sent = replacement.join().unwrap();
    assert!(
        !mutation_sent,
        "stop during preparation must not send a registry mutation"
    );
    assert!(matches!(ticket.phase(), Phase::Failed(_)));
    assert!(ticket.check().is_err());
    assert!(
        h.worker
            .workspace_runtime
            .as_ref()
            .unwrap()
            .unresolved()
            .next()
            .is_none()
    );
}
