use std::{
    os::unix::net::UnixStream,
    sync::{Arc, atomic::AtomicBool, mpsc},
    thread,
    time::Duration,
};

use morino_api::{BackendError, ErrorCode, PermissionConsumerRequest};
use morino_domain::session::permission::{PermissionConsumer, PermissionConsumerGuard};
use morino_protocol::{
    ChannelId, ClientIdentity, Epoch, FrameKind, Hello, Limits, OperationRequest, OperationResult,
    Outcome, PROTOCOL_VERSION, ServerIdentity, WireSchemaRange, decode_payload, deserialize,
    encode,
};
use morino_transport::{Session, Transport, TransportError, UnixTransport, accept_with};
use morino_ui_workspace::transport::permissions::Permissions;
use morino_wire::{
    MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION,
    catalog::{OPERATION_BOOTSTRAP, WireBootstrap, WireCapabilities},
    ids::{WireBackendId, WireServiceId, WireWorkspaceKey},
    lifecycle::{
        OPERATION_PERMISSION_ACQUIRE, OPERATION_PERMISSION_RELEASE, WirePermissionGrant,
        WirePermissionReleased,
    },
};
use serde_json::Value;

use super::*;
use crate::ipc::remote::{RemoteClient, RemoteError};

pub(crate) fn request(lane: &mut UnixTransport, session: &Session) -> OperationRequest {
    let frame = lane.receive().expect("a control request");
    let (header, bytes) = decode_payload(&frame, &session.limits).expect("a valid frame");
    assert_eq!(header.kind, FrameKind::Request);
    deserialize(bytes).expect("a control invocation")
}

pub(crate) fn reply(
    lane: &mut UnixTransport,
    session: &Session,
    request: OperationRequest,
    value: Value,
) {
    let frame = encode(
        FrameKind::Result,
        ChannelId::CONTROL,
        &OperationResult {
            id: request.id,
            outcome: Outcome::Completed { body: value },
        },
        &session.limits,
    )
    .expect("an encoded reply");
    lane.send(&frame).expect("a reply");
}

pub(crate) fn pair(
    script: impl FnOnce(UnixTransport, Session) + Send + 'static,
) -> (Arc<RemoteClient>, thread::JoinHandle<()>) {
    let (client, server) = bootstrap_pair(WIRE_SCHEMA_VERSION, &[], script);
    (client.expect("a client"), server)
}

fn bootstrap_pair(
    schema: u32,
    features: &'static [&'static str],
    script: impl FnOnce(UnixTransport, Session) + Send + 'static,
) -> (
    Result<Arc<RemoteClient>, RemoteError>,
    thread::JoinHandle<()>,
) {
    let (client, server) = UnixStream::pair().expect("a real socket pair");
    server
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("a bounded server read");
    let server = thread::spawn(move || {
        let (session, mut lane) = accept_with(
            UnixTransport::from_stream(server),
            ServerIdentity {
                backend_id: "local".into(),
                epoch: Epoch(7),
                hostname: None,
                app_version: None,
            },
            Limits::default(),
            WireSchemaRange::new(MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION),
            |hello| hello.check(),
        )
        .expect("the server handshake");
        let bootstrap = request(&mut lane, &session);
        assert_eq!(bootstrap.name.as_str(), OPERATION_BOOTSTRAP);
        reply(
            &mut lane,
            &session,
            bootstrap,
            serde_json::to_value(WireBootstrap {
                schema,
                service: WireServiceId {
                    backend: WireBackendId {
                        value: "local".into(),
                    },
                    epoch: 7,
                },
                capabilities: WireCapabilities {
                    features: features
                        .iter()
                        .map(|feature| (*feature).to_owned())
                        .collect(),
                    ..WireCapabilities::catalog()
                },
                can_manage_host: true,
                can_manage_pairing: true,
                route_revision: 0,
                host_info: Default::default(),
            })
            .expect("bootstrap encoding"),
        );
        script(lane, session);
    });
    let hello = Hello {
        version: PROTOCOL_VERSION,
        wire_schema_min: MIN_WIRE_SCHEMA_VERSION,
        wire_schema_max: WIRE_SCHEMA_VERSION,
        client: ClientIdentity {
            name: "permission-tests".into(),
            version: "0".into(),
        },
        limits: Limits::default(),
        credential: None,
    };
    let client =
        RemoteClient::connect(UnixTransport::from_stream(client), &hello).map(|(client, _)| client);
    (client, server)
}

pub(crate) fn workspace() -> WireWorkspaceKey {
    WireWorkspaceKey {
        backend: "local".into(),
        workspace: "permissions".into(),
    }
}

