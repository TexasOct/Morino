# morino-ui-git

The Git feature owns the backend reader and mutations on a captured workspace
lane, repository onboarding state, the typed NSH native bridge
(`morino-ui-git/native`), and the colocated TSX UI (`views/`): the right
drawer, the pane header switcher/badges, and the tiled workspace view (commit
graph/log, working tree, branch topology, commit inspector, and diff preview).

**Layer**: UI feature.

## Entry points

| Path | Owns |
| --- | --- |
| `src/port.rs`, `src/ipc/` | the lane seam the client adapts and request/subscription polling on the captured workspace lane |
| `src/plugin.rs`, `src/plugin/` | installation, demand ledger, snapshot publication and the workspace VCS summary service |
| `src/runtime.rs`, `src/overview.rs`, `src/local_summary.rs` | worker-owned reader, visibility demand and live overview cache/sidebar sweeps |
| `src/reader.rs`, `src/reader/authority_tests.rs` | one latest read per scope, generation and authority checks, graph/timeline paging, commit changes/diff, worktree diff validation, warm cache, and `Submit` |
| `src/graph.rs`, `src/patch.rs`, `src/changes.rs`, `src/status.rs` | lane assignment for the commit graph, bounded unified-patch parsing with inline LCS, compressed change-tree folding, and status group helpers |
| `src/pane.rs` | per-workspace panel state: view (`Graph`/`Worktree`/`Topology`), selected commit, selected history or worktree file, filters, folded paths, preview and column preferences |
| `src/surface.rs`, `src/surface/{state,worker}.rs` | `GitPlugin`, `morino.git` drawer and `git` tiled descriptors, worker registration, demand ledger, tab presentation, and navigation admission |
| `src/bridge.rs`, `src/bridge/{types,projection,commands}.rs` | `morino-ui-git/native` (`MorinoGit`) synchronous JSON snapshot, revision subscription, demand acquire/release, action dispatch, pane updates, and worktree default seeding |
| `src/hybrid.rs` | `MorinoRustPlugin` capability descriptor (`daemon-worker`, `git-diff-engine`, `topology-canvas`) |
| `views/index.tsx` | `@morino/plugin-git` `definePlugin` entry exporting drawer, tiled panel, `renderHeaderLeading`, and `renderHeaderActions` |
| `views/state/` | TypeScript snapshot DTOs, injectable `GitBridgeAdapter`, demand hook, error observer, and i18n formatting helpers |
| `views/shared/` | Git semantic tokens, pills/stats/avatars, `ChangeTree`, dual-engine `PatchView` (`<DiffView>` + virtualized `<List>`), `ResizeDivider`, and `SetupView` onboarding cards |
| `views/header/GitPaneHeader.tsx` | responsive pane-header view switcher (`Graph`/`Worktree`/`Topology`) and trailing branch/worktree chips |
| `views/drawer/` | right drawer (`GitDrawer`, `DrawerChanges`, `DrawerLog`) |
| `views/tiled/` | tiled Git panel (`GitTiledPane`, `BranchRail`, `CommitGraphCanvas`, `LogView`, `CommitInspector`, `DiffPreview`, `WorktreeView`, `TopologyMapCanvas`, `TopologyView`) |
| `tests/views/` | headless TSX view fixtures and mock adapter for the drawer, header breakpoints, and tiled views (executed via `apps/morino-client/tests/views/git.test.tsx`) |

## Boundaries

- The client supplies authenticated request and subscription handles along with
  workspace, task, and window bindings. Sidebar scans run read-only Git commands
  for local workspace roots. Workspace operations execute through the daemon.
- Every result is validated against the scope, repository authority, revision
  and — for worktree comparisons — the exact path, side and status version. An
  expired selection stays an error instead of a relabel.
- All presentation lives in `views/` and consumes semantic `git-*` theme tokens
  plus `@morino/kit` primitives and shared icons; no raw colors or duplicated
  SVG assets are permitted.
- The tiled panel contributes its view switcher through
  `PanelContribution::renderHeaderLeading` and its branch/worktree chips through
  `renderHeaderActions`.
- Worktree browsing is read-only. Text/binary/size/encoding/submodule/conflict
  outcomes are explicit variants.

## Verify

```sh
cargo nextest run -p morino-ui-git --lib --locked --offline
```

For TSX changes, run `python3 scripts/sync_tsx_aliases.py --check`, plus
`nsh check`, `nsh build`, and `nsh test tests/views/git.test.tsx` inside
`apps/morino-client`.
