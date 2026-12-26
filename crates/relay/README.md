# morino-relay

Provider-agnostic WAN relay abstraction (L2), `MorinoRelayV1` three-role HMAC authentication, and the Cloudflare Worker Durable Object WebSocket transport implementation.

## Responsibilities

- Define the provider-neutral relay contract (`RelayProviderKind`, `RelayStatus`, `RelayHostConfig`, `RelayEndpoint`, `RelayClientGrant`, `RelayHostControl`, `RelayDialer`).
- Implement `MorinoRelayV1` domain-separated key derivation, short-lived header signing, and constant-time verification for `host`, `client`, and `pair` roles.
- Implement a self-contained RFC 6455 WebSocket client (`ws`) and the Cloudflare Worker host/client driver (`cloudflare`), bridged into `morino-transport`'s `RelayConnector`.
- Reserve the `Tailscale` provider variant for future in-app `tsnet` integration without leaking provider details into pairing or business TLS layers.

## Boundaries

- Relays carry only opaque byte pipes. Inner TLS 1.3 with SPKI pinning and per-device mTLS stays end-to-end between client and daemon.
- Verification target: `L1/relay/lib` (`tests/harness.toml`).
