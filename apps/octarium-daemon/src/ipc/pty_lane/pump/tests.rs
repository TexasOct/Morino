use std::{os::unix::net::UnixStream, time::Duration};

use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::workspace::WorkspaceId;
use octarium_protocol::OutputGrant;
use octarium_test_support::backend::ControlledBackend;
use octarium_transport::{DuplexTransport, UnixTransport};

use super::*;
use crate::backend::state::pty_output::OutputRegistry;

#[tokio::test]
async fn origin_release_interrupts_a_write_to_a_stalled_pty_socket() {
    let workspace = WorkspaceKey {
        backend: BackendId::parse("pty-pump-test").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let outputs = OutputRegistry::default();
    outputs.register(1);
    let backend = ControlledBackend::for_workspace(8, workspace.clone()).handle();
    let grant = outputs
        .issue(1, (1, 1), workspace, backend, 7, (0, false))
        .unwrap();
    let lease = outputs.redeem(&OutputGrant(grant.grant)).unwrap();

    let (server, _stalled) = UnixStream::pair().unwrap();
    let mut lane = UnixTransport::from_stream(server)
        .into_lane(Duration::from_secs(1))
        .unwrap();
    // Fill the kernel send buffer while the peer holds its descriptor open.
    let data = [0; 16 * 1024];
    loop {
        match lane.writer.send_from(&data, 0) {
            Err(TransportError::Backpressure) => break,
            other => assert!(matches!(other, Ok(n) if n > 0), "{other:?}"),
        }
    }
    let mut writer = UnixHalf::new(lane.writer).unwrap();
    let sending = send(
        &mut writer,
        &lease,
        OutputMessage::Data {
            generation: 1,
            offset: 0,
            bytes: data.to_vec(),
        },
    );
    tokio::pin!(sending);
    assert!(
        tokio::time::timeout(Duration::from_millis(25), &mut sending)
            .await
            .is_err()
    );
    outputs.release_origin(1);
    let result = tokio::time::timeout(Duration::from_secs(1), &mut sending)
        .await
        .expect("revocation must not wait for the socket deadline");
    assert!(matches!(
        result.unwrap_err().downcast_ref(),
        Some(TransportError::Closed)
    ));
}
