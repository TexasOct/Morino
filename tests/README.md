# octarium-service-tests

Service-level and complex application suites. Cases here span our own processes (the desktop client, a real `octarium-daemon`, or a real `octarium-supervisor`) or exercise cross-crate AppKit window and native view behavior. Cases that need only one package's public API belong in that package's `tests/` directory; cases that need only private internals belong in its `src/`.

**Layer**: test-only workspace member. Nothing depends on it.

| Case | Drives |
| --- | --- |
| `cases/architecture.rs` | source-level guards across `apps/`, `crates/`, `ui/`, `agents/` |
| `cases/backend_owner.rs` | backend owner replacement, failure isolation and managed lifecycle |
| `cases/discovery.rs` | workspace and session discovery over one real daemon connection |
| `cases/handshake.rs` | authenticated handshake and heartbeat ownership against a real daemon |
| `cases/runtime.rs` | real worker, Unix and daemon failure seams without a native window |
| `cases/composer_metrics.rs` | cross-crate macOS AppKit composer editing, metrics, and IME behavior |
| `cases/daemon_endpoint.rs` | protocol and transport against a real daemon binary |
| `cases/daemon_profiles.rs` | daemon profile registration and first-trust connection custody |
| `cases/files.rs` | files tree and Git overview streams over a real daemon |
| `cases/multi_daemon.rs` | multi-daemon pool, profile detach, and remote TCP workspace isolation |
| `cases/pty.rs` | PTY lanes, output credit and agent resume over a real daemon |
| `cases/queue.rs` | real daemon + real Codex adapter process: queue order, alternating turns and `SendNow` |
| `cases/secure_listener.rs` | the opt-in local TLS listener lifecycle |
| `cases/window_reentry.rs` | cross-crate macOS AppKit terminal window reentry and PTY lifecycle |

## Verify

```sh
python3 scripts/test_client_daemon.py -- cargo nextest run -p octarium-service-tests
```

The wrapper builds `octarium-daemon` and `octarium-supervisor`, then exports
`OCTARIUM_TEST_DAEMON` and `OCTARIUM_TEST_SUPERVISOR`. Suites read them through
`octarium_service_tests::{daemon_binary, supervisor_binary}`; a bare
`cargo nextest run -p octarium-service-tests` fails on purpose.

## Boundaries

- No production package depends on this one, so a case here may compose any of
  them.
- A case may not reach into another package's `src/` except through `#[path]`
  for a source-level guard.
- Daemon processes are owned by a guard whose `Drop` kills the child. A case
  that panics must not leave an orphan behind.
