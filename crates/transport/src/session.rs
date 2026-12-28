//! The handshake every lane completes before an operation frame is legal.
//!
//! This is contract-level code: it works over any [`Transport`](crate::Transport)
//! implementation and does not know whether the bytes travel over a Unix socket,
//! TCP, an in-memory duplex or QUIC.
//!
//! The client sends `Hello` with its limits and payload-schema range; the server
//! answers `Ready` with its identity, epoch, limits and range, or `Refuse`. Both
//! sides then use the field-wise minimum and the highest common schema. The server
//! decides admission through a caller-supplied closure, so credential and workspace
//! policy stay outside this crate.
use std::{error::Error, fmt, time::Duration};

use morino_protocol::{
    ChannelId, CodecError, FrameKind, Hello, Limits, PROTOCOL_VERSION, Ready, Refusal,
    ServerIdentity, WireSchemaRange, decode_payload, deserialize, encode, encode_payload,
    negotiate, serialize,
};

use crate::transport::{Transport, TransportError};

/// What both peers agreed on after a completed handshake.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    /// Backend identity and epoch.
    pub server: ServerIdentity,
    /// Negotiated limits; the field-wise minimum of both offers.
    pub limits: Limits,
    /// Highest payload schema both peers can decode.
    pub wire_schema: u32,
}

/// Why a handshake did not complete.
#[derive(Debug)]
pub enum HandshakeError {
    /// The lane failed before the exchange finished.
    Transport(TransportError),
    /// A frame was malformed, oversized or outside this version.
    Protocol(CodecError),
    /// The peer sent an operation frame where the handshake required another.
    UnexpectedFrame {
        /// Frame the exchange required next.
        expected: FrameKind,
        /// Frame the peer sent instead.
        received: FrameKind,
    },
    /// The server refused the connection.
    Refused(Refusal),
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => write!(formatter, "handshake transport failed: {error}"),
            Self::Protocol(error) => write!(formatter, "handshake frame failed: {error}"),
            Self::UnexpectedFrame { expected, received } => write!(
                formatter,
                "handshake expected {expected:?}, received {received:?}"
            ),
            Self::Refused(refusal) => write!(formatter, "handshake refused: {refusal:?}"),
        }
    }
}

impl Error for HandshakeError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            Self::Protocol(error) => Some(error),
            Self::UnexpectedFrame { .. } | Self::Refused(_) => None,
        }
    }
}

impl From<TransportError> for HandshakeError {
    fn from(error: TransportError) -> Self {
        Self::Transport(error)
    }
}

impl From<CodecError> for HandshakeError {
    fn from(error: CodecError) -> Self {
        Self::Protocol(error)
    }
}

/// Client side of the handshake.
///
/// Returns the server identity and the negotiated limits, or the server's
/// refusal. A refusal is a completed exchange, not a transport failure.
pub fn connect(transport: impl Transport, hello: &Hello) -> Result<Session, HandshakeError> {
    connect_with(transport, hello).map(|(session, _)| session)
}

/// Client side of the handshake that keeps the lane open for operation frames.
pub fn connect_with<T: Transport>(
    transport: T,
    hello: &Hello,
) -> Result<(Session, T), HandshakeError> {
    connect_with_reply_timeout(transport, hello, None)
}

/// As in `connect_with`, with an optional limit on waiting for Ready.
pub fn connect_with_reply_timeout<T: Transport>(
    mut transport: T,
    hello: &Hello,
    timeout: Option<Duration>,
) -> Result<(Session, T), HandshakeError> {
    hello.check().map_err(HandshakeError::Refused)?;
    let frame = encode(FrameKind::Hello, ChannelId::CONTROL, hello, &hello.limits)?;
    transport.send(&frame)?;

    let reply = match timeout {
        Some(timeout) => transport.receive_timeout(timeout)?,
        None => transport.receive()?,
    };
    let (header, payload) = decode_payload(&reply, &hello.limits)?;
    match header.kind {
        FrameKind::Ready => {
            let ready: Ready = deserialize(payload)?;
            let limits = ready
                .check(&hello.limits)
                .map_err(HandshakeError::Refused)?;
            let wire_schema = ready
                .negotiate_wire_schema(hello.wire_schema())
                .map_err(HandshakeError::Refused)?;
            let session = Session {
                server: ready.server,
                limits,
                wire_schema,
            };
            Ok((session, transport))
        }
        FrameKind::Refuse => Err(HandshakeError::Refused(deserialize(payload)?)),
        received => Err(HandshakeError::UnexpectedFrame {
            expected: FrameKind::Ready,
            received,
        }),
    }
}

