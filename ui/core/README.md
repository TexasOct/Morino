# morino-ui-core

Headless, NSH-free foundational core for the Morino client.

## Entry points

| Module | Owns |
| --- | --- |
| `ipc/` | Authenticated daemon connection framing, handshake, request correlation, subscriptions, leases, `output` stream port, and `async_runtime` |
| `store/` | Client-owned presentation document (`ClientStore`), layout snapshots, and backend import |
| `runtime/` | Worker plugin contract (`WorkerPlugin`, `WorkerEvent`, `WorkerHost`, `RuntimeEnv`), dual-clock sleep detection (`clock`), cross-platform activity/power signals and sync policy (`activity`), cooperative tasks, scope stamps, `SurfaceUpdates`, `PublicationSlot`, `WorkspaceAccess`, reconnect state, prewarm state, and mailboxes |

## Boundaries

- Depends only on headless shared crates (`morino-api`, `morino-client-store`, `morino-domain`, `morino-protocol`, `morino-sync`, `morino-transport`, `morino-wire`).
- Never depends on `nsh-*`, `morino-ui-surface`, `morino-ui-kit`, `morino-ui-workspace`, or any UI feature crate.

## Verify

```sh
cargo nextest run -p morino-ui-core --lib
```
