# morino-paths

One default home for Morino-owned data, independent of UI and adapters. Pure path
derivation: no IO, no directory creation.

**Layer**: L0.

```text
~/.morino/                         root (override with MORINO_HOME)
  data/daemon/                     backend store (activation-v1.json, generations/, surface/)
  data/agents/sessions/            native agent session storage
  data/client/                     client-owned data (preferences.json, hosts/, layout/, drafts/, shell/)
  runtime/daemon/                  runtime directory (socket, token)
  runtime/supervisor/              supervisor state (locks, status, store binding)
  runtime/update-coordination/     desktop startup/update lock
  cache/runtime-history/           disposable runtime-history store & cache
  cache/updater/downloads/         downloaded update packages
  secrets/daemon/remote-tls/       daemon remote TLS CA, devices, and relay config
  secrets/client/paired-credentials/ paired remote host credentials
  worktrees/                       daemon-managed isolated checkouts
  logs/                            paired log segments
```

`bin_directories` derives the install directories a launcher-inherited `PATH` misses
(Homebrew, `~/.local/bin`, npm/pnpm/bun/volta/asdf/mise/nvm). It stays pure: whether a
directory exists is the caller's probe.

## Boundary

- `MORINO_HOME` selects the layout root; `MORINO_UI_DATA_DIR`, `MORINO_SESSION_DIR`,
  and `MORINO_CLIENT_DATA_DIR` override only their own subtrees without switching layout.
- On iOS, the default root is `$HOME/Library/Application Support/Morino/`
  inside the writable app sandbox container; desktop and other platforms keep
  `~/.morino/`.
- Native agent configuration and credentials are **not** relocated here.
- `morino-bootstrap` performs the filesystem work for the runtime profile.

## Verify

```sh
cargo nextest run -p morino-paths --lib
```
