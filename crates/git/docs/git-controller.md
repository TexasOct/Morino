# Headless Git controller

[Crate README](../README.md) · [API values](../../api/src/git.rs)

## Scope

`octarium_git::GitController` implements the local logic requested after
the read-only preview design. It reuses installed Git rather than introducing a
second repository engine. Commit patch inspection additionally uses the existing
workspace `tempfile` dependency for private, automatically removed blob snapshots.

| Capability | Public entrypoint / mutation |
| --- | --- |
| Repository presence, installed-tool facts, configured identity, default branch | `GitController::probe` |
| Create a repository and open its controller | `GitController::init` |
| Combined observation | `observe` → status, local/remote-tracking branches, worktrees, remotes and bounded local log |
| Captured commit manifest / per-file source sides and patch | `commit_changes` / `commit_diff`: full-OID target, first-parent or root comparison, no workspace/index reads |
| Local commit history | `GitSnapshot::log`: up to 100 commits from captured HEAD, OID/parents/author/time/subject; unborn history is empty |
| Current branch, OID, upstream, local ahead/behind, changed files | `status` |
| Branch refs and symbolic targets | `branches` |
| Stage/unstage explicit changed files | `GitMutation::Stage` / `Unstage` |
| Commit exactly the current index | `GitMutation::Commit` |
| Write repository-local author identity | `GitMutation::SetIdentity` |
| Create and safely switch a local branch | `CreateBranch` / `SwitchBranch` |
| Worktree list | `worktrees` |
| Inspect another listed worktree's status | `worktree_status` |
| Create linked worktree on existing/new branch or detached commit | `AddWorktree` |
| Update linked worktree location | `MoveWorktree` |
| Delete a clean, unlocked linked worktree | `RemoveWorktree` |
| Lock/unlock, optional lock reason | `LockWorktree` / `UnlockWorktree` |
| Configured fetch/push URLs, including multiple URLs and push fallback | `remotes` |

“Update worktree” means moving its directory; switching its branch is done
through a controller bound to that worktree. Removing a worktree does not delete
its branch. Destinations must be new absolute paths with an existing parent.
Bare repositories are not workspace controllers. No force variants are exposed.
Git itself refuses dirty removal, branch-in-use conflicts and unsupported
submodule worktree moves/removals. The controller additionally refuses main
worktree mutations, foreign paths, existing destinations and moving/removing its
own bound workspace. Retire that workspace's owners before managing it through
another controller; the controller does not discover or retire other application
workspace/session owners on the caller's behalf.

Local log uses NUL-delimited machine fields, capped at 100 entries and the same
output/deadline limits; it captures the status HEAD OID rather than querying a
later moving HEAD. It never fetches, follows external helpers or parses decorated
human-facing log output. This is not graph pagination.

Commit inspection is separate from `observe`. It validates service/workspace/root,
actual commit metadata and exact manifest-file membership. Raw NUL paths preserve
rename pairs and byte identity. Manifests are capped at 10,000 files / 50,000 path
components, depth 64 and 4,096 path bytes; blobs at 2 MiB each plus the normal
process output/deadline limit. Binary, invalid UTF-8, submodule and oversized files
have explicit non-text outcomes. Text inspection returns the original UTF-8
Before/After blobs and raw unified patch from the same immutable comparison
(`GitDiffContent::Sides`). Patch construction uses private temporary a/b paths,
preserves executable/symlink modes, disables external diff/textconv/color and
fixes quotePath. Temporary data is removed on return, including cancellation.
It does not touch index, refs or worktree files. The UI aligns original sides
for presentation; raw patch Copy remains independent. This is per-file commit
inspection, not working-tree diff or graph paging.

## Presence, creation and absence

`probe` is side-effect free and answers successfully for a root without `.git`:
`GitRepositoryState::Absent` is a value, not a failure. `state` is `None` only
when the installed tool cannot answer, which `GitTool::{Missing, TooOld}`
explains; every command runs under a fixed prelude (`--no-lazy-fetch`, no
hooks, no lazy fetch), so the tool-version answer is a real capability test
rather than a version-string guess. `identity` and `default_branch` come from
configuration and do not require a repository.

