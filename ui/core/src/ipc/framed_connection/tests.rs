use std::{num::NonZeroU32, thread};

use octarium_protocol::{
    ChannelId, CodecError, Epoch, FrameKind, Hello, Limits, PROTOCOL_VERSION, Refusal,
    ServerIdentity, WireSchemaRange, decode_payload, deserialize, encode,
};
use octarium_transport::{
    HandshakeError, MemoryTransport, Session, Transport, accept_with, duplex,
};

use crate::ipc::{Connection, ConnectionError};

fn hello() -> Hello {
    Hello {
        version: PROTOCOL_VERSION,
        wire_schema_min: octarium_wire::MIN_WIRE_SCHEMA_VERSION,
        wire_schema_max: octarium_wire::WIRE_SCHEMA_VERSION,
        client: octarium_protocol::ClientIdentity {
            name: "octarium-client-tests".to_owned(),
            version: "0.0.0".to_owned(),
        },
        limits: Limits::default(),
        credential: None,
    }
}

fn wire_schema() -> WireSchemaRange {
    WireSchemaRange::new(
        octarium_wire::MIN_WIRE_SCHEMA_VERSION,
        octarium_wire::WIRE_SCHEMA_VERSION,
    )
}

fn server() -> ServerIdentity {
    ServerIdentity {
        backend_id: "local".to_owned(),
        epoch: Epoch(7),
        hostname: None,
    }
}

/// Answer one request frame with the same payload, so a test can assert that
/// the lane survived a refused send.
fn echo(lane: MemoryTransport, session: &Session) -> thread::JoinHandle<()> {
    let session = session.clone();
    thread::spawn(move || {
        let mut lane = lane;
        let frame = lane.receive().expect("the request frame");
        let (header, payload) = decode_payload(&frame, &session.limits).expect("a valid request");
        assert_eq!(header.kind, FrameKind::Ping);
        let reply = octarium_protocol::encode_payload(
            FrameKind::Pong,
            ChannelId::CONTROL,
            payload,
            &session.limits,
        )
        .expect("a valid reply");
        lane.send(&reply).expect("the reply frame");
    })
}

#[test]
fn handshake_opens_a_typed_lane() {
    let (client_lane, server_lane) = duplex(4);
    let opened = thread::spawn(move || {
        accept_with(
            server_lane,
            server(),
            Limits::default(),
            wire_schema(),
            |hello| hello.check(),
        )
    });

    let mut connection = Connection::open(client_lane, &hello()).expect("the handshake");
    assert_eq!(connection.server(), &server());
    assert_eq!(connection.limits(), &Limits::default());

    let accepted = opened
        .join()
        .expect("the server thread")
        .expect("the handshake");
    let echo = echo(accepted.1, &accepted.0);

    connection
        .send(FrameKind::Ping, ChannelId::CONTROL, &())
        .expect("the request");
    let (header, payload) = connection.receive().expect("the reply");
    assert_eq!(header.kind, FrameKind::Pong);
    assert_eq!(payload, b"null");
    echo.join().expect("the echo thread");
}

#[test]
fn an_oversized_frame_is_refused_before_it_reaches_the_lane() {
    let (client_lane, server_lane) = duplex(4);
    let offer = Limits {
        max_bulk_frame: NonZeroU32::new(1024).expect("a nonzero bound").get(),
        ..Limits::default()
    };
    let opened = thread::spawn(move || {
        accept_with(server_lane, server(), offer, wire_schema(), |hello| {
            hello.check()
        })
    });

    let mut connection = Connection::open(client_lane, &hello()).expect("the handshake");
    assert_eq!(connection.limits().max_bulk_frame, 1024);
    let accepted = opened
        .join()
        .expect("the server thread")
        .expect("the handshake");
    let echo = echo(accepted.1, &accepted.0);

    let oversized = "x".repeat(2048);
    let refused = connection.send(FrameKind::Result, ChannelId::new(1), &oversized);
    assert!(
        matches!(
            refused,
            Err(ConnectionError::Protocol(CodecError::FrameTooLarge { .. }))
        ),
        "unexpected refusal: {refused:?}"
    );

    connection
        .send(FrameKind::Ping, ChannelId::CONTROL, &())
        .expect("the lane still accepts a bounded frame");
    let (header, _) = connection.receive().expect("the reply");
    assert_eq!(header.kind, FrameKind::Pong);
    echo.join().expect("the echo thread");
}

