# morino-quic

QUIC endpoint, identity pinning and a framed lane for a remote backend.

**Layer**: L2. Transport mechanics only: `morino-protocol` owns frames and handshake,
`morino-wire` owns payloads.

## Entry points

| Module | Owns |
| --- | --- |
| `paired.rs` | async paired mTLS LAN QUIC listener/client (`morino-remote-quic/1`) with multiplexed business and PTY `FrameLane` streams |
| `endpoint.rs` | client/server endpoint construction, ALPN |
| `identity.rs` | certificate generation and SPKI pin verification |
| `session.rs` | connection setup and lifetime |
| `stream.rs` | one bidirectional stream exposed as an `morino_transport::Transport` |
| `error.rs` | transport-level failures |

## Boundaries

- The server is trusted by an SPKI pin, not the public Web PKI.
- 0-RTT and datagrams are disabled; connection migration is disabled in this iteration.
- A lane moves exactly one frame per call and never splits or merges frames.
- QUIC stream identifiers stay inside this crate.
- Paired LAN connections share UDP port `47879` with TCP+TLS using the same persistent identity and client CA (`remote_tls`), racing QUIC (0ms) against TCP+TLS/Relay (150ms head-start). Set `MORINO_DISABLE_QUIC=1` on the client to force TCP/Relay.

## Verify

```sh
cargo nextest run -p morino-quic --lib
cargo nextest run -p morino-quic --test quic_handshake
```