fn grant(lane: &mut UnixTransport, session: &Session, id: u64) {
    let acquire = request(lane, session);
    assert_eq!(acquire.name.as_str(), OPERATION_PERMISSION_ACQUIRE);
    reply(
        lane,
        session,
        acquire,
        serde_json::json!(WirePermissionGrant {
            grant: id,
            workspace: workspace()
        }),
    );
}

fn start(client: Arc<RemoteClient>, consumer: PermissionConsumer) -> Permissions {
    Permissions::start(
        client.requests.clone(),
        workspace(),
        consumer,
        Arc::new(AtomicBool::new(false)),
        request_failed,
    )
}

fn wait_guard(
    request: &mut PermissionConsumerRequest,
) -> Result<PermissionConsumerGuard, BackendError> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(guard) = request.try_take()? {
            return Ok(guard);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "registration did not complete"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn last_responder_releases_before_a_new_epoch_can_register() {
    let (released, release_seen) = mpsc::sync_channel(1);
    let (queued, acquire_queued) = mpsc::sync_channel(1);
    let (client, server) = pair(move |mut lane, session| {
        grant(&mut lane, &session, 1);
        let release = request(&mut lane, &session);
        assert_eq!(release.name.as_str(), OPERATION_PERMISSION_RELEASE);
        assert_eq!(release.arguments["grant"], 1);
        released.send(()).unwrap();
        acquire_queued.recv().unwrap();
        assert!(
            matches!(
                lane.receive_timeout(Duration::from_millis(100)),
                Err(TransportError::Timeout)
            ),
            "no acquire frame may reach the socket before release ACK"
        );
        reply(
            &mut lane,
            &session,
            release,
            serde_json::json!(WirePermissionReleased { grant: 1 }),
        );
        grant(&mut lane, &session, 2);
        let release = request(&mut lane, &session);
        assert_eq!(release.arguments["grant"], 2);
        reply(
            &mut lane,
            &session,
            release,
            serde_json::json!(WirePermissionReleased { grant: 2 }),
        );
    });
    let consumer = PermissionConsumer::default();
    let lane = start(client.clone(), consumer);
    let first = wait_guard(&mut lane.request(None).unwrap()).unwrap();
    let second = wait_guard(&mut lane.request(None).unwrap()).unwrap();
    assert_eq!(lane.current(), Some(1));
    drop(first);
    assert_eq!(lane.current(), Some(1));
    drop(second);
    assert_eq!(lane.current(), None);
    release_seen.recv_timeout(Duration::from_secs(5)).unwrap();
    // Queue the next registration while release has no acknowledgement. The
    // single control worker must finish that release before servicing it.
    let mut next = lane.request(None).unwrap();
    assert!(next.try_take().unwrap().is_none());
    queued.send(()).unwrap();
    let guard = wait_guard(&mut next).unwrap();
    assert_eq!(lane.current(), Some(2));
    drop(guard);
    server.join().unwrap();
    client.disconnect("test complete");
}

#[test]
fn mismatched_release_ack_closes_the_connection_without_reacquiring() {
    let (client, server) = pair(|mut lane, session| {
        grant(&mut lane, &session, 1);
        let release = request(&mut lane, &session);
        reply(
            &mut lane,
            &session,
            release,
            serde_json::json!(WirePermissionReleased { grant: 99 }),
        );
        assert!(
            lane.receive().is_err(),
            "failed withdrawal must reach socket EOF"
        );
    });
    let lane = start(client, PermissionConsumer::default());
    let interest = wait_guard(&mut lane.request(None).unwrap()).unwrap();
    drop(interest);
    assert!(
        wait_guard(&mut lane.request(None).unwrap()).is_err(),
        "never register a new epoch on an uncertain lane"
    );
    server.join().unwrap();
}

#[test]
fn incompatible_bootstrap_shuts_down_the_detached_reader_socket() {
    let (client, server) =
        bootstrap_pair(MIN_WIRE_SCHEMA_VERSION - 1, &[], |mut lane, _session| {
            assert!(
                matches!(
                    lane.receive_timeout(Duration::from_secs(5)),
                    Err(TransportError::Closed)
                ),
                "schema refusal must close the reader's socket clone"
            );
        });
    assert!(client.is_err(), "incompatible bootstrap must be refused");
    server.join().unwrap();
}

#[test]
fn cancellation_during_registration_releases_before_a_replacement_can_register() {
    let (received, acquire_received) = mpsc::sync_channel(1);
    let (resume, resumed) = mpsc::sync_channel(1);
    let (client, server) = pair(move |mut lane, session| {
        let acquire = request(&mut lane, &session);
        assert_eq!(acquire.name.as_str(), OPERATION_PERMISSION_ACQUIRE);
        received.send(()).unwrap();
        resumed.recv_timeout(Duration::from_secs(5)).unwrap();
        reply(
            &mut lane,
            &session,
            acquire,
            serde_json::json!(WirePermissionGrant {
                grant: 11,
                workspace: workspace()
            }),
        );
        let release = request(&mut lane, &session);
        assert_eq!(release.name.as_str(), OPERATION_PERMISSION_RELEASE);
        assert_eq!(release.arguments["grant"], 11);
        assert!(matches!(
            lane.receive_timeout(Duration::from_millis(100)),
            Err(TransportError::Timeout)
        ));
        reply(
            &mut lane,
            &session,
            release,
            serde_json::json!(WirePermissionReleased { grant: 11 }),
        );
        grant(&mut lane, &session, 12);
        let release = request(&mut lane, &session);
        assert_eq!(release.arguments["grant"], 12);
        reply(
            &mut lane,
            &session,
            release,
            serde_json::json!(WirePermissionReleased { grant: 12 }),
        );
    });
    let consumer = PermissionConsumer::default();
    let lane = start(client, consumer.clone());
    // The server waits for this caller before replying: registration and Drop
    // must return without waiting for that reply, not merely run IO elsewhere.
    let mut first = lane.request(None).unwrap();
    acquire_received
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert!(first.try_take().unwrap().is_none());
    assert!(consumer.current().is_none());
    assert!(lane.current().is_none());
    drop(first);
    let mut replacement = lane.request(None).unwrap();
    assert!(replacement.try_take().unwrap().is_none());
    resume.send(()).unwrap();
    let guard = wait_guard(&mut replacement).unwrap();
    assert_eq!(lane.current(), Some(12));
    drop(guard);
    server.join().unwrap();
}

#[test]
fn dropping_a_completed_but_unclaimed_registration_releases_its_guard() {
    let (ready, completion_ready) = mpsc::sync_channel(1);
    let (client, server) = pair(|mut lane, session| {
        grant(&mut lane, &session, 31);
        let release = request(&mut lane, &session);
        assert_eq!(release.name.as_str(), OPERATION_PERMISSION_RELEASE);
        assert_eq!(release.arguments["grant"], 31);
        reply(
            &mut lane,
            &session,
            release,
            serde_json::json!(WirePermissionReleased { grant: 31 }),
        );
    });
    let consumer = PermissionConsumer::default();
    let lane = start(client, consumer.clone());
    let pending = lane
        .request(Some(Arc::new(move || {
            let _ = ready.send(());
        })))
        .unwrap();
    completion_ready
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert_eq!(lane.current(), Some(31));
    drop(pending);
    assert!(consumer.current().is_none());
    assert!(lane.current().is_none());
    server.join().unwrap();
}

#[test]
fn shutdown_during_registration_cannot_publish_the_late_grant() {
    let (received, acquire_received) = mpsc::sync_channel(1);
    let (resume, resumed) = mpsc::sync_channel(1);
    let (client, server) = pair(move |mut lane, session| {
        let acquire = request(&mut lane, &session);
        received.send(()).unwrap();
        resumed.recv_timeout(Duration::from_secs(5)).unwrap();
        reply(
            &mut lane,
            &session,
            acquire,
            serde_json::json!(WirePermissionGrant {
                grant: 41,
                workspace: workspace()
            }),
        );
        let release = request(&mut lane, &session);
        assert_eq!(release.name.as_str(), OPERATION_PERMISSION_RELEASE);
        assert_eq!(release.arguments["grant"], 41);
        reply(
            &mut lane,
            &session,
            release,
            serde_json::json!(WirePermissionReleased { grant: 41 }),
        );
    });
    let consumer = PermissionConsumer::default();
    let lane = start(client, consumer.clone());
    let mut pending = lane.request(None).unwrap();
    acquire_received
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    drop(lane);
    assert_eq!(pending.try_take().err().unwrap().code, ErrorCode::Closed);
    resume.send(()).unwrap();
    server.join().unwrap();
    assert!(consumer.current().is_none());
}

#[test]
fn invalid_registration_is_not_published_as_local_interest() {
    let (client, server) = pair(|mut lane, session| {
        grant(&mut lane, &session, 0);
        assert!(
            lane.receive().is_err(),
            "an invalid grant must close the lane"
        );
    });
    let consumer = PermissionConsumer::default();
    let lane = start(client, consumer.clone());
    assert!(wait_guard(&mut lane.request(None).unwrap()).is_err());
    assert!(consumer.current().is_none());
    assert!(lane.current().is_none());
    server.join().unwrap();
}
