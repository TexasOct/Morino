# octarium-wire

Typed business vocabulary shared by a client and a daemon: the versioned cross-process
boundary. Depends on `octarium-api` only to convert; re-exports no backend trait,
handle, toolkit type or transport object.

**Layer**: L2. Every request, result and event is a tagged enum with owned data.

## Entry points

| Module | Owns |
| --- | --- |
| `catalog.rs` / `catalog/` | operation names, schema window, per-request schema checks |
| `session/` | reading, metadata, patch, window |
| `conversation/` | history page and preview, notices, patches, subagent observation |
| `workspace/` | naming and provisioning |
| `files/` | access, create, tree stream |
| `git.rs` | Git observation and mutation payloads |
| `pty.rs` | daemon-owned PTY streams and cursors |
| `observe/` | resource and summary observation |
| `lifecycle/` | controls |
| `registry.rs` | project/workspace registry payloads |
| `clock.rs` / `ids.rs` / `error.rs` | wire-safe clock, ids and errors |

## Boundaries

- Unknown tags fail deserialization; peers never ignore an unknown variant.
- No `Arc`, `Instant`, `SystemTime`, `PathBuf` or owner token crosses the boundary.
  Paths are `WirePath` (UTF-8 user-visible strings); times are integers.
- Conversions into the API validate; conversions out of the API are total.
- The payload schema travels on every request and on bootstrap. A peer outside
  `MIN_WIRE_SCHEMA_VERSION..=WIRE_SCHEMA_VERSION` is refused, not guessed; `Hello`/`Ready`
  negotiate the highest common schema.
- The catalog is closed on purpose. Adding an `octarium_api` variant does not
  publish it here.

## Verify

```sh
cargo nextest run -p octarium-wire --lib
```
