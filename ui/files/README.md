# octarium-ui-files

The Files feature: browser, navigator, retained editors and file-view actions.
Git has its own feature crate, [`octarium-ui-git`](../git/README.md).

**Layer**: UI feature.

## Entry points

| Module | Owns |
| --- | --- |
| `navigator/` | directory tree model and lazy expansion |
| `directory_stream.rs` | directory observation task, interest tokens and bounded delivery |
| `browser/` | browse/preview surface |
| `browser/replica.rs` | replica refill and persisted directory disclosure |
| `browser/workspace.rs` | foreground browser startup, scope allocation, preference admission, projection, and the shared prewarm cache |
| `editor/` | retained editors; canonical buffers and `FileResource`, drafts, save |
| `editor/navigation.rs` | file-open receipt custody and exact editor activation |
| `editor/restore.rs` | admission for selected logical file tabs |
| `editor/draft_scope.rs` | draft namespace selection from the acquired workspace and restored dock |
| `editor/drag.rs` | captured editor authority and activation for a document moved between Dock leaves |
| `copy.rs` | copy/move/reveal actions |
| `create.rs` | retained New File / New Folder controller: preparation, queued confirmation and withdrawal |
| `create/coordinator.rs` | bounded capture and dispatch on the supplied workspace lease, plus a separate admission handle for mailbox producers |
| `create/exchange.rs`, `create/receipts.rs` | creation on the original lane and correlation of the result before accepting success |
| `browser/directory_stream.rs` | directory subscriptions, interest and baseline verification on the acquired lane |
| `mutate.rs` | captured rename and delete targets, typed execution and success follow-ups |
| `plugin.rs` | `install` entry point, handle/feature exports, and plugin submodule wiring |
| `plugin/runtime.rs` | `FilesFeature` (`FeatureRuntime`: attach, reveal, prewarm, archive, poll, shutdown) |
| `plugin/workspace_window.rs` | `FilesPlugin` (`WorkspaceWindowPlugin`); it reads publications and the composing flag from the frame's tables |
| `plugin/request_gate.rs` | `FileCreateGate` (`RequestGate` for request switching and stop) |
| `plugin/archive.rs` | archive commit closure adapter for retained editor archive fences |
| `plugin/handle.rs` | `FilesHandle` UI command ingress, mutation launch, and creation preparation |
| `plugin/publication.rs` | `FilesPublication` payload and latest-wins snapshot publisher |
| `plugin/tests.rs` | plugin installation, request gate, archive commit, and window state tests |
| `runtime.rs` | host traits (`FilesWorkspaceOwner`, `FileTreePreferencesStore`, `FileViewStateStore`, `DraftPersistenceHost`), `FileCreateCapture`, and compatible re-exports |
| `window.rs`, `window/` | Files window state (`FilesWindowState`), `FilesWindowHost` seam, inline create/rename/delete forms, close/drag/restore/persistence adapters, and navigation/create/mutate window orchestration |
| `ports.rs` | the seams the client implements (source files, drafts, Git) |
| `view/` | NSH file panes |

## Boundaries

- The client supplies acquired lanes for creation, `SourceFiles` for editor access, and draft persistence. Files types feature requests and uses shared `octarium-ui-core::ipc` (`ui/core`) to send them on the supplied lane.
- Transport and draft IO run off the UI thread; the actor owns the buffers.
- Saves carry the loaded generation and a fingerprint expectation; an external change
  fails the save instead of overwriting.
- Draft recovery is per workspace; an incomplete draft is ignored, not guessed.

Business view: [工作区与文件](../../docs/business/workspaces.md#文件与编辑器).

## Verify

```sh
cargo nextest run -p octarium-ui-files --lib
```
