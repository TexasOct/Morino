# octarium-ui-core

Headless, NSH-free foundational core for the Morino client.

## Entry points

| Module | Owns |
| --- | --- |
| `ipc/` | Authenticated daemon connection framing, handshake, request correlation, subscriptions, leases, `output` stream port, and `async_runtime` |
| `store/` | Client-owned presentation document (`ClientStore`), layout snapshots, and backend import |
| `runtime/` | Worker plugin contract (`WorkerPlugin`, `WorkerEvent`, `WorkerHost`, `RuntimeEnv`), dual-clock sleep detection (`clock`), cross-platform activity/power signals and sync policy (`activity`), cooperative tasks, scope stamps, `SurfaceUpdates`, `PublicationSlot`, `WorkspaceAccess`, reconnect state, prewarm state, and mailboxes |

## Boundaries

- Depends only on headless shared crates (`octarium-api`, `octarium-client-store`, `octarium-domain`, `octarium-protocol`, `octarium-sync`, `octarium-transport`, `octarium-wire`).
- Never depends on `nsh-*`, `octarium-ui-surface`, `octarium-ui-kit`, `octarium-ui-workspace`, or any UI feature crate.

## Verify

```sh
cargo nextest run -p octarium-ui-core --lib
```
