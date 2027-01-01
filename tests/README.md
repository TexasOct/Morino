# morino-service-tests

Service-level, architecture, and cross-crate native application suites. Cases that span our own processes (a real `morino-daemon` or `morino-supervisor`) belong in `cases/` and run one suite at a time through `scripts/test_client_daemon.py`. Cases that need only one package's public API belong in that package's `tests/` directory; cases that need only private internals belong in its `src/`.

**Layer**: test-only workspace member. Nothing depends on it. Machine-readable target registry: [`harness.toml`](harness.toml).

| Case | Layer | Surface | Target ID | Drives |
| --- | --- | --- | --- | --- |
| `cases/architecture.rs` | L0 | `shared-contracts` | `L0/workspace/architecture` | source-level guards across `apps/`, `crates/`, `ui/`, `plugins/`, `agents/` |
| `cases/backend_owner.rs` | L3 | `daemon-backend` | `L3/service/backend_owner` | backend owner replacement, failure isolation and managed lifecycle |
| `cases/composer_metrics.rs` | L4 | `client-native` | `L4/service/composer_metrics` | cross-crate macOS AppKit composer editing, metrics, and IME behavior (`harness = false`) |
| `cases/daemon_endpoint.rs` | L3 | `shared-contracts` | `L3/service/daemon_endpoint` | protocol and transport against a real daemon binary |
| `cases/daemon_profiles.rs` | L3 | `client-rust` | `L3/service/daemon_profiles` | daemon profile registration and first-trust connection custody |
| `cases/discovery.rs` | L3 | `daemon-backend` | `L3/service/discovery` | workspace and session discovery over one real daemon connection |
| `cases/files.rs` | L3 | `daemon-backend` | `L3/service/files` | files tree and Git overview streams over a real daemon |
| `cases/handshake.rs` | L3 | `shared-contracts` | `L3/service/handshake` | authenticated handshake and heartbeat ownership against a real daemon |
| `cases/multi_daemon.rs` | L3 | `client-rust` | `L3/service/multi_daemon` | multi-daemon pool, profile detach, and remote TCP workspace isolation |
| `cases/notifications.rs` | L3 | `shared-contracts` | `L3/service/notifications` | real-daemon multi-client E2E coverage for `notifications.v1` |
| `cases/pty.rs` | L3 | `daemon-backend` | `L3/service/pty` | PTY lanes, output credit and agent resume over a real daemon |
| `cases/queue.rs` | L3 | `daemon-backend` | `L3/service/queue` | real daemon + deterministic Codex adapter fixture: queue order, alternating turns and `SendNow` |
| `cases/runtime.rs` | L3 | `client-rust` | `L3/service/runtime` | real worker, Unix and daemon failure seams without a native window |
| `cases/secure_listener.rs` | L3 | `daemon-backend` | `L3/service/secure_listener` | opt-in local TLS listener lifecycle |
| `cases/surface_sync.rs` | L3 | `shared-contracts` | `L3/service/surface_sync` | real-daemon multi-client E2E coverage for `workspace.surface_sync.v1` |
| `cases/sync_resilience.rs` | L3 | `shared-contracts` | `L3/service/sync_resilience` | sleep/wake zombie TCP, live-link revalidation, PTY reattach, and PairedTls switching |
| `cases/window_reentry.rs` | L4 | `client-native` | `L4/service/window_reentry` | cross-crate macOS AppKit terminal window reentry and PTY lifecycle (`harness = false`) |

## Verify

Run only the affected suite through the wrapper:

```sh
python3 scripts/test_client_daemon.py -- cargo nextest run -p morino-service-tests --test <suite>
```

Or let the harness select it from changed files:

```sh
python3 scripts/test_harness.py plan --paths tests/cases/<suite>.rs
python3 scripts/test_harness.py run --paths tests/cases/<suite>.rs
```

The wrapper builds `morino-daemon` and `morino-supervisor`, then exports `MORINO_TEST_DAEMON` and `MORINO_TEST_SUPERVISOR`. Suites read them through `morino_service_tests::{daemon_binary, supervisor_binary}`; a bare `cargo nextest run -p morino-service-tests` fails on purpose. Running all suites without `--test` is reserved for the explicit `full service` gate (`python3 scripts/test_harness.py full service`).

## Boundaries

- No production package depends on this one, so a case here may compose any of them.
- A case may not reach into another package's `src/` except through `#[path]` for a source-level guard.
- Daemon processes are owned by a guard whose `Drop` kills the child. A case that panics must not leave an orphan behind.