`init` refuses a root that already has a `.git` entry or already belongs to
another worktree: a nested repository is never a usable onboarding result. The
requested branch is validated with `check-ref-format`; identity is written with
`--local` only into keys that scope does not already set, so global
configuration is untouched and an existing local identity is never overwritten.
Creation is not transactional: a failure after `git init` leaves the repository
in place, and the next probe reports it.

`Commit` commits exactly the current index (`-F -`, hooks disabled, no signing,
no `--all`/`--amend`/`--force`). An empty index is refused as `Rejected` instead
of surfacing Git's exit message, and the message is bounded by the configured
input limit.

This delivery does **not** implement graph, automatic refresh/watchers,
retained loading/stale UI state, workspace registration, transport serialization,
`Backend::command/query` dispatch or snapshot subscriptions. It does not alter
Files/editor drafts, Dock persistence or UI. Opening a listed worktree as an app
workspace still requires the existing validated workspace registry flow.

## Host usage

Construct one controller for a registered workspace's project root, not process
cwd. All construction, reads and mutations are blocking and must run on a host
background worker. Share it with `Arc` if needed; concurrent operations on one
controller return `Busy` rather than queueing. Different controllers/processes
can change the same repository, so revisions are not an external lock.

```rust,no_run
use octarium_api::{git::{GitMutation, GitPath}, identity::WorkspaceKey};
use octarium_git::{GitCancellation, GitController, GitOptions};
use std::path::Path;

fn example(workspace: WorkspaceKey, registered_root: &Path)
    -> Result<(), octarium_api::BackendError>
{
    let cancel = GitCancellation::default();
    let git = GitController::open(
        workspace, registered_root, GitOptions::default(), &cancel,
    )?;
    let observation = git.observe(&cancel)?;
    // Adopt only into the matching service/workspace/repository owner.
    // Paths are repository-relative, even for a workspace subdirectory.
    let selected = GitPath::new(b"src/example.rs".to_vec()).unwrap();
    if observation.value.status.paths.iter().any(|entry| entry.path == selected) {
        let receipt = git.mutate(GitMutation::Stage { paths: vec![selected] }, &cancel)?;
        // Invalidate older observations and refresh separately.
        let refreshed = git.status(&cancel)?;
        assert!(refreshed.revision > receipt.revision);
    }
    Ok(())
}
```

Clone `GitCancellation` into the owner; call `cancel()` on retirement. Cancellation
is sticky and dropping a token alone does not cancel execution. Issue a fresh
token for a new operation. The host must join its worker before disposing of
resources or changing workspace ownership. Each other-worktree status is an
individual request; the host chooses bounded scheduling and retains independent
loading/error state. The controller itself executes at most one child at a time.

## Observation identity and paths

Every result carries the existing `WorkspaceKey`, canonical common Git directory,
per-worktree Git directory/root, selected workspace root and revision. Each open
allocates a fresh `ServiceId` through the shared `octarium_api::identity` epoch
allocator, including a reopen within the same backend lifetime. Compare the service and
workspace binding before revisions; an old controller's revision is never a new
controller's version. Revisions advance before effects and are checked against
overflow. Snapshots are timestamped observations across commands, not atomic Git
transactions; external Git may change immediately after any read.

Canonical directory device/inode identities are checked before each operation
and again after observations, detecting replaced/retargeted bindings. This is a
local trusted-repository boundary, not a sandbox against a hostile process
continually replacing repository files. Other-worktree observations identify
the actual inspected worktree but keep the originating workspace key; their
paths do not grant Files authorization.

