//! Provider-agnostic WAN relay model, `MorinoRelayV1` authentication, and
//! Cloudflare Worker WebSocket transport.
//!
//! Relays carry only opaque bidirectional byte streams. Morino's inner TLS 1.3
//! with server SPKI pinning and per-device mTLS runs end-to-end inside every
//! relayed stream.
pub mod auth;
pub mod cloudflare;
#[cfg(any(test, feature = "test-support"))]
pub mod mock_server;
mod model;
pub mod p2p;
pub mod protocol;
pub mod server;
pub mod stun;
pub mod ws;

pub use auth::{
    AUTHORIZATION_SCHEME, AuthError, MAX_CLOCK_SKEW_SECS, MAX_HOST_CLIENT_TTL_SECS,
    MAX_PAIR_TTL_SECS, PROTOCOL_VERSION, RelayClaims, RelayRole, derive_device_key,
    derive_host_key, derive_pair_key, generate_relay_secret, normalize_host_id, sign_authorization,
    sign_client_connect_header, sign_host_control_header, sign_host_standby_header,
    sign_host_stream_header, sign_pair_token, verify_authorization,
};
pub use model::{
    P2pHostEvent, P2pHostSignaling, RelayClientGrant, RelayConnectorAdapter, RelayDialer,
    RelayEndpoint, RelayHostConfig, RelayHostControl, RelayIncoming, RelayProviderKind,
    RelayStatus, build_p2p_dialer, build_pairing_dialer, build_relay_dialer, start_relay_host,
    to_transport_connector,
};
