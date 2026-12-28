//! One connected client: handshake, then bounded frame exchange.

use std::{
    error::Error,
    fmt::{Display, Formatter},
    time::Duration,
};

use morino_protocol::{
    self as protocol, ChannelId, CodecError, FrameHeader, FrameKind, Hello, Limits, OperationName,
    OperationRequest, OperationResult, RequestId, ServerIdentity, decode_payload,
};
use morino_transport::{HandshakeError, Session, Transport, TransportError, connect_with};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use super::unix::UnixHalf;

/// Why a frame could not cross the connection.
#[derive(Debug)]
pub enum ConnectionError {
    /// The transport is gone or refused the frame for lack of capacity.
    Transport(TransportError),
    /// The peer sent bytes that are not a frame this client accepts, or the
    /// caller tried to send a frame that exceeds the negotiated bound.
    Protocol(CodecError),
    /// The peer answered with a frame the exchange did not expect.
    UnexpectedFrame {
        expected: FrameKind,
        received: FrameKind,
    },
}

impl Display for ConnectionError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(error) => write!(formatter, "the transport failed: {error}"),
            Self::Protocol(error) => write!(formatter, "the frame was refused: {error}"),
            Self::UnexpectedFrame { expected, received } => write!(
                formatter,
                "the peer sent {received:?} where {expected:?} was expected"
            ),
        }
    }
}

impl Error for ConnectionError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            Self::Protocol(error) => Some(error),
            Self::UnexpectedFrame { .. } => None,
        }
    }
}

impl From<TransportError> for ConnectionError {
    fn from(error: TransportError) -> Self {
        Self::Transport(error)
    }
}

impl From<CodecError> for ConnectionError {
    fn from(error: CodecError) -> Self {
        Self::Protocol(error)
    }
}

/// An open client connection.
///
/// `Connection` is the smallest thing a remote adapter needs: it owns the
/// transport, remembers the negotiated session and refuses to encode past the
/// limits the peer agreed to.
pub struct Connection {
    transport: Box<dyn Transport>,
    session: Session,
}

impl Connection {
    /// Perform the client handshake over an already-established transport.
    pub fn open(
        transport: impl Transport + 'static,
        hello: &Hello,
    ) -> Result<Self, HandshakeError> {
        let (session, transport) = connect_with(transport, hello)?;
        Ok(Self {
            transport: Box::new(transport),
            session,
        })
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn server(&self) -> &ServerIdentity {
        &self.session.server
    }

    pub fn limits(&self) -> &Limits {
        &self.session.limits
    }

    /// Highest payload schema both peers can decode.
    pub fn schema(&self) -> u32 {
        self.session.wire_schema
    }

    /// The native adapter already owns I/O splitting and cancellation.
    pub fn from_parts(transport: Box<dyn Transport>, session: Session) -> Self {
        Self { transport, session }
    }

    pub fn has_unix_fd(&self) -> bool {
        self.transport.raw_fd().is_some()
    }

    pub fn into_unix_reader(self) -> std::io::Result<UnixHalf> {
        UnixHalf::new(self.transport)
    }

    /// Send one typed payload under the negotiated limit for `channel`.
    pub fn send<T: Serialize>(
        &mut self,
        kind: FrameKind,
        channel: ChannelId,
        payload: &T,
    ) -> Result<(), ConnectionError> {
        let frame = protocol::encode(kind, channel, payload, &self.session.limits)?;
        self.transport.send(&frame)?;
        Ok(())
    }

    /// Receive one complete frame, blocking until the peer sends one or the
    /// transport closes.
    pub fn receive(&mut self) -> Result<(FrameHeader, Vec<u8>), ConnectionError> {
        let frame = self.transport.receive()?;
        let (header, payload) = decode_payload(&frame, &self.session.limits)?;
        Ok((header, payload.to_vec()))
    }

    /// Receive one frame or a transport timeout, without consuming a partial
    /// frame when the deadline wins.
    pub fn receive_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<(FrameHeader, Vec<u8>), ConnectionError> {
        let frame = self.transport.receive_timeout(timeout)?;
        let (header, payload) = decode_payload(&frame, &self.session.limits)?;
        Ok((header, payload.to_vec()))
    }

    /// Send one named operation and wait for its result.
    ///
    /// This minimal API does not chunk: payloads above the negotiated control
    /// frame limit are refused by `send`; use `RemoteClient` when adaptive
    /// chunked uploads are required.
    ///
    /// Frames a backend may interleave (events, snapshots, keepalives) are
    /// skipped: they belong to subscriptions, not to this exchange.
    pub fn request(
        &mut self,
        id: RequestId,
        name: OperationName,
        arguments: Value,
    ) -> Result<OperationResult, ConnectionError> {
        let request = OperationRequest {
            id,
            name,
            arguments,
        };
        self.send(FrameKind::Request, ChannelId::CONTROL, &request)?;
        loop {
            let (header, payload) = self.receive()?;
            match header.kind {
                FrameKind::Result => {
                    return protocol::deserialize(&payload).map_err(Into::into);
                }
                FrameKind::Event | FrameKind::Snapshot | FrameKind::Pong | FrameKind::Resync => {
                    continue;
                }
                received => {
                    return Err(ConnectionError::UnexpectedFrame {
                        expected: FrameKind::Result,
                        received,
                    });
                }
            }
        }
    }

    /// Receive one frame and decode its payload as `T`.
    pub fn receive_as<T: DeserializeOwned>(&mut self) -> Result<(FrameHeader, T), ConnectionError> {
        let (header, payload) = self.receive()?;
        let value = protocol::deserialize::<T>(&payload)?;
        Ok((header, value))
    }
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroU32, thread};