/// Server side of the handshake.
///
/// `admission` runs after the hello validates and before `Ready`; returning a
/// refusal sends it to the client and fails the handshake. The returned session
/// is the same one the client received.
pub fn accept(
    transport: impl Transport,
    server: ServerIdentity,
    offer: Limits,
    wire_schema: WireSchemaRange,
    admission: impl FnOnce(&Hello) -> Result<(), Refusal>,
) -> Result<Session, HandshakeError> {
    accept_with(transport, server, offer, wire_schema, admission).map(|(session, _)| session)
}

/// Server side of the handshake that keeps the lane open for operation frames.
pub fn accept_with<T: Transport>(
    mut transport: T,
    server: ServerIdentity,
    offer: Limits,
    wire_schema: WireSchemaRange,
    admission: impl FnOnce(&Hello) -> Result<(), Refusal>,
) -> Result<(Session, T), HandshakeError> {
    let frame = transport.receive()?;
    accept_first_frame(transport, &frame, server, offer, wire_schema, admission)
}

/// Complete a business handshake after a listener classified its first frame.
/// Output lanes must be dispatched separately and never acquire an origin here.
pub fn accept_first_frame<T: Transport>(
    mut transport: T,
    frame: &[u8],
    server: ServerIdentity,
    offer: Limits,
    wire_schema: WireSchemaRange,
    admission: impl FnOnce(&Hello) -> Result<(), Refusal>,
) -> Result<(Session, T), HandshakeError> {
    let (reply, session) = prepare_accept(frame, server, offer, wire_schema, admission)?;
    transport.send(&reply)?;
    Ok((session.map_err(HandshakeError::Refused)?, transport))
}

/// Validate an opening business frame and prepare the Ready or Refuse reply.
/// The carrier must send the reply before returning the negotiated session or
/// reporting the refusal. Malformed frames that cannot be answered fail here.
pub fn prepare_accept(
    frame: &[u8],
    server: ServerIdentity,
    offer: Limits,
    wire_schema: WireSchemaRange,
    admission: impl FnOnce(&Hello) -> Result<(), Refusal>,
) -> Result<(Vec<u8>, Result<Session, Refusal>), HandshakeError> {
    offer
        .validate()
        .map_err(|error| HandshakeError::Refused(Refusal::invalid_request(error)))?;
    wire_schema
        .validate()
        .map_err(|error| HandshakeError::Refused(Refusal::invalid_request(error)))?;
    let ceiling = Limits::default();

    let (header, payload) = decode_payload(frame, &ceiling)?;
    if header.kind != FrameKind::Hello {
        return Err(HandshakeError::UnexpectedFrame {
            expected: FrameKind::Hello,
            received: header.kind,
        });
    }
    let hello: Hello = deserialize(payload)?;
    let decision = hello
        .check()
        .and_then(|()| admission(&hello))
        .and_then(|()| {
            let limits = negotiate(hello.limits, offer).map_err(Refusal::invalid_request)?;
            let negotiated = hello
                .wire_schema()
                .negotiated(wire_schema)
                .ok_or_else(|| Refusal::wire_schema_mismatch(hello.wire_schema(), wire_schema))?;
            Ok((limits, negotiated))
        });

    let reply = match &decision {
        Ok((limits, _)) => encode(
            FrameKind::Ready,
            ChannelId::CONTROL,
            &Ready {
                version: PROTOCOL_VERSION,
                wire_schema_min: wire_schema.min,
                wire_schema_max: wire_schema.max,
                server: server.clone(),
                limits: *limits,
            },
            &ceiling,
        )?,
        Err(refusal) => {
            let mut enriched = refusal.clone();
            if enriched.server_app_version.is_none()
                && let Some(version) = &server.app_version
            {
                enriched = enriched.with_server_app_version(version.clone());
            }
            encode_payload(
                FrameKind::Refuse,
                ChannelId::CONTROL,
                &serialize(&enriched)?,
                &ceiling,
            )?
        }
    };
    let session = decision.map(|(limits, wire_schema)| Session {
        server,
        limits,
        wire_schema,
    });
    Ok((reply, session))
}

