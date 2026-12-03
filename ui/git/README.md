# octarium-ui-git

The Git feature: the read-only reader over the injected lane, repository
onboarding, and the Git NSH panes (status, commit graph, commit detail, tiled
window and branch topology).

**Layer**: UI feature.

## Entry points

| Module | Owns |
| --- | --- |
| `port.rs` | the lane seam the client adapts; blocking work runs off the UI thread |
| `reader.rs` | one latest read per scope, generation and authority checks, graph paging, intent admission |
| `setup.rs` | no-repository drafts: init, first commit, linked worktree |
| `graph.rs` / `patch.rs` | lane assignment for the commit graph and unified-patch parsing |
| `view/` | NSH panes; `view::GitModel` is what they read from the App |
| `view/git/labels.rs` | branch identity colours and the chips that carry them |
| `view/git/tab.rs` | the `TabKind` that gives a Git window its dock tab |
| `view/git/dock.rs` | the `DockPage` (`octarium.git/window`) mounted by the dock card |

## Boundaries

- This crate never opens a socket or runs a command: the client injects
  `port::GitService`, the deadline clock and workspace-opening closures.
- Every result is validated against the scope, repository authority and revision
  it was asked for; an expired selection stays an error instead of a relabel.
- Panes share `octarium-ui-theme` tokens and `octarium-ui-component` primitives;
  they own no colour literals and no window custody.
- A Git window is a registered dock tab (`tab::KIND`) whose body is a registered
  Dock page (`GIT_DOCK`). The window layer knows only the registered
  capabilities: it saves the tab as a workspace Git graph and closes it
  immediately. A workspace has one Git tab. Opening another commit retargets
  that tab for the current scope. Branch identity keeps one tint across rails, chips,
  topology cards, tab and header.
- File and folder art in the diff tree uses the shared theme icon set so the
  crate does not depend on the Files feature.

## Verify

```sh
cargo nextest run -p octarium-ui-git --lib
```
