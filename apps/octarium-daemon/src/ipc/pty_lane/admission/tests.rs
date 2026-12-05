use std::{os::unix::net::UnixStream, time::Duration};

use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::workspace::WorkspaceId;
use octarium_protocol::OutputGrant;
use octarium_test_support::backend::ControlledBackend;
use octarium_transport::{DuplexTransport, Transport, TransportError, UnixTransport};

use super::*;

fn lane() -> (UnixHalf, UnixTransport) {
    let (server, peer) = UnixStream::pair().unwrap();
    let server = UnixTransport::from_stream(server)
        .into_lane(Duration::from_secs(1))
        .unwrap();
    (
        UnixHalf::new(server.writer).unwrap(),
        UnixTransport::from_stream(peer),
    )
}

fn grant(outputs: &OutputRegistry) -> OutputGrant {
    let key = WorkspaceKey {
        backend: BackendId::parse("output-admission-tests").unwrap(),
        workspace: WorkspaceId::new(),
    };
    outputs.register(1);
    let grant = outputs
        .issue(
            1,
            (1, 1),
            key.clone(),
            ControlledBackend::for_workspace(8, key).handle(),
            7,
            (0, false),
        )
        .unwrap();
    OutputGrant(grant.grant)
}
fn bind(grant: &OutputGrant, credential: &[u8]) -> Vec<u8> {
    OutputMessage::Bind {
        grant: grant.clone(),
        credential: credential.to_vec(),
    }
    .encode()
    .unwrap()
}
async fn refused(outputs: &OutputRegistry, frame: &[u8], expected: OutputErrorCode) {
    let (mut writer, mut peer) = lane();
    assert!(
        accept(&mut writer, frame, "owner-token", outputs)
            .await
            .unwrap()
            .is_none()
    );
    let frame = peer.receive_timeout(Duration::from_secs(1)).unwrap();
    assert!(
        matches!(OutputMessage::decode(&frame).unwrap(), OutputMessage::Error(code) if code == expected)
    );
}

#[tokio::test]
async fn malformed_or_non_bind_messages_are_refused_without_consuming_a_grant() {
    let outputs = OutputRegistry::default();
    let grant = grant(&outputs);
    let valid = bind(&grant, b"owner-token");
    refused(&outputs, &[0], OutputErrorCode::InvalidMessage).await;
    refused(
        &outputs,
        &valid[..valid.len() - 1],
        OutputErrorCode::InvalidMessage,
    )
    .await;
    refused(
        &outputs,
        &OutputMessage::Consumed {
            generation: 1,
            next: 0,
        }
        .encode()
        .unwrap(),
        OutputErrorCode::InvalidMessage,
    )
    .await;
    let (mut writer, _peer) = lane();
    assert!(
        accept(&mut writer, &valid, "owner-token", &outputs)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn credentials_are_checked_before_one_shot_redemption() {
    let outputs = OutputRegistry::default();
    let grant = grant(&outputs);
    for credential in [b"wrong-token".as_slice(), &[0xff]] {
        refused(
            &outputs,
            &bind(&grant, credential),
            OutputErrorCode::Unauthorized,
        )
        .await;
    }
    let valid = bind(&grant, b"owner-token");
    let (mut writer, _peer) = lane();
    let lease = accept(&mut writer, &valid, "owner-token", &outputs)
        .await
        .unwrap()
        .unwrap();
    assert!(!lease.revoked());
    assert_eq!(lease.terminal, 7);
    refused(&outputs, &valid, OutputErrorCode::Unauthorized).await;
    outputs.release_origin(1);
    assert!(lease.revoked());
}

#[tokio::test]
async fn authority_refusals_are_preserved() {
    let outputs = OutputRegistry::default();
    refused(
        &outputs,
        &bind(&OutputGrant([0; 32]), b"owner-token"),
        OutputErrorCode::Unauthorized,
    )
    .await;
    let grant = grant(&outputs);
    outputs.shutdown();
    refused(
        &outputs,
        &bind(&grant, b"owner-token"),
        OutputErrorCode::Stopping,
    )
    .await;
}

#[tokio::test]
async fn failed_refusal_write_preserves_the_transport_error() {
    let outputs = OutputRegistry::default();
    let (mut writer, peer) = lane();
    drop(peer);
    let error = accept(&mut writer, &[0], "owner-token", &outputs)
        .await
        .err()
        .unwrap();
    // The native nonblocking writer normalizes a peer-side broken pipe to Closed.
    assert!(matches!(
        error.downcast_ref::<TransportError>(),
        Some(TransportError::Closed)
    ));
}
