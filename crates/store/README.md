# octarium-store

Persistence, workspace registry and file state for the local backend. Owns the split
store: generations, activation manifest, S2 backend shards, and recovery.

**Layer**: L2. Daemon-side persistence only; client-owned local documents, preferences, and drafts live in `octarium-client-store`.

## Entry points

| Module | Owns |
| --- | --- |
| `persistence/base/` | business-free storage primitives: `kv` (`redb` 5), `atomic`, `draft_io`, `private_directory`, `PrivateBlobStore` |
| `persistence/split_store/` | generation directory, activation, initialization, S2 backend sharding, finalization, write lock, coordinators |
| `persistence/state/` | `BackendState` and S2 backend shards (`registry`, `bindings`, `naming`) |
| `persistence/validation.rs` | shared scalar bounds and predicates for durable backend authority documents |
| `persistence/surface_state.rs` | atomic persistence and initial seeding for `surface/surface-state-v1.json` |
| `persistence/file_operations/` | file-create original-operations journal |
| `persistence/durable_history.rs` | disposable `redb`-backed append-only indexed history store for runtime-history sessions |
| `workspaces/` | project/workspace registry, mount, restore, switch |
| `files/` | workspace file service, tree, watch, instrumented editor resources |

## Boundaries

- Documents become authoritative only after the root activation manifest is published
  atomically. Partially written generations are never adopted.
- `backend_id` in the manifest must match the live backend identity before hydration.
- One process write lock per store root; a second writer fails instead of queueing.
- The client never opens the backend document and the daemon never opens the client
  document. Values cross through `octarium-wire`.

Layout and recovery semantics: [持久化与身份](../../docs/architecture/persistence.md).

## Verify

```sh
cargo nextest run -p octarium-store --lib
```
