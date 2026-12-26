# morino-bootstrap

Daemon bootstrap profiles shared by the client and its daemons.

**Layer**: L1.

| Module | Owns |
| --- | --- |
| `local.rs` | private runtime directory, default socket, owner-only `0600` token |
| `environment.rs` | the launch `PATH` a packaged client hands to what it starts |
| `remote.rs` | client-side remote profile: host/port and pinned server SPKI |

## Boundaries

- The client and daemon must derive the same default socket without either trusting a
  world-writable shared directory. Default is `$HOME/.morino/runtime/daemon`.
- Token publication is atomic and owner-only; an explicit data root isolates its
  runtime socket too.
- The launch `PATH` unions the ambient `PATH`, the home-relative install directories from
  `morino-paths`, and the login shell's `PATH`, in that order. A launcher that inherits a
  minimal `PATH` still reaches a user-installed Node and Pi; discovery is re-run on every
  launch and never persisted.
- TLS/QUIC identity, enrollment and transport stay in `morino-quic`; process
  lifecycle stays in `morino-daemon-manager`.
- No business operations, no daemon startup.

## Verify

```sh
cargo nextest run -p morino-bootstrap --lib
```