#[test]
fn a_refusal_ends_the_handshake_without_a_session() {
    let (client_lane, server_lane) = duplex(4);
    let opened = thread::spawn(move || {
        accept_with(
            server_lane,
            self::server(),
            Limits::default(),
            wire_schema(),
            |_| Err(Refusal::busy()),
        )
    });

    let refused = Connection::open(client_lane, &hello());
    assert!(
        matches!(refused, Err(HandshakeError::Refused(_))),
        "unexpected handshake result: {:?}",
        refused.err()
    );
    assert!(opened.join().expect("the server thread").is_err());
}

#[test]
fn a_plain_json_payload_round_trips() {
    let (client_lane, server_lane) = duplex(4);
    let opened = thread::spawn(move || {
        accept_with(
            server_lane,
            server(),
            Limits::default(),
            wire_schema(),
            |hello| hello.check(),
        )
    });
    let mut connection = Connection::open(client_lane, &hello()).expect("the handshake");
    let accepted = opened
        .join()
        .expect("the server thread")
        .expect("the handshake");

    let worker = thread::spawn(move || {
        let mut lane = accepted.1;
        let frame = lane.receive().expect("the request frame");
        let (_, payload) = decode_payload(&frame, &accepted.0.limits).expect("a valid request");
        let value: Vec<u32> = deserialize(payload).expect("the typed payload");
        let reply = encode(
            FrameKind::Result,
            ChannelId::new(2),
            &value,
            &accepted.0.limits,
        )
        .expect("a valid reply");
        lane.send(&reply).expect("the reply frame");
    });

    connection
        .send(FrameKind::Request, ChannelId::new(2), &vec![1_u32, 2, 3])
        .expect("the request");
    let (header, value): (_, Vec<u32>) = connection.receive_as().expect("the reply");
    assert_eq!(header.kind, FrameKind::Result);
    assert_eq!(value, vec![1, 2, 3]);
    worker.join().expect("the worker thread");
}

#[test]
fn a_request_returns_its_result_and_skips_interleaved_events() {
    let (client_lane, server_lane) = duplex(8);
    let opened = thread::spawn(move || {
        accept_with(
            server_lane,
            server(),
            Limits::default(),
            wire_schema(),
            |hello| hello.check(),
        )
    });
    let mut connection = Connection::open(client_lane, &hello()).expect("the handshake");
    let session = opened
        .join()
        .expect("the server thread")
        .expect("the session");

    let answer = thread::spawn(move || {
        let (session, mut lane) = session;
        let frame = lane.receive().expect("the request frame");
        let (header, payload) = decode_payload(&frame, &session.limits).expect("a valid request");
        assert_eq!(header.kind, FrameKind::Request);
        let request: octarium_protocol::OperationRequest =
            deserialize(payload).expect("the request payload");
        // Events a subscription may interleave do not belong to this exchange.
        let event = encode(
            FrameKind::Event,
            ChannelId::new(3),
            &serde_json::json!({"kind": "session.changed"}),
            &session.limits,
        )
        .expect("an event frame");
        lane.send(&event).expect("the event");
        let resync = encode(
            FrameKind::Resync,
            ChannelId::new(4),
            &serde_json::json!({"subscription": 1, "revision": 3}),
            &session.limits,
        )
        .expect("a resync frame");
        lane.send(&resync).expect("the resync");
        let result = octarium_protocol::OperationResult::new(
            request.id.clone(),
            octarium_protocol::Outcome::completed(serde_json::json!({"ok": true})),
        );
        let reply = encode(
            FrameKind::Result,
            ChannelId::CONTROL,
            &result,
            &session.limits,
        )
        .expect("a result frame");
        lane.send(&reply).expect("the result");
        request
    });

    let id = octarium_protocol::RequestId::new("local", Epoch(7), 1);
    let name = octarium_protocol::OperationName::new("backend.info").expect("a valid name");
    let result = connection
        .request(id.clone(), name.clone(), serde_json::Value::Null)
        .expect("the result");
    let request = answer.join().expect("the server thread");
    assert_eq!(request.id, id);
    assert_eq!(request.name, name);
    assert_eq!(result.id, id);
    assert_eq!(
        result.outcome,
        octarium_protocol::Outcome::completed(serde_json::json!({"ok": true}))
    );
}
