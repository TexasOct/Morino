# morino-transport

Framed lanes between a client and a backend process. Two layers: the contract (one
complete frame per call, `Hello`/`Ready` on every lane) and the lane implementations.

**Layer**: L1. Framing, versions and limits stay in `morino-protocol`.

## Entry points

| Module | Owns |
| --- | --- |
| `transport.rs` | `Transport` trait, frame-per-call rule |
| `session.rs` | handshake-driver contract and errors |
| `lanes/unix.rs` | Unix-domain socket lane |
| `lanes/tcp.rs` | TCP lane (remote development path) |
| `lanes/stream.rs` | shared stream framing |
| `lanes/memory.rs` | in-memory duplex for loopback tests |
| `lane.rs` / `output.rs` | `FrameLane` cancellation and bounded writes |

## Boundaries

- Transports block. Callers run them off the UI thread and publish results through
  their own wake mechanism.
- Memory sends report backpressure immediately; native stream writes may block.
  Concurrent drivers need adapter-supplied bounded writes and independent
  cancellation through `FrameLane`.
- The handshake is bounded by the transport, not by a timer here; a caller that
  needs a deadline applies it to the transport.
- Endpoint profiles and tokens belong to `morino-bootstrap`, not this crate.

## Verify

```sh
cargo nextest run -p morino-transport --lib
```
