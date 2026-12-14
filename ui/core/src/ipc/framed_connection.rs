//! One connected client: handshake, then bounded frame exchange.

use octarium_protocol::{
    ChannelId, CodecError, FrameHeader, FrameKind, Hello, Limits, OperationName, OperationRequest,
    OperationResult, RequestId, ServerIdentity, decode_payload,
};
use octarium_transport::{HandshakeError, Session, Transport, TransportError, connect_with};
use serde::{Serialize, de::DeserializeOwned};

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

impl std::fmt::Display for ConnectionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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

impl std::error::Error for ConnectionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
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

    pub fn into_unix_reader(self) -> std::io::Result<super::unix::UnixHalf> {
        super::unix::UnixHalf::new(self.transport)
    }

    /// Send one typed payload under the negotiated limit for `channel`.
    pub fn send<T: Serialize>(
        &mut self,
        kind: FrameKind,
        channel: ChannelId,
        payload: &T,
    ) -> Result<(), ConnectionError> {
        let frame = octarium_protocol::encode(kind, channel, payload, &self.session.limits)?;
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
        timeout: std::time::Duration,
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
        arguments: serde_json::Value,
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
                    return octarium_protocol::deserialize(&payload).map_err(Into::into);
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
        let value = octarium_protocol::deserialize::<T>(&payload)?;
        Ok((header, value))
    }
}

#[cfg(test)]
mod tests;
