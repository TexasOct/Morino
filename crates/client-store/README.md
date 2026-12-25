# morino-client-store

Client-owned local persistence, storage primitives, preference custody, and file drafts.

**Layer**: L2. Shared client-safe persistence; never opens backend documents, never runs
filesystem watchers (`notify`), and never depends on `morino-agent-protocol`.

## Entry points

| Module | Owns |
| --- | --- |
| `base/` | Business-free storage primitives: `kv` (`redb` 5), `atomic`, `draft_io`, `private_directory`, `PrivateBlobStore` |
| `paths.rs` | `SplitStorePaths`, `ActivationV1`, `hex_digest`, generation-name validation, document limits |
| `dock.rs` | Neutral dock snapshots and session presentation restore types |
| `state.rs` | `ClientStateV4`, `ClientBackendState`, `RegistryView` validation seam |
| `drafts/` | Scoped editor file drafts (`GenerationDraftStore` backed by `redb`) |
| `preferences/` | Detached `ClientPreferenceStore` and preference patches |
| `coordinator.rs` | `ClientPreferenceCoordinator`, flush/removal receipts, debounced writer worker |
| `finalization.rs` | Bounded writer retirement and finalization polling |
| `instrumentation.rs` | Static `EventSpec` inventory for client persistence writes |

## Boundaries

- Client crates (`morino-client`, `morino-ui-core`, `morino-ui-settings`) depend on
  this crate instead of `morino-store`.
- Never depends on `morino-store`, `morino-agent-protocol`, `notify`, or daemon-side
  workspace/file services.
- Optional write fencing for tests is injected via the `WriteFence` trait rather than compiled into client binaries.

## Verify

```sh
cargo nextest run -p morino-client-store --lib
```
