# morino-daemon

The local backend daemon. It opens the store, composes the built-in agents, hosts the
backend owner and serves typed queries, commands, workspace acquisition, files, Git and
PTY over the protocol.

**Layer**: L5 composition root (daemon graph).

## Entry points

| Path | Owns |
| --- | --- |
| `main.rs` | logging, store lock, host startup, accept loop, signals |
| `cli.rs` | CLI argument parsing (`--listen`, `--listen-remote`, `--unix-only`, `health`, `pair`) |
| `pair.rs` | Headless remote device pairing CLI and inline QR TUI (`pair`, `pair status`, `pair devices`, `pair revoke`, `pair transport`) |
| `ipc/` | admission policy and token auth, dispatch, control, streams, PTY lane, Unix half |
| `ipc/outcome.rs` | request outcome retention |
| `backend/host/` | `Host`, `StoreLock`, lifecycle |
| `backend/state/` | `DaemonState` |
| `backend/files/`, `backend/git/`, `backend/pty/` | backend-facing adapters |
| `backend/surface.rs` | daemon-authoritative `SurfaceService` (`surface-state-v1.json`, `observe.surface`, `surface.mutate.v1`) |
| `backend/provisioning.rs` | workspace draft reservations |
| `agents/` | built-in agent products (Pi, Codex, Claude Code, Codex ACP, Antigravity ACP) and fixtures |
| `agents/products/follow_up.rs` | Per-generation follow-up queue for native Codex and Claude Code, including dispatch holds, pause and resume |
| `metadata.rs` | best-effort host display metadata (never backend identity) |
| `logging.rs` | daemon logging instance |

## Boundaries

- Single instance per store: the store lock decides. A second daemon exits.
- Composes backend services exclusively through L4 `morino-host` without depending directly on `morino-service`.
- Local Unix sockets require the owner-only token. The optional secure listener
  uses mutual TLS on IPv4 loopback; only the authenticated Unix lane can change
  the setting or enroll a client. Explicit legacy TCP is development-only and
  cannot coexist with this optional listener.
- Native agent hooks reuse this executable and return before any startup work.
- The daemon owns execution authority; it never reads client documents and never
  replays an admitted request.
- Client disconnects do not stop running sessions.

Experimental Pi PTY resume uses the comma-separated `MORINO_OSC7577_WORKSPACES`
daemon environment variable. The entries are workspace IDs. An opted-in managed
Pi launch can register `pi --session` for the native session already observed
by Morino. Reopening a saved Pi tab can use the registered session after a
daemon restart, including when the client has no saved locator. The daemon stores the validated locator privately
in `daemon-pty-resume-v1` under the deployment store.

Lifecycle: [运行时与生命周期](../../docs/architecture/runtime.md).
Persistence: [持久化与身份](../../docs/architecture/persistence.md).

## Run

```sh
morino-daemon [--listen <socket path | tcp://host:port>] [--listen-remote <host:port>] [--unix-only]
morino-daemon health --socket <absolute path>
morino-daemon pair [--socket <absolute path>] [--no-qr] [--plain] [--no-color]
morino-daemon pair status|devices|revoke [--socket <absolute path>] [--json]
morino-daemon pair transport [direct [--advertise <host>]... | relay [--provider cloudflare|tailscale] [--url <url>] [--secret-stdin]] [--socket <absolute path>] [--json]
```

See [standalone deployment](../../packaging/daemon/README.md) for supported packaging and service configurations.

## Secure listener

In **Manage hosts → Local → View host**, turn on **Secure listener**. It is off
by default. Changes take effect without restarting the daemon; turning it off
closes the TLS listener and its lanes, not the Unix connection or running tasks.
Morino picks a free loopback port and generates fresh TLS credentials on each
activation. Only the on/off choice is stored. The desktop app's normal connection
still uses Unix; local integrations can use `ClientControl::connect_local_tls`
with the private socket to enroll and connect without handling certificates or
ports. This switch does not enable access from other devices.

## Verify

Targets (`daemon-backend`): `L1/daemon/bin`, `L2/daemon/supervised_reload`.

```sh
cargo nextest run -p morino-daemon --bin morino-daemon --locked --offline
cargo nextest run -p morino-daemon --test supervised_reload --locked --offline
```
