//! Control handshake plus stream opening for a connected QUIC peer.
//!
//! The control stream is the first client-initiated bidirectional stream. After
//! the protocol handshake it carries `Ping`/`Pong`, cancellation and outcome
//! lookups. Requests and subscriptions open independent bidirectional streams so
//! a slow lane cannot block control.
use morino_protocol::{Hello, Limits, Refusal, ServerIdentity, WireSchemaRange};
use morino_transport::{Session, accept_with, connect_with};

use crate::{
    endpoint::{QuicClient, QuicConnection, QuicServer},
    error::QuicError,
    stream::QuicStream,
};

/// A client connection whose control stream completed the protocol handshake.
pub struct QuicClientSession {
    control: QuicStream,
    client: QuicClient,
    session: Session,
}

impl QuicClientSession {
    /// Complete the control handshake and keep the connection for new streams.
    pub fn connect(client: QuicClient, hello: &Hello) -> Result<Self, QuicError> {
        let control = client.open_bi()?;
        let (session, control) = connect_with(control, hello)
            .map_err(|error| QuicError::Connection(error.to_string()))?;
        Ok(Self {
            control,
            client,
            session,
        })
    }

    /// Negotiated backend identity, limits and payload schema.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// The control lane. Keepalive, cancellation and outcome lookups belong here.
    pub fn control(&mut self) -> &mut QuicStream {
        &mut self.control
    }

    /// Open an independent request, subscription or bulk stream.
    pub fn open_stream(&self) -> Result<QuicStream, QuicError> {
        self.client.open_bi()
    }

    /// The underlying connection, for peer identity and exporter access.
    pub fn connection(&self) -> &QuicConnection {
        self.client.connection()
    }
}

/// A server connection after the control handshake.
pub struct QuicServerSession {
    control: QuicStream,
    connection: QuicConnection,
    session: Session,
}

impl QuicServerSession {
    /// Accept one connection and complete the control handshake.
    pub fn accept(
        server: &QuicServer,
        identity: ServerIdentity,
        limits: Limits,
        wire_schema: WireSchemaRange,
        admission: impl FnOnce(&Hello) -> Result<(), Refusal>,
    ) -> Result<Self, QuicError> {
        let connection = server.accept()?;
        let control = connection.accept_bi()?;
        let (session, control) = accept_with(control, identity, limits, wire_schema, admission)
            .map_err(|error| QuicError::Connection(error.to_string()))?;
        Ok(Self {
            control,
            connection,
            session,
        })
    }

    /// Negotiated backend identity, limits and payload schema.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// The control lane.
    pub fn control(&mut self) -> &mut QuicStream {
        &mut self.control
    }

    /// Accept the next independent stream from the client.
    pub fn accept_stream(&self) -> Result<QuicStream, QuicError> {
        self.connection.accept_bi()
    }

    /// The underlying connection, for peer identity and exporter access.
    pub fn connection(&self) -> &QuicConnection {
        &self.connection
    }
}
