# octarium-ui-runtime

Shared worker runtime for the Octarium client.

Provides the worker plugin contract (`worker`: `WorkerPlugin`, `WorkerEvent`,
`WorkerHost`, `RuntimeEnv`), pre-workspace draft value contracts (`draft`),
cooperative task scheduling (`tasks` / `TaskGroup` / `TaskKey` /
`FeatureTasks`), neutral workspace capability access (`scope::WorkspaceAccess`),
attachment data and independent feature publication slots (`scope`), connection
profile and reconnect state (`profile`, `reconnect`), prewarm state (`prewarm`),
and worker intent mailboxes (`mailbox`). The `surface_worker` adapter transfers
registered workers into that loop and dispatches accepted scope stamps to UI
readers.

## Boundaries

- Depends on `octarium-api`, `octarium-domain`, `octarium-sync`,
  `octarium-transport`, `octarium-ui-ipc`, `octarium-ui-store`,
  `octarium-ui-surface`, `octarium-wire`, `serde`, and `tokio`.
- Has no direct dependency on `octarium-ui-plugin`, `nsh-*`, `octarium-ui-workspace`, or any
  UI feature crate (`octarium-ui-sessions`, `octarium-ui-files`,
  `octarium-ui-terminal`, `octarium-ui-git`, etc.).
- A worker owns its backend state and polls its own work; the host supplies only
  the request sequence, task scope and UI wake.

```sh
cargo nextest run -p octarium-ui-runtime --lib --locked --offline
```