    use morino_protocol::{
        self as protocol, ChannelId, ClientIdentity, CodecError, Epoch, FrameKind, Hello, Limits,
        OperationName, OperationRequest, OperationResult, PROTOCOL_VERSION, Refusal, RequestId,
        ServerIdentity, WireSchemaRange, decode_payload, deserialize, encode,
    };
    use morino_transport::{
        HandshakeError, MemoryTransport, Session, Transport, accept_with, duplex,
    };
    use morino_wire::{MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION};
    use serde_json::Value;

    use crate::ipc::{Connection, ConnectionError};

    fn hello() -> Hello {
        Hello {
            version: PROTOCOL_VERSION,
            wire_schema_min: MIN_WIRE_SCHEMA_VERSION,
            wire_schema_max: WIRE_SCHEMA_VERSION,
            client: ClientIdentity {
                name: "morino-client-tests".to_owned(),
                version: "0.0.0".to_owned(),
            },
            limits: Limits::default(),
            credential: None,
        }
    }

    fn wire_schema() -> WireSchemaRange {
        WireSchemaRange::new(MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION)
    }

    fn server() -> ServerIdentity {
        ServerIdentity {
            backend_id: "local".to_owned(),
            epoch: Epoch(7),
            hostname: None,
            app_version: None,
        }
    }

    /// Answer one request frame with the same payload, so a test can assert that
    /// the lane survived a refused send.
    fn echo(lane: MemoryTransport, session: &Session) -> thread::JoinHandle<()> {
        let session = session.clone();
        thread::spawn(move || {
            let mut lane = lane;
            let frame = lane.receive().expect("the request frame");
            let (header, payload) =
                decode_payload(&frame, &session.limits).expect("a valid request");
            assert_eq!(header.kind, FrameKind::Ping);
            let reply = protocol::encode_payload(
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
            let (header, payload) =
                decode_payload(&frame, &session.limits).expect("a valid request");
            assert_eq!(header.kind, FrameKind::Request);
            let request: OperationRequest = deserialize(payload).expect("the request payload");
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
            let result = OperationResult::new(
                request.id.clone(),
                protocol::Outcome::completed(serde_json::json!({"ok": true})),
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

        let id = RequestId::new("local", Epoch(7), 1);
        let name = OperationName::new("backend.info").expect("a valid name");
        let result = connection
            .request(id.clone(), name.clone(), Value::Null)
            .expect("the result");
        let request = answer.join().expect("the server thread");
        assert_eq!(request.id, id);
        assert_eq!(request.name, name);
        assert_eq!(result.id, id);
        assert_eq!(
            result.outcome,
            protocol::Outcome::completed(serde_json::json!({"ok": true}))
        );
    }
}
