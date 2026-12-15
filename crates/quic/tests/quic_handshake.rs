use std::{sync::mpsc, thread, time::Duration};

use octarium_protocol::{
    ChannelId, ClientIdentity as ProtocolClientIdentity, Epoch, FrameKind, Hello, Limits,
    PROTOCOL_VERSION, ServerIdentity as ProtocolServerIdentity, WireSchemaRange, decode_payload,
    encode, encode_payload,
};
use octarium_quic::{
    ClientAuthority, ClientIdentity, ClientKey, QuicClient, QuicClientSession, QuicServer,
    QuicServerSession, ServerIdentity,
};
use octarium_transport::{Transport, accept_with, connect_with};

fn protocol_hello() -> Hello {
    Hello {
        version: PROTOCOL_VERSION,
        wire_schema_min: 10,
        wire_schema_max: 10,
        client: ProtocolClientIdentity {
            name: "octarium-quic-tests".to_owned(),
            version: "0.0.0".to_owned(),
        },
        limits: Limits::default(),
        credential: None,
    }
}

fn protocol_server() -> ProtocolServerIdentity {
    ProtocolServerIdentity {
        backend_id: "quic-test".to_owned(),
        epoch: Epoch(1),
        hostname: None,
    }
}

fn wire_schema() -> WireSchemaRange {
    WireSchemaRange::new(10, 10)
}

fn enrolled_client(authority: &ClientAuthority) -> ClientIdentity {
    let key = ClientKey::generate("test-client").expect("client key");
    let chain = authority
        .issue(key.csr_der().as_ref())
        .expect("client cert");
    key.finish(chain)
}

