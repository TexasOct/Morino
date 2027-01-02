//! A clean post-End EOF must not discard a parser's queued tail.
use std::{
    os::unix::net::UnixStream,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use morino_protocol::{OutputErrorCode, OutputGrant, OutputMessage};
use morino_transport::{
    DuplexTransport, FrameLane, OutputConnector, Transport, TransportError, UnixTransport,
};
use morino_wire::{WIRE_SCHEMA_VERSION, pty::WirePtyOutputMetadata};

use super::*;

struct Connector(Mutex<Option<FrameLane>>);
impl OutputConnector for Connector {
    fn connect(&self, _: OutputGrant) -> Result<FrameLane, TransportError> {
        Ok(self.0.lock().unwrap().take().unwrap())
    }
}

struct ReadyFailure(Option<Result<Vec<u8>, TransportError>>);
impl Transport for ReadyFailure {
    fn send(&mut self, _: &[u8]) -> Result<(), TransportError> {
        panic!("Ready failure must not start the writer")
    }
    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        panic!("Ready must use the bounded read")
    }
    fn receive_timeout(&mut self, timeout: Duration) -> Result<Vec<u8>, TransportError> {
        assert_eq!(timeout, Duration::from_secs(5));
        self.0.take().unwrap()
    }
}
struct Cancel(Arc<AtomicUsize>);
impl Transport for Cancel {
    fn send(&mut self, _: &[u8]) -> Result<(), TransportError> {
        panic!("cancel must not write")
    }
    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        panic!("cancel must not read")
    }
    fn shutdown(&mut self) -> Result<(), TransportError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

#[test]
fn ready_failures_cancel_independent_noncloneable_output_handles() {
    let fixture = Fixture::new();
    let remote = fixture.terminal();
    let target = test_support::target(&remote);
    drop(remote);
    let socket = fixture._directory.path().join("d.sock");
    let hello = morino_client::hello_for_socket(&socket, "output-ready-test", "test").unwrap();
    let ready = |generation, window| {
        OutputMessage::Ready {
            stream: target.terminal,
            generation,
            first: 0,
            next: 0,
            cursor: 0,
            window,
            prelude: Vec::new(),
        }
        .encode()
        .unwrap()
    };
    for (response, expected) in [
        (Err(TransportError::Timeout), ErrorCode::Closed),
        (Ok(vec![0]), ErrorCode::InvalidInput),
        (
            Ok(OutputMessage::Error(OutputErrorCode::Revoked)
                .encode()
                .unwrap()),
            ErrorCode::Closed,
        ),
        (Ok(ready(2, OUTPUT_WINDOW_BYTES)), ErrorCode::Unsupported),
        (Ok(ready(1, 1)), ErrorCode::Unsupported),
    ] {
        let cancellations = Arc::new(AtomicUsize::new(0));
        let connector = Arc::new(Connector(Mutex::new(Some(FrameLane {
            reader: Box::new(ReadyFailure(Some(response))),
            writer: Box::new(ReadyFailure(None)),
            cancel: Box::new(Cancel(cancellations.clone())),
        }))));
        let transport = morino_transport::connect_unix(&socket).unwrap();
        let (client, _) =
            RemoteClient::connect_with_output(transport, &hello, Some(connector)).unwrap();
        let service = client.acquire_workspace(&target.workspace).unwrap();
        let scope = client.workspace_output_scope(&target.workspace.to_api().unwrap());
        let result = OutputProbe::open(
            &client.pty_lane(),
            &scope,
            WirePtyOutputAttach {
                target: target.clone(),
                service: (&service).into(),
                cursor: 0,
                attach_seq: 0,
            },
        );
        match result {
            Err(error) => assert_eq!(error.code, expected),
            Ok(_) => panic!("invalid Ready was accepted"),
        }
        assert_eq!(cancellations.load(Ordering::Relaxed), 1);
        client.disconnect("output Ready failure test complete");
    }
}
#[test]
fn clean_eof_after_end_preserves_queued_bytes_and_final_parser_credit() {
    let fixture = Fixture::new();
    let remote = fixture.terminal();
    let target = test_support::target(&remote);
    drop(remote);
    let socket = fixture._directory.path().join("d.sock");
    let hello = morino_client::hello_for_socket(&socket, "output-eof-test", "test").unwrap();
    let transport = morino_transport::connect_unix(&socket).unwrap();
    let (receiver, sender) = UnixStream::pair().unwrap();
    let lane = UnixTransport::from_stream(receiver)
        .into_lane(Duration::from_secs(2))
        .unwrap();
    let connector = Arc::new(Connector(Mutex::new(Some(lane))));
    let (client, _) =
        RemoteClient::connect_with_output(transport, &hello, Some(connector)).unwrap();
    let service = client.acquire_workspace(&target.workspace).unwrap();
    let scope = client.workspace_output_scope(&target.workspace.to_api().unwrap());
    let stream = target.terminal;
    let peer = thread::spawn(move || {
        let mut peer = UnixTransport::from_stream(sender);
        for message in [
            OutputMessage::Ready {
                stream,
                generation: 1,
                first: 0,
                next: 4,
                cursor: 0,
                window: OUTPUT_WINDOW_BYTES,
                prelude: Vec::new(),
            },
            OutputMessage::Metadata(
                serde_json::to_vec(&WirePtyOutputMetadata {
                    schema: WIRE_SCHEMA_VERSION,
                    status: WirePtyStatus::Exited { code: 0 },
                    program_status: None,
                    agent: None,
                    focus_owned: true,
                    size: None,
                })
                .unwrap(),
            ),
            OutputMessage::Data {
                generation: 1,
                offset: 0,
                bytes: b"tail".to_vec(),
            },
            OutputMessage::End {
                generation: 1,
                next: 4,
            },
        ] {
            peer.send(&message.encode().unwrap()).unwrap();
        }
        // Drop, rather than shutdown/reset, so the receiver sees clean EOF.
    });
    let output = OutputProbe::open(
        &client.pty_lane(),
        &scope,
        WirePtyOutputAttach {
            target,
            service: (&service).into(),
            cursor: 0,
            attach_seq: 0,
        },
    )
    .unwrap();
    peer.join().unwrap();
    wait(|| output.clean_eof());
    let mut bytes = Vec::new();
    let mut ended = false;
    while let Some(event) = output.try_pull().unwrap() {
        bytes.extend_from_slice(&event.bytes);
        output.parsed(event.next).unwrap();
        ended |= matches!(event.status, WirePtyStatus::Exited { code: 0 });
    }
    assert_eq!(bytes, b"tail");
    assert!(ended);
    assert_eq!(output.outstanding(), 0);
}