A workspace inside a worktree scopes only changed paths. Branches, HEAD and
worktrees remain repository-wide. Rename records touching either side of the
subtree remain visible, but mutating a cross-boundary pair is refused. Index,
worktree, conflict and submodule dimensions remain separate; unsaved drafts are
not represented. `GitPath` preserves raw repository-relative bytes, including
newlines and Unix non-UTF-8 names, rather than coercing names to display strings.
Consumers may display a lossy label, but must send original path bytes back.

Stage/unstage accept only explicit current changed file identities, not directory
prefixes or arbitrary pathspecs. Directory/gitlink mutations are refused rather
than recursively staging unselected files; submodule status is still reported.
Rename pairs are handled together; an explicitly recreated original name takes
priority over its old rename-source role. Unstage preserves disk bytes, including
before the first commit. Symlink leaves may be tracked, but symlinked parents
cannot authorize access outside the bound workspace.

## Execution and errors

The adapter currently supports Unix (the project's macOS/Linux targets);
non-Unix returns `Unsupported`. Runtime capability probes exercise
`--no-lazy-fetch`, porcelain v2 and `worktree list --porcelain -z`; no numeric
version-string guess is used. An absent Git or non-repository root returns
`NotFound`; unsupported output/capability returns `Unsupported`. Files remains
independent of Git availability.

Defaults: 15 seconds for the **whole** controller call, 16 MiB combined
stdout/stderr per child; selected-path stdin is also bounded. Callers may set
`GitOptions` and inject the executable. No truncated observation is returned.
Commands use argument arrays, literal NUL-delimited paths and explicit roots,
not shell evaluation. Inherited `GIT_*` redirection/config variables are removed;
normal system/global/repository configuration remains applicable.

Reads disable optional index refresh writes and fsmonitor. All commands disable
hooks, recursive submodule actions, automatic maintenance and lazy object fetch;
Git transport protocols and terminal prompts are disabled. No fetch/pull/push is
exposed. Remote URLs are configured values before `insteadOf` rewriting, not
remote connectivity/availability checks, and may contain credentials: do not log
them or raw command diagnostics indiscriminately. Explicit write operations still
honor repository clean/smudge filters; this is not an untrusted-code sandbox.

Unix pipes are nonblocking with bounded draining and deadline/cancel checks. The
child owns an isolated process group; cleanup kills group helpers before reaping
the pinned leader, including helpers that closed their pipes. There are no
request-owned reader/writer threads left behind. Helpers deliberately escaping
the process group are outside this local adapter's sandbox guarantees.

Errors reuse `BackendError` (`Busy`, `Cancelled`, `DeadlineExceeded`, `Oversized`,
`Denied`, `ChangedDuringOperation`, `UnsupportedEncoding`, `Rejected`, etc.), with
workspace context on controller operations and original stderr for command
refusals. Mutations are **not transactions**: errors, timeouts or cancellation can
follow effects (for example worktree add may already have created its branch).
They can leave Git lock files. Do not automatically retry, roll back, remove lock
files or claim that failure implies no changes; refresh and surface diagnostics.
Successful mutation receipts invalidate earlier observations; refresh is separate
so a failed follow-up read cannot hide the original successful write.

## Verification

Public behavior uses isolated real repositories under
[`tests/git_controller.rs`](../tests/git_controller.rs), with parser-only controls
in [`src/parse.rs`](../src/parse.rs). Run from the workspace root:

```sh
cargo nextest run -p octarium-git
cargo test -p octarium-git --doc
```

Coverage includes staged/unstaged overlap, initial and detached HEAD, unusual
filenames, conflicts, submodules, rename pairs, subtree boundaries, main/dirty/
locked/foreign worktree refusal, worktree create/move/remove/lock, multi-URL
remotes, unchanged index/ref reads, disabled hooks, environment retargeting,
controller replacement, process deadlines/cancellation/output limits and helper
cleanup. A raw non-UTF-8 filesystem test reports unavailable capability on hosts
that reject the name; parser coverage remains unconditional. These are headless
controls, not UI/native acceptance of the original preview plan.
