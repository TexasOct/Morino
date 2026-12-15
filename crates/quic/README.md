# octarium-quic

QUIC endpoint, identity pinning and a framed lane for a remote backend.

**Layer**: L2. Transport mechanics only: `octarium-protocol` owns frames and handshake,
`octarium-wire` owns payloads.

## Entry points

| Module | Owns |
| --- | --- |
| `endpoint.rs` | client/server endpoint construction, ALPN |
| `identity.rs` | certificate generation and SPKI pin verification |
| `session.rs` | connection setup and lifetime |
| `stream.rs` | one bidirectional stream exposed as an `octarium_transport::Transport` |
| `error.rs` | transport-level failures |

## Boundaries

- The server is trusted by an SPKI pin, not the public Web PKI.
- 0-RTT and datagrams are disabled; connection migration is disabled in this iteration.
- A lane moves exactly one frame per call and never splits or merges frames.
- QUIC stream identifiers stay inside this crate.
- Remote authentication on the daemon listener is still a development stub; do not
  present this crate as a shipped remote product.

## Verify

```sh
cargo nextest run -p octarium-quic --lib
cargo nextest run -p octarium-quic --test quic_handshake
```
