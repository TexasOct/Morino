# octarium-daemon-manager

Background-only lifecycle entrypoint for one local deployment. Business
authentication belongs to the injected connector; this crate never executes workspace
or agent operations.

**Layer**: L0/L1. Used by the client (to request lifecycle) and by the supervisor (to
serve it).

## Entry points

| Module | Owns |
| --- | --- |
| `local/` | deployment directory validation, lock, JSON state files, launch and launch resolution |
| `supervisor.rs` | `serve_local`: one supervisor per deployment, owned `Child` handles |
| `model.rs` | `ManagementSnapshot`, `RuntimeState`, `ChangeIntent`/`ChangePlan`, errors |

## Boundaries

- Companion executables are resolved beside the running executable on every launch. The
  packaged `octarium-daemon` and `octarium-supervisor` are part of the installation, never
  user configuration, so no environment variable or recorded path may redirect them.
- A deployment directory holds only runtime state: locks, `status.json`,
  `restart-window.json`, supervisor stderr and the store binding. Endpoint, executables and
  the environment are supplied by each launch, so the same user tree works on another host.
- Only owned `Child` handles authorize process control. PID records are diagnostics.
- Restart is bounded: at most 3 starts in a 60 second window, with stderr capture for
  diagnosis; past the bound it stays stopped and records why. The budget is a window, not a
  verdict: once every recorded start has aged out, one more start is allowed.
- Deployment files must be regular, single-link, user-owned and not writable by others;
  ancestor directories are validated before creation.
- `DaemonManager::connect` delegates to the injected connector; this crate opens no
  business connection.
- No remote management, no automatic updates, not a login service.

Behavior: [运行时与生命周期](../../docs/architecture/runtime.md).

## Verify

```sh
cargo nextest run -p octarium-daemon-manager --lib
cargo nextest run -p octarium-daemon-manager --test management
```
