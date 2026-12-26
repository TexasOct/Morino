# morino-relay

Provider-agnostic WAN relay abstraction (L2), `MorinoRelayV1` three-role HMAC authentication, and the Cloudflare Worker Durable Object WebSocket transport implementation.

## Responsibilities

- Define the provider-neutral relay contract (`RelayProviderKind`, `RelayStatus`, `RelayHostConfig`, `RelayEndpoint`, `RelayClientGrant`, `RelayHostControl`, `RelayDialer`).
- Implement `MorinoRelayV1` domain-separated key derivation, short-lived header signing, and constant-time verification for `host`, `client`, and `pair` roles.
- Implement a self-contained RFC 6455 WebSocket client (`ws`) with single-write framing, cached TLS 1.3 config, and cancel-safe full-duplex splitting.
- Implement the Cloudflare Worker / native-compatible host/client driver (`cloudflare`) with backward-compatible pre-warmed standby stream pooling (`/v1/host/standby`), bridged into `morino-transport`'s `RelayConnector`.
- Provide the transport-generic integrated server engine (`server`) supporting `--mode auto|relay-only|p2p-only`, RFC 5389 UDP STUN reflection (`stun`), and `is`-based Sans-IO ICE P2P hole-punching (`p2p`) consumed by `apps/morino-relay` (`morino-relay-server`), daemon, and client.
- Reserve the `Tailscale` provider variant for future in-app `tsnet` integration without leaking provider details into pairing or business TLS layers.

## Boundaries

- Relays carry only opaque byte pipes. Inner TLS 1.3 with SPKI pinning and per-device mTLS stays end-to-end between client and daemon.
- Verification target: `L1/relay/lib` (`tests/harness.toml`).
