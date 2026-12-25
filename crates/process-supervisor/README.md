# process-supervisor

Pure infrastructure crate for supervising one primary worker process and hosting
long-lived PTY or piped-stdio child processes across worker restarts.

**Layer**: L0. Zero workspace production dependencies; contains no domain, wire,
UI, or application-specific logic.

## Entry points

| Module | Owns |
| --- | --- |
| `model.rs` | `SupervisorConfig`, `WorkerSpec`, `EnvMode`, `SupervisorSnapshot`, `WorkerState`, `ControlError` |
| `control.rs` | synchronous `v1` Unix-socket control client (`observe`, `ensure`, `reload`, `stop`) |
| `container/` | frozen `supervisor.v2` JSONL-over-Unix-socket container protocol, PTY/pipe host (`host` feature), and async client (`client` feature) |
| `runtime.rs` | `serve(SupervisorConfig)`: signal handling (`SIGHUP` reload, `SIGTERM`/`SIGINT` stop), crash-loop budget, and container lifecycle (`host` feature) |
| `fs_guard.rs` | owner-only directory, file, lock, socket, and bounded JSON helpers |

## Boundaries

- Zero product or business dependencies (enforced by workspace graph tests and an
  in-crate purity ratchet test).
- `control.sock` speaks `v1 observe`, `v1 ensure`, `v1 reload`, and `v1 stop`.
- `container.sock` speaks `supervisor.v2` (`proc_spawn`, `proc_list`, `proc_attach`,
  `proc_checkpoint`, `proc_close`, `worker_restart`, `worker_observe`, `shutdown_all`).
- Planned reloads (`v1 reload`, `SIGHUP`, `worker_restart { planned: true }`) keep
  hosted container processes alive and do not consume the crash-loop budget.
- Only owned `Child` handles authorize primary worker stop/kill.

## Verify

Targets (`daemon-backend`): `L1/process-supervisor/lib`, `L1/process-supervisor/lib-all-features`.

```sh
cargo nextest run -p process-supervisor --lib --locked --offline
cargo nextest run -p process-supervisor --lib --all-features --locked --offline
```
