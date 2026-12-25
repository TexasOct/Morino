# morino-daemon-manager

Morino deployment adapter on top of the generic L0 `process-supervisor` infra
crate. Business authentication belongs to the injected connector; this crate
never executes workspace or agent operations.

**Layer**: L2. Used by the desktop client to manage the local daemon deployment
without pulling async runtimes or PTY dependencies into the client.

## Entry points

| Module | Owns |
| --- | --- |
| `local.rs` | deployment directory validation, lock, backend binding, and spawning `morino-supervisor` via `process-supervisor` control APIs |
| `model.rs` | `ManagementSnapshot`, `RuntimeState`, `ChangeIntent`/`ChangePlan`, errors |

## Boundaries

- Generic supervision, container hosting (`supervisor.v2`), signals, and crash-loop
  budgets live in the L0 `process-supervisor` crate, not here.
- Companion executables (`morino-daemon`, `morino-supervisor`) are resolved beside
  the running executable on every launch.
- A deployment directory holds only runtime state: locks, `status.json`,
  `restart-window.json`, supervisor stderr, and the store binding.
- `DaemonManager::connect` delegates to the injected connector; this crate opens no
  business connection.

Behavior: [运行时与生命周期](../../docs/architecture/runtime.md).

## Verify

Targets (`client-rust`): `L1/daemon-manager/lib`, `L2/daemon-manager/management`.

```sh
cargo nextest run -p morino-daemon-manager --lib --locked --offline
cargo test -p morino-daemon-manager --test management --locked --offline
```
