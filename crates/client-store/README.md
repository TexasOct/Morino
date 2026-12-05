# octarium-client-store

Owns the client presentation document under `client-presentation/presentation.json`, including validation, revision checks, atomic writes and flush receipts. The caller chooses the data root and supplies the Tokio runtime. The format and locking rules carry over from the former app module.

- `ClientStore::prepare` opens and validates the document and acquires its write lock. `PreparedClientStore::start_on` starts the writer on the supplied runtime.
- `Selector`, `Patch` and `Versioned` are the presentation read and write interface. Changes pass through the document reducer before the writer sees them.
- `WorkspaceLayout` and `LayoutRecord` expose Dock conversion and checkpoint admission. The implementation lives in `layout/dock.rs` alongside the saved layout types.
- Callers decide when to save, which resource state to capture and how to restore it. The [client extraction plan](../../docs/plans/client-ipc-window-extraction.md) assigns those decisions to the feature that owns each resource.

```sh
cargo nextest run -p octarium-client-store --lib --locked --offline
```
