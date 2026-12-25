# morino-service

Local composition of the transport-independent service contract. `LocalBackend` is the
single local owner behind `morino_api::Backend`.

**Layer**: L3. Daemon-side only.

## Entry points

| Module | Owns |
| --- | --- |
| `backend/compose.rs` | assembling the local backend from its adapters |
| `backend/dispatch.rs`, `worker.rs`, `handle.rs` | admission, one worker thread, request handles |
| `backend/state/`, `snapshot.rs` | authoritative mutable state and revision-barrier snapshots |
| `backend/session/`, `runtime.rs`, `lifecycle.rs` | session bookkeeping, operation admission (`policy.rs`), recovery wiring, and close preparation |
| `backend/queue/` | input queue and recovery claims |
| `backend/history/`, `preview/` | history reads and read-only saved-file previews |
| `backend/subagents/` | observation inspection and steering |
| `backend/provisioning/` | workspace draft reservations |
| `backend/terminal/` | terminal-agent and PTY-adjacent service surfaces |
| `backend/summaries.rs` | catalog summaries |
| `capabilities.rs` | capability composition |

## Boundaries

- `command`/`query` admit a bounded request and return a handle; a dedicated worker owns
  the mutable authoritative state, so no UI frame holds a service lock.
- Admission is nonblocking: a full or closed queue is a structured error, never an
  accepted operation.
- Dropping a handle does not replay or cancel an admitted operation.
- Snapshot capture and listener registration share one revision barrier; request
  outcomes are retained separately from the event stream.
- Composes `morino-sessions`, the file adapter, the workspace registry adapter and one
  `EventHub`. It does not implement agent behavior.

## Verify

Targets (`daemon-backend`): `L1/service/lib`, `L2/service/instrumentation`.

```sh
cargo nextest run -p morino-service --lib --locked --offline
cargo nextest run -p morino-service --test instrumentation --locked --offline
```