#[cfg(test)]
mod tests {
    use morino_protocol::{
        ChannelId, ClientIdentity, CodecError, Epoch, FrameHeader, FrameKind, Hello, Limits,
        PROTOCOL_VERSION, Refusal, RefusalReason, ServerIdentity, WireSchemaRange, encode,
    };

    use super::{HandshakeError, accept, connect};
    use crate::{lanes::duplex, transport::Transport};

    fn hello() -> Hello {
        Hello {
            version: PROTOCOL_VERSION,
            wire_schema_min: 9,
            wire_schema_max: 9,
            client: ClientIdentity {
                name: "morino-desktop".to_owned(),
                version: "0.1.0".to_owned(),
            },
            limits: Limits::default(),
            credential: None,
        }
    }

    fn server() -> ServerIdentity {
        ServerIdentity {
            backend_id: "local".to_owned(),
            epoch: Epoch(1),
            hostname: None,
            app_version: None,
        }
    }

    #[test]
    fn handshake_agrees_on_the_same_session_for_both_sides() {
        let (client_lane, server_lane) = duplex(8);
        let client_offer = Limits {
            max_in_flight: 8,
            ..Limits::default()
        };
        let server_offer = Limits {
            max_event_backlog: 16,
            ..Limits::default()
        };

        let acceptor = std::thread::spawn(move || {
            accept(
                server_lane,
                server(),
                server_offer,
                WireSchemaRange::new(9, 9),
                |_| Ok(()),
            )
        });
        let mut greeting = hello();
        greeting.limits = client_offer;
        let session = connect(client_lane, &greeting).expect("client handshake");
        let served = acceptor.join().expect("join").expect("server handshake");

        assert_eq!(session, served);
        assert_eq!(session.server, server());
        assert_eq!(session.limits.max_in_flight, 8);
        assert_eq!(session.limits.max_event_backlog, 16);
        assert_eq!(session.wire_schema, 9);
    }

    #[test]
    fn handshake_retains_server_hostname_without_changing_authority() {
        let (client_lane, server_lane) = duplex(8);
        let mut identity = server();
        identity.hostname = Some("remote-machine".into());
        let offered = identity.clone();
        let acceptor = std::thread::spawn(move || {
            accept(
                server_lane,
                offered,
                Limits::default(),
                WireSchemaRange::new(9, 9),
                |_| Ok(()),
            )
        });
        let session = connect(client_lane, &hello()).expect("client handshake");
        let served = acceptor.join().expect("join").expect("server handshake");
        assert_eq!(session, served);
        assert_eq!(session.server, identity);
        assert_eq!(session.server.backend_id, server().backend_id);
        assert_eq!(session.server.epoch, server().epoch);
    }

    #[test]
    fn client_refuses_a_version_it_cannot_speak() {
        let (client_lane, _server_lane) = duplex(4);
        let mut greeting = hello();
        greeting.version = PROTOCOL_VERSION + 1;

        assert!(matches!(
            connect(client_lane, &greeting),
            Err(HandshakeError::Refused(Refusal {
                reason: RefusalReason::VersionMismatch { received, .. },
                ..
            })) if received == PROTOCOL_VERSION + 1
        ));
    }