#[test]
fn quic_handshake_moves_a_frame_and_exports_keying_material() {
    let server_identity = ServerIdentity::generate("server").expect("server identity");
    let pin = server_identity.spki;
    let authority = ClientAuthority::generate("client-ca").expect("client CA");
    let client_identity = enrolled_client(&authority);

    let server = QuicServer::bind(
        "127.0.0.1:0".parse().expect("bind address"),
        &server_identity,
        &authority.certificate(),
    )
    .expect("server bind");
    let address = server.local_addr().expect("bound address");
    let (export_tx, export_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();

    let server_thread = thread::spawn(move || {
        let connection = server.accept().expect("server accept");
        assert!(
            connection.peer_identity().is_some(),
            "the enrolled client certificate must reach the server"
        );
        let mut exported = [0u8; 32];
        connection
            .export_keying_material(&mut exported, b"octarium-enroll", b"test-context")
            .expect("server exporter");
        export_tx.send(exported).expect("send exporter");

        let lane = connection.accept_bi().expect("control stream");
        let (session, mut lane) = accept_with(
            lane,
            protocol_server(),
            Limits::default(),
            wire_schema(),
            |hello| hello.check(),
        )
        .expect("server handshake");

        let frame = lane.receive().expect("ping frame");
        let (header, _) = decode_payload(&frame, &session.limits).expect("ping payload");
        assert_eq!(header.kind, FrameKind::Ping);

        let reply =
            encode(FrameKind::Pong, ChannelId::CONTROL, &(), &session.limits).expect("pong frame");
        lane.send(&reply).expect("pong send");

        let large = lane.receive().expect("large frame");
        let (header, payload) = decode_payload(&large, &session.limits).expect("large payload");
        assert_eq!(header.kind, FrameKind::Event);
        assert_eq!(payload.len(), 256 * 1024);

        let _ = done_rx.recv_timeout(Duration::from_secs(5));
    });

    let client = QuicClient::connect(address, pin, Some(&client_identity)).expect("client connect");
    let lane = client.open_bi().expect("control stream");

    let (session, mut lane) = connect_with(lane, &protocol_hello()).expect("client handshake");
    assert_eq!(session.wire_schema, 10);
    assert!(
        client.connection().peer_identity().is_some(),
        "the server certificate must reach the client"
    );

    let mut exported = [0u8; 32];
    client
        .connection()
        .export_keying_material(&mut exported, b"octarium-enroll", b"test-context")
        .expect("client exporter");
    assert_eq!(
        exported,
        export_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("server exporter")
    );

    let frame =
        encode(FrameKind::Ping, ChannelId::CONTROL, &(), &session.limits).expect("ping frame");
    lane.send(&frame).expect("ping send");

    let reply = lane
        .receive_timeout(Duration::from_secs(5))
        .expect("pong frame");
    let (header, _) = decode_payload(&reply, &session.limits).expect("pong payload");
    assert_eq!(header.kind, FrameKind::Pong);

    let payload = vec![b'x'; 256 * 1024];
    let large = encode_payload(
        FrameKind::Event,
        ChannelId::new(1),
        &payload,
        &session.limits,
    )
    .expect("large frame");
    lane.send(&large).expect("large send");

    done_tx.send(()).expect("release server");
    server_thread.join().expect("server thread");
}

#[test]
fn quic_session_routes_request_subscription_and_control_lanes() {
    let server_identity = ServerIdentity::generate("server").expect("server identity");
    let pin = server_identity.spki;
    let authority = ClientAuthority::generate("client-ca").expect("client CA");
    let client_identity = enrolled_client(&authority);

    let server = QuicServer::bind(
        "127.0.0.1:0".parse().expect("bind address"),
        &server_identity,
        &authority.certificate(),
    )
    .expect("server bind");
    let address = server.local_addr().expect("bound address");
    let (done_tx, done_rx) = mpsc::channel();

    let server_thread = thread::spawn(move || {
        let mut session = QuicServerSession::accept(
            &server,
            protocol_server(),
            Limits::default(),
            wire_schema(),
            |hello| hello.check(),
        )
        .expect("server handshake");

        let mut request = session.accept_stream().expect("request stream");
        let frame = request.receive().expect("request frame");
        let (header, payload) =
            decode_payload(&frame, &session.session().limits).expect("request payload");
        assert_eq!(header.kind, FrameKind::Request);
        assert_eq!(payload, b"request");

        let ping = session.control().receive().expect("control ping");
        let (header, _) =
            decode_payload(&ping, &session.session().limits).expect("control ping payload");
        assert_eq!(header.kind, FrameKind::Ping);
        let pong = encode(
            FrameKind::Pong,
            ChannelId::CONTROL,
            &(),
            &session.session().limits,
        )
        .expect("pong frame");
        session.control().send(&pong).expect("pong send");

        let result = encode_payload(
            FrameKind::Result,
            ChannelId::new(1),
            b"result",
            &session.session().limits,
        )
        .expect("result frame");
        request.send(&result).expect("result send");
        request.shutdown().expect("result finish");

        let mut subscription = session.accept_stream().expect("subscription stream");
        let frame = subscription.receive().expect("subscribe frame");
        let (header, _) =
            decode_payload(&frame, &session.session().limits).expect("subscribe payload");
        assert_eq!(header.kind, FrameKind::Subscribe);

        let snapshot = encode_payload(
            FrameKind::Snapshot,
            ChannelId::new(1),
            b"snapshot",
            &session.session().limits,
        )
        .expect("snapshot frame");
        subscription.send(&snapshot).expect("snapshot send");
        let event = encode_payload(
            FrameKind::Event,
            ChannelId::new(1),
            b"event",
            &session.session().limits,
        )
        .expect("event frame");
        subscription.send(&event).expect("event send");

        let _ = done_rx.recv_timeout(Duration::from_secs(5));
    });

    let client = QuicClient::connect(address, pin, Some(&client_identity)).expect("client connect");
    let mut session =
        QuicClientSession::connect(client, &protocol_hello()).expect("client handshake");
    assert_eq!(session.session().wire_schema, 10);

    let mut request = session.open_stream().expect("request stream");
    let request_frame = encode_payload(
        FrameKind::Request,
        ChannelId::new(1),
        b"request",
        &session.session().limits,
    )
    .expect("request frame");
    request.send(&request_frame).expect("request send");

    let ping = encode(
        FrameKind::Ping,
        ChannelId::CONTROL,
        &(),
        &session.session().limits,
    )
    .expect("ping frame");
    session.control().send(&ping).expect("ping send");
    let pong = session.control().receive().expect("pong frame");
    let (header, _) = decode_payload(&pong, &session.session().limits).expect("pong payload");
    assert_eq!(header.kind, FrameKind::Pong);

    let result = request.receive().expect("result frame");
    let (header, payload) =
        decode_payload(&result, &session.session().limits).expect("result payload");
    assert_eq!(header.kind, FrameKind::Result);
    assert_eq!(payload, b"result");

    let mut subscription = session.open_stream().expect("subscription stream");
    let subscribe = encode_payload(
        FrameKind::Subscribe,
        ChannelId::new(1),
        b"subscribe",
        &session.session().limits,
    )
    .expect("subscribe frame");
    subscription.send(&subscribe).expect("subscribe send");

    let snapshot = subscription.receive().expect("snapshot frame");
    let (header, payload) =
        decode_payload(&snapshot, &session.session().limits).expect("snapshot payload");
    assert_eq!(header.kind, FrameKind::Snapshot);
    assert_eq!(payload, b"snapshot");
    let event = subscription.receive().expect("event frame");
    let (header, payload) =
        decode_payload(&event, &session.session().limits).expect("event payload");
    assert_eq!(header.kind, FrameKind::Event);
    assert_eq!(payload, b"event");

    done_tx.send(()).expect("release server");
    server_thread.join().expect("server thread");
}

#[test]
fn client_authentication_is_optional() {
    let server_identity = ServerIdentity::generate("server").expect("server identity");
    let pin = server_identity.spki;
    let authority = ClientAuthority::generate("client-ca").expect("client CA");

    let server = QuicServer::bind(
        "127.0.0.1:0".parse().expect("bind address"),
        &server_identity,
        &authority.certificate(),
    )
    .expect("server bind");
    let address = server.local_addr().expect("bound address");

    let server_thread = thread::spawn(move || {
        let connection = server.accept().expect("server accept");
        assert!(
            connection.peer_identity().is_none(),
            "a certificate-less enrollment connection must be accepted"
        );
    });

    let _client = QuicClient::connect(address, pin, None).expect("anonymous connect");
    server_thread.join().expect("server thread");
}
