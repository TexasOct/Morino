# morino-api

Transport-independent local service contract: the `Backend` trait, typed
`Query`/`Command` catalogs, snapshots, error codes and identity values. It names
no Pi envelope, transport object or UI entity.

**Layer**: L1 contract. Used by both the daemon graph and the client.

## Entry points

| Module | Owns |
| --- | --- |
| `backend.rs` | `Backend`, `BackendHandle`, admission rules, host-local custody seams |
| `queries.rs` / `commands.rs` | closed typed catalogs and their results |
| `snapshots/` | backend, registry, session, settings and control snapshots |
| `identity.rs` | `BackendId`, `ServiceId`, `WorkspaceKey`, `SessionKey`, `MessageKey`, `FileKey`, `RuntimeLease`, `PreparationToken` |
| `events.rs` | `Wake`, event cursor and subscription vocabulary |
| `session/` | close preparation, drafts, history pages and previews, retention, input, queue recovery, reading |
| `workspace/` | workspace drafts and provisioning intents |
| `files/` | file epochs and original-operation journal values |
| `permission/` | consumer guard, decisions and response requests |
| `requests/` | retained outcomes |
| `observe/` | demand, resources and summary observation |
| `capabilities.rs` | capability bits and `LocalLifetimePolicy` |
| `git.rs` / `terminal_agents.rs` | Git and terminal-agent value catalogs |

## Boundaries

- `command`/`query` perform admission only and return a `RequestHandle`; execution
  belongs to a worker. Dropping a handle never replays or cancels.
- `Busy` before admission is safe to retry; a later terminal `Busy` belongs to the
  admitted operation.
- Adding a variant here does not add a wire operation: `morino-wire` keeps a
  closed catalog and the daemon refuses unknown operations.
- Backends may refuse optional seams (`permission_consumer`,
  `supports_strict_history_anchor`, subagent request producers) with `Unsupported`.

## Verify

```sh
cargo nextest run -p morino-api --lib
```
