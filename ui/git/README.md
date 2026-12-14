# octarium-ui-git

The Git feature owns the reader and mutations on a captured workspace lane,
repository onboarding, and the Git NSH panes (status, commit graph, commit detail, tiled
window and branch topology).

**Layer**: UI feature.

## Entry points

| Module | Owns |
| --- | --- |
| `port.rs` | the lane seam the client adapts; blocking work runs off the UI thread |
| `ipc/` and `ipc.rs` | requests and subscription polling on the captured workspace lane |
| `overview.rs` | foreground demand, warm baseline and display cache, and live overview application |
| [`plugin.rs`](src/plugin.rs) | `install` entry point, exports, and plugin submodule wiring |
| `plugin/runtime.rs` | `GitFeature` (`FeatureRuntime`: attach, reveal, prewarm, catalog, archive, poll, shutdown) |
| `plugin/handle.rs` | `GitHandle` demand, intent submission, and snapshot reading |
| `plugin/publication.rs` | `GitPublication` payload and latest-wins snapshot publisher |
| `plugin/workspace_window.rs` | `GitPlugin` (`WorkspaceWindowPlugin`); it needs no window host |
| `plugin/tests.rs` | plugin installation, scope lifecycle, and stale-intent checks |
| [`runtime.rs`](src/runtime.rs) | worker-owned reader, visibility demand, warm and live overview cache, and sidebar sweep |
| `local_summary.rs` | scheduling and applying local sidebar scans |
| `reader.rs` | one latest read per scope, generation and authority checks, graph paging, intent admission, and a bounded warm cache keyed by service lifetime, workspace and repository root |
| `setup.rs` | no-repository drafts: init, first commit, linked worktree |
| `graph.rs` / `patch.rs` | lane assignment for the commit graph and unified-patch parsing |
| [`pane.rs`](src/pane.rs) | per-workspace panel view state (active view, selected commit, topology branch, graph filter, split ratio) that survives tab switches and workspace restores |
| `view/` | NSH panes; `view::GitModel` is what they read from the App |
| `view/git/labels.rs` | branch identity colours and the chips that carry them |
| `view/git/tab.rs` | Git tab title derived from the feature-owned pane state and live scope |
| `view/git/dock.rs` | `GitDockHost`, `tile_opener`, `mount`, and the `DockPage` (`octarium.git/window`) mounted by the dock card |

## Boundaries

- The client supplies authenticated request and subscription handles along with
  workspace, task, and window bindings. Sidebar scans run read-only Git commands
  for local workspace roots. Workspace operations execute through the daemon.
- Every result is validated against the scope, repository authority and revision
  it was asked for; an expired selection stays an error instead of a relabel.
- Panes share `octarium-ui-kit` tokens and primitives;
  they own no colour literals and no window custody.
- A Git window is a registered dock tab (`tab::KIND_ID`) whose body is a registered
  Dock page (`GIT_DOCK`). The window layer knows only the registered
  capabilities: it saves the tab as a workspace Git graph and closes it
  immediately. A workspace has one Git tab. Opening another commit retargets
  that tab for the current scope and keeps the selection while switching views or
  workspace focus. Branch identity keeps one tint across rails, chips, topology
  cards, tab and header.
- The branch topology timeline pages first-parent ancestry through a
  topology-scoped `Timeline` read while the detail scroll approaches older rows;
  accepted pages accumulate without replacing the commit graph.
- Selecting the commit graph or the branch topology admits one fresh read of that
  view. The previously accepted records stay on screen while it runs; a revisit
  to a recent project paints from the warm copy first. The cache never crosses a
  service lifetime or a different repository at the same root.
- File and folder art in the diff tree uses the shared theme icon set so the
  crate does not depend on the Files feature.

## Verify

```sh
cargo nextest run -p octarium-ui-git --lib
```
