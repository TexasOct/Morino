# octarium-paths

One default home for Morino-owned data, independent of UI and adapters. Pure path
derivation: no IO, no directory creation.

**Layer**: L0.

```text
~/.morino/                    root
  <data>/ui-metadata.json       legacy v3 document
  <data>/sessions/              native agent session storage
  <data>/client/                client-owned data
  <data>/run/                   runtime directory (socket, token)
  <data>/manager/local/         supervisor state (locks, status, store binding)
  ~/.morino/logs/             paired log segments
```

`bin_directories` derives the install directories a launcher-inherited `PATH` misses
(Homebrew, `~/.local/bin`, npm/pnpm/bun/volta/asdf/mise/nvm). It stays pure: whether a
directory exists is the caller's probe.

## Boundary

- Overrides keep their original meaning: `MORINO_UI_DATA_DIR`,
  `MORINO_SESSION_DIR`, `MORINO_CLIENT_DATA_DIR`.
- On iOS, the default root is `$HOME/Library/Application Support/Morino/`
  inside the writable app sandbox container; desktop and other platforms keep
  `~/.morino/`.
- Native agent configuration and credentials are **not** relocated here.
- `octarium-bootstrap` performs the filesystem work for the runtime profile.

## Verify

```sh
cargo nextest run -p octarium-paths --lib
```
