//! ACP protocol v2 support with lossless single-connection fallback to v1.
//!
//! `client_initialize_v2(name)` and `client_initialize_v1(name)` normalize
//! losslessly under `agent-client-protocol`'s `ClientProtocolConnector`, so a
//! v1-only peer (including `agy 1.6.6`) receives a single `initialize` request
//! on a single spawned process without restarting.

use std::sync::{Arc, Mutex};

use agent_client_protocol::{
    Client, ConnectTo, Error, schema::ProtocolVersion, v1::schema as v1, v2::schema as v2,
};

pub(crate) mod driver;
pub(crate) mod subagents;
pub(crate) mod translate;

/// Wraps a single spawned transport so `ClientProtocolConnector` can hand it
/// to the initial v2 handshake without ever expecting a second spawn.
pub(crate) struct OnceTransport<T> {
    inner: Arc<Mutex<Option<T>>>,
}

impl<T> Clone for OnceTransport<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T> OnceTransport<T> {
    pub(crate) fn new(transport: T) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Some(transport))),
        }
    }
}

impl<T: ConnectTo<Client>> ConnectTo<Client> for OnceTransport<T> {
    async fn connect_to(
        self,
        client: impl ConnectTo<agent_client_protocol::Agent>,
    ) -> Result<(), Error> {
        let transport = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or_else(|| Error::internal_error().data("unexpected ACP transport reuse"))?;
        transport.connect_to(client).await
    }
}

/// Build the ACP v2 `initialize` request that normalizes losslessly to
/// [`client_initialize_v1`].
pub(crate) fn client_initialize_v2(client_name: &str) -> v2::InitializeRequest {
    v2::InitializeRequest::new(
        ProtocolVersion::V2,
        v2::Implementation::new(client_name, env!("CARGO_PKG_VERSION")),
    )
}

/// Build the ACP v1 `initialize` request matching [`client_initialize_v2`] under
/// `agent-client-protocol`'s single-connection reuse normalization.
pub(crate) fn client_initialize_v1(client_name: &str) -> v1::InitializeRequest {
    v1::InitializeRequest::new(ProtocolVersion::V1)
        .client_info(v1::Implementation::new(
            client_name,
            env!("CARGO_PKG_VERSION"),
        ))
        .client_capabilities(
            v1::ClientCapabilities::new().session(
                v1::ClientSessionCapabilities::new().config_options(
                    v1::SessionConfigOptionsCapabilities::new()
                        .boolean(v1::BooleanConfigOptionCapabilities::new()),
                ),
            ),
        )
}

#[cfg(test)]
mod tests;
