# octarium-ui-git

The Git feature owns the reader and mutations on a captured workspace lane,
repository onboarding, and the native Git panel: the right drawer, the tiled
workspace view (commit log, working tree, branch topology and diff preview),
commit inspection and the worktree comparison.

**Layer**: UI feature.

## Entry points

| Module | Owns |
| --- | --- |
| `port.rs` / `ipc/` | the lane seam the client adapts and request/subscription polling on the captured workspace lane |
| `plugin.rs`, `plugin/` | installation, demand ledger, snapshot publication and the workspace VCS summary service |
| `runtime.rs`, `overview.rs`, `local_summary.rs` | worker-owned reader, visibility demand and live overview cache/sidebar sweeps |
| `reader.rs` | one latest read per scope, generation and authority checks, graph/timeline paging, commit changes/diff, worktree diff validation, and a bounded warm cache keyed by service lifetime, workspace and repository root |
| `graph.rs` / `patch.rs` | lane assignment for the commit graph and unified-patch parsing |
| `pane.rs` | per-workspace panel state: view (`Graph`/`Worktree`/`Topology`), selected commit, selected history or worktree file (full target/path identity, side and status version), filters, folded paths, preview and column preferences. Nothing here is written into the layout document |
| `surface.rs`, `surface/{state,worker}.rs` | `GitPlugin`, the `octarium.git` drawer provider and the `git` tiled provider, `GitDrawerProvider`, shared worker state, panel-header contributions and open/beside commands |
| `view/git/header.rs` | pane-header leading view switcher (`header_leading`) and trailing branch/worktree chips (`header_badge`), indicator, keyboard and width breakpoints |
| `view/git/tiled.rs` | tiled panel layout, the single read-coordination effect, pane state wiring and view switching |
| `view/git/tiled/{log,inspector,worktree,diff,topology}.rs` | commit log/branch rail/filters, commit inspector and file tree, working-tree status groups and diff, shared history preview and branch topology |
| `view/git/dock.rs` | `GitDockProps`, the per-instance services passed to the tiled body |
| `view/git/tab.rs` | tab presentation; the title stays `Git` and selections live in the pane chrome/inspector |
| `view/git/{changes,labels,presentation,patch_view,status,setup,start}.rs` | shared change tree, branch colours, diff/status text, patch rendering and repository onboarding |

## Boundaries

- The client supplies authenticated request and subscription handles along with
  workspace, task, and window bindings. Sidebar scans run read-only Git commands
  for local workspace roots. Workspace operations execute through the daemon.
- Every result is validated against the scope, repository authority, revision
  and — for worktree comparisons — the exact path, side and status version. An
  expired selection stays an error instead of a relabel.
- The tiled panel contributes its view switcher through
  `PanelInstance::header_leading` and its branch/worktree chips through
  `header_badge`; the frame still owns the tab identity, drag zone and native
  split/close controls. The drawer keeps its own compact navigation.
- The reader owns one latest job. A single coordination effect in the tiled panel
  decides the next visible read (selected commit changes, graph page, file diff
  or worktree comparison) and never resubmits a failed request in a loop.
- The tab keeps one stable title and decoration; the selected commit, short id
  and file selection live in the inspector/preview chrome.
- A workspace has one Git tab. Opening from the drawer uses `NewStage`; opening
  beside an existing tiled source uses `CombineIntoSplit` and closes the drawer.
  The source pane is remembered only in memory and receives focus back when Git
  closes.
- Worktree browsing is read-only. Text/binary/size/encoding/submodule/conflict
  outcomes are explicit variants; the controller never follows symlinks or runs
  a diff outside the workspace scope.

## Verify

```sh
cargo nextest run -p octarium-ui-git --lib
cargo nextest run -p octarium-git --lib
cargo nextest run -p octarium-git --test git_controller
cargo nextest run -p octarium-wire --lib
```