    #[test]
    fn client_refuses_limits_it_cannot_honor() {
        let (client_lane, _server_lane) = duplex(4);
        let mut greeting = hello();
        greeting.limits.max_in_flight = 0;

        assert!(matches!(
            connect(client_lane, &greeting),
            Err(HandshakeError::Refused(Refusal {
                reason: RefusalReason::InvalidRequest,
                ..
            }))
        ));
    }

    #[test]
    fn server_refusal_reaches_the_client() {
        let (client_lane, server_lane) = duplex(8);
        let acceptor = std::thread::spawn(move || {
            accept(
                server_lane,
                server(),
                Limits::default(),
                WireSchemaRange::new(9, 9),
                |_| Err(Refusal::busy()),
            )
        });

        assert!(matches!(
            connect(client_lane, &hello()),
            Err(HandshakeError::Refused(Refusal {
                reason: RefusalReason::Busy,
                ..
            }))
        ));
        assert!(matches!(
            acceptor.join().expect("join"),
            Err(HandshakeError::Refused(_))
        ));
    }

    #[test]
    fn the_first_frame_must_be_a_hello() {
        let (mut client_lane, server_lane) = duplex(4);
        let frame = encode(
            FrameKind::Event,
            ChannelId::CONTROL,
            &hello(),
            &Limits::default(),
        )
        .expect("encode");
        client_lane.send(&frame).expect("send");

        assert!(matches!(
            accept(
                server_lane,
                server(),
                Limits::default(),
                WireSchemaRange::new(9, 9),
                |_| Ok(()),
            ),
            Err(HandshakeError::UnexpectedFrame {
                expected: FrameKind::Hello,
                received: FrameKind::Event
            })
        ));
    }

    #[test]
    fn an_oversized_declared_frame_is_refused_before_its_payload() {
        let (mut client_lane, server_lane) = duplex(4);
        let header = FrameHeader::new(
            FrameKind::Hello,
            ChannelId::CONTROL,
            Limits::default().max_control_frame + 1,
        );
        client_lane.send(&header.encode()).expect("send");

        assert!(matches!(
            accept(
                server_lane,
                server(),
                Limits::default(),
                WireSchemaRange::new(9, 9),
                |_| Ok(()),
            ),
            Err(HandshakeError::Protocol(CodecError::FrameTooLarge { .. }))
        ));
    }

    #[test]
    fn handshake_negotiates_the_highest_common_wire_schema() {
        let (client_lane, server_lane) = duplex(8);
        let acceptor = std::thread::spawn(move || {
            accept(
                server_lane,
                server(),
                Limits::default(),
                WireSchemaRange::new(9, 10),
                |_| Ok(()),
            )
        });

        let session = connect(client_lane, &hello()).expect("client handshake");
        assert_eq!(session.wire_schema, 9);

        let served = acceptor.join().expect("join").expect("server handshake");
        assert_eq!(served.wire_schema, 9);
    }

    #[test]
    fn wire_schema_ranges_must_overlap() {
        let (client_lane, server_lane) = duplex(8);
        let acceptor = std::thread::spawn(move || {
            accept(
                server_lane,
                server(),
                Limits::default(),
                WireSchemaRange::new(10, 10),
                |_| Ok(()),
            )
        });

        match connect(client_lane, &hello()).expect_err("disjoint schema") {
            HandshakeError::Refused(Refusal {
                wire_schema: Some(detail),
                ..
            }) => {
                assert_eq!(detail.supported_min, 10);
                assert_eq!(detail.supported_max, 10);
                assert_eq!(detail.received_min, 9);
                assert_eq!(detail.received_max, 9);
            }
            other => panic!("expected a wire-schema refusal, got {other:?}"),
        }
        assert!(matches!(
            acceptor.join().expect("join"),
            Err(HandshakeError::Refused(_))
        ));
    }
}
