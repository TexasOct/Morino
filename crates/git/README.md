# morino-git

Headless Git controller over the installed `git`. Owns repository observation and a
minimal mutation set; does not implement Git and does not register workspaces.

**Layer**: L2. Daemon-side; callers reach it through the backend.

## Entry points

| Module | Owns |
| --- | --- |
| `process.rs` | spawning installed Git, bounded output, environment isolation |
| `parse.rs` | machine-readable parsing into `morino_api::git` values |
| `diff.rs` | commit manifests, per-file sides, patches |
| `mutation.rs` | stage, unstage, commit, identity, branch, worktree |
| `lib.rs` | `GitController`: one canonical directory, Busy admission |

## Boundaries

- Blocking: run on a host background worker, never in a render/update path.
- One controller is bound to one canonical workspace directory and serializes
  operations with Busy admission; there is no unbounded internal queue.
- Paths are bytes (`GitPath`), because repository paths need not be UTF-8.
- Mutations never stage implicitly, amend, force, or touch global configuration.
- Controllers do not register or acquire workspaces; that belongs to the store/host.

Behavior detail: [headless controller](docs/git-controller.md). Business view:
[代码与终端](../../docs/business/code-and-terminal.md#git).

## Verify

```sh
cargo nextest run -p morino-git --lib
cargo nextest run -p morino-git --test git_controller
```
