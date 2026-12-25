# morino-protocol

Wire format: frame layout, version and ALPN identity, negotiated limits and the
handshake envelopes. It owns bytes, not services, and depends on no other workspace
crate.

**Layer**: L0. Byte contract shared by local and remote lanes.

## Entry points

| Module | Owns |
| --- | --- |
| `frame.rs` | fixed-width frame header, kinds, epochs |
| `version.rs` | `PROTOCOL_VERSION`, `MIN_PROTOCOL_VERSION`, ALPN, compatibility |
| `handshake.rs` | `Hello`/`Ready`, refusal reasons, field-wise limit negotiation |
| `codec.rs` | encode/decode with the negotiated limits |
| `chunk.rs` / `history_data.rs` | bounded binary payloads |
| `pty_output.rs` | dedicated PTY message framing |
| `limits.rs` | defaults, bounds and validation |
| `operation.rs` / `backend.rs` | operation envelope and backend-facing values |
| `wire_schema.rs` | payload schema negotiation values |

## Boundaries

- Business objects are JSON; chunk and PTY payloads are bounded binary behind the
  versioned header.
- No host paths, `Instant` deadlines or shared ownership: those are mapped before
  encoding.
- Limits travel in the handshake and negotiate to the smaller value; a peer never
  assumes a limit it did not receive.
- Frame split/merge is a transport error, never silently reassembled.

## Verify

```sh
cargo nextest run -p morino-protocol --lib
```
