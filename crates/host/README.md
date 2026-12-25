# morino-host

Composition of one local host process. It owns what the process owns and composes the
state machine and session cluster without owning either.

**Layer**: L4. The daemon binary's only business dependency.

## Entry points

| Module | Owns |
| --- | --- |
| `backend_host/owner.rs` | `LocalBackendOwner`: identity, store paths, activation, worker thread |
| `backend_host/execution.rs` | execution reservations |
| `backend_host/binding.rs` | backend binding and lifetime |
| `backend_host/runtime_dependencies.rs` | injected agents, files, Git, telemetry |
| `config.rs` | `StartupConfig` |
| `execution_reservations.rs` | reservation bookkeeping |
| `lib.rs` | L4 daemon-facing facade and re-exports from `morino-service` (`TerminalAgentAdmission`, `TerminalAgentReporter`, `SUBSCRIPTION_CAPACITY`, `desktop_capabilities`) |
| `services.rs` | service composition entry |

## Boundaries

- The host owns process-scoped resources: backend identity, split store paths, the
  activation manifest, the composed `LocalBackend` and its worker thread.
- It does not implement session scheduling (that is `morino-service` /
  `morino-sessions`) and does not start UI-visible work on its own; `morino-daemon` consumes service capabilities only through `morino-host`.
- Shutdown is bounded and drains in order; dropping a handle never replays work.
- Execution reservations are the only authority for accepting new workspace execution.

## Verify

Targets (`daemon-backend`): `L1/host/lib`, `L2/host/owner_composition`.

```sh
cargo nextest run -p morino-host --lib --locked --offline
cargo nextest run -p morino-host --test owner_composition --locked --offline
```
