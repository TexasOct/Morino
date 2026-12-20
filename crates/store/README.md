# octarium-store

Persistence, workspace registry and file state for the local backend. Owns the split
store: generations, activation manifest, migration and recovery.

**Layer**: L2. Daemon-side persistence; client-owned local documents, preferences, and drafts live in `octarium-client-store`, while `octarium-store` re-exports and pairs them for backend coordination.

## Entry points

| Module | Owns |
| --- | --- |
| `persistence/base/` | business-free storage primitives: `kv` (`redb` 5), `atomic`, `draft_io`, `private_directory`, `PrivateBlobStore` |
| `persistence/split_store/` | generation directory, activation, migration, S2 backend sharding, finalization, write lock, coordinators |
| `persistence/state/` | `BackendStateV7`, S2 backend shards (`registry`, `bindings`, `naming`), and `ClientStateV4` |
| `persistence/metadata/` | legacy combined v3 document (read-only migration input) |
| `persistence/drafts/` | file drafts scoped to backend, workspace, and optional owning session (`redb` 5 `GenerationDraftStore` + legacy fallback/reader) |
| `persistence/preferences.rs` | client preference custody and the one writer |
| `persistence/file_operations/` | file-create original-operations journal |
| `persistence/durable_history.rs` | disposable `redb`-backed append-only indexed history store for runtime-history sessions |
| `workspaces/` | project/workspace registry, dock snapshot, mount, restore, switch |
| `files/` | workspace file service, tree, watch, instrumented editor resources |

## Boundaries

- Documents become authoritative only after the root activation manifest is published
  atomically. Partially written generations are never adopted.
- `backend_id` in the manifest must match the live backend identity before hydration.
- One process write lock per store root; a second writer fails instead of queueing.
- The client never opens the backend document and the daemon never opens the client
  document. Values cross through `octarium-wire`.
- `ui-metadata.json` and `drafts-v1/` are migration inputs and rollback snapshots, not
  writable state.

Layout and recovery semantics: [持久化与身份](../../docs/architecture/persistence.md).

## Verify

```sh
cargo nextest run -p octarium-store --lib
```
