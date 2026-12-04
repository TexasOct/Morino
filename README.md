# Octarium

A macOS desktop UI for local coding-agent sessions. The app is a client: a separate
daemon owns sessions, agent processes, workspace files, Git and PTYs, and a supervisor
owns the daemon's process lifetime.

## Build and run

```sh
cargo build --locked -p octarium-client -p octarium-daemon -p octarium-supervisor \
  --bin octarium --bin octarium-daemon --bin octarium-supervisor
cargo run --locked --bin octarium
```

The default workspace is `apps/octarium-client`. Startup registers a local daemon
profile, starts `octarium-supervisor` on demand, then attaches to the daemon socket.
`--socket PATH` attaches without starting anything.

To register another daemon, open the host selector at the top of the left sidebar
and choose **Manage hosts**. Add, edit, or remove a registration there; use
**Connect** in the host menu to connect after saving. Removing a registration
only changes this client. It does not stop the daemon or delete its data.

## Workspace layout

| Path | Package(s) | Role |
| --- | --- | --- |
| `apps/octarium-client` | `octarium-client` | NSH desktop UI plus the headless IPC client |
| `apps/octarium-daemon` | `octarium-daemon` | Backend: store, agents, sessions, files, Git, PTY |
| `apps/octarium-supervisor` | `octarium-supervisor` | Process management for one deployment |
| `agents/protocol` | `octarium-agent-protocol` | Agent-neutral port contract |
| `agents/pi`, `agents/codex`, `agents/claude`, `agents/acp` | adapter crates | Concrete agent products |
| `crates/` | core, daemon and support crates | Domain values, API/contracts, wire, transport, store, service, sessions, host, Git, logging |
| `ui/` | `octarium-ui-*`, `octarium-i18n` | Feature views and the shared visual layer |

## Boundaries

- The client graph excludes backend execution crates. It opens no store and starts no
  agent.
- `octarium-wire` is the versioned cross-process boundary; `octarium-api` is the
  in-process contract. Adding one does not add the other.
- Feature crates reach the daemon only through injected ports; they never open a socket.
- Explicit connections are attach-only. Business requests are never replayed after a
  failure.

Details: [architecture](docs/architecture/README.md).

## Validation

The inner loop, test strategy, quality gates and build profiles are owned by one page:

- [engineering conventions](docs/engineering.md)

Quick check for one package:

```sh
cargo ck -p <crate>
cargo nextest run -p <crate> --lib
```

## Packaging

```sh
python3 packaging/distribute.py     # internal macOS arm64 .app / .dmg
```

`cargo rel` is an optimized local/QA build with limited debug information; `cargo ship`
uses the size-focused `dist` profile. The macOS app contains `octarium` with adjacent
`octarium-daemon` and `octarium-supervisor`, all built from the current checkout. The
packager defaults to AppKit on macOS. Pass `--client-host gpui` to package the
GPUI Fast host. Run GPUI Fast locally with:

```sh
cargo run --locked -p octarium-client --no-default-features --features gpui
```

Use `--output-dir target/distribution/<new-name>` for another internal build.

Drag `Octarium.app` into Applications and open it. The menu-bar item is available
while the app connects to the local service. Close the main window to choose between
hiding it, quitting the client, or canceling. Open Octarium from the menu bar to
restore the same window. Quitting the client does not stop the local service.

Users supply compatible Node, a Pi agent newer than 1.2.0, and plugins. See
[macOS release](packaging/macos-release.md).

The desktop client is supported on macOS only. For a separate daemon on Linux or
macOS, or for a Linux container, see [standalone daemon deployment](packaging/daemon/README.md).

## Documentation

- [docs/README.md](docs/README.md) — task-based navigation
- [DESIGN.md](DESIGN.md) — visual and interaction rules
- `<crate>/README.md` — that package's entry points, boundaries and tests
