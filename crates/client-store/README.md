# octarium-client-store

Client-owned local persistence, storage primitives, preference custody, and file drafts.

**Layer**: L2. Shared client-safe persistence; never opens backend documents, never runs
filesystem watchers (`notify`), and never depends on `octarium-agent-protocol`.

## Entry points

| Module | Owns |
| --- | --- |
| `base/` | Business-free storage primitives: `kv` (`redb` 5), `atomic`, `draft_io`, `private_directory`, `PrivateBlobStore` |
| `paths.rs` | `SplitStorePaths`, `ActivationV1`, `hex_digest`, generation-name validation, document limits |
| `dock.rs` | Neutral dock snapshots and session presentation restore types |
| `state.rs` | `ClientStateV4`, `ClientBackendState`, `RegistryView` validation seam |
| `drafts/` | Scoped editor file drafts (`GenerationDraftStore`, `DraftStore`) |
| `preferences/` | Detached `ClientPreferenceStore`, preference patches, and paired-store extension seam |
| `coordinator.rs` | `ClientPreferenceCoordinator`, flush/removal receipts, debounced writer worker |
| `finalization.rs` | Bounded writer retirement and finalization polling |
| `instrumentation.rs` | Static `EventSpec` inventory for client persistence writes |

## Boundaries

- Client crates (`octarium-client`, `octarium-ui-core`, `octarium-ui-settings`) depend on
  this crate instead of `octarium-store`.
- Never depends on `octarium-store`, `octarium-agent-protocol`, `notify`, or daemon-side
  workspace/file services.
- Backend-coupled paired split-store access is injected by `octarium-store` through the
  `PairedBackendAccess` and `WriteFence` traits rather than compiled into client binaries.

## Verify

```sh
cargo nextest run -p octarium-client-store --lib
```
