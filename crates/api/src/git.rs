//! Neutral, disk/index-only Git observations and explicit local mutations.
//!
//! Absolute paths are local host paths, not Files authorization. `GitPath`
//! preserves repository-relative Git bytes (including non-UTF-8 names).
use std::{path::PathBuf, time::SystemTime};

use crate::{
    error::BackendError,
    identity::{ServiceId, WorkspaceKey},
};

/// Work submitted by the Git feature to its acquired workspace.
pub enum GitOperation {
    Observe { skip: usize, log: Option<usize> },
    Graph(GitGraphQuery),
    Probe,
    Init(GitInitRequest),
    Mutate(GitMutation),
    CommitChanges(GitCommitTarget),
    CommitDiff(GitCommitTarget, GitCommitFile, bool),
    WorktreeDiff(GitWorktreeDiffRequest),
}
pub enum GitOperationResult {
    Probe(GitProbe),
    Graph(GitObservation<GitGraphPage>),
    Initialized(GitObservation<GitSnapshot>),
    Snapshot {
        mutation: Option<Result<GitMutationReceipt, BackendError>>,
        observation: Result<GitObservation<GitSnapshot>, BackendError>,
    },
    CommitChanges(GitObservation<GitCommitChanges>),
    CommitDiff(GitObservation<GitCommitDiff>),
    WorktreeDiff(GitObservation<GitWorktreeDiff>),
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct GitRepository {
    /// Shared identity across linked worktrees.
    pub common_directory: PathBuf,
    pub git_directory: PathBuf,
    pub worktree_root: PathBuf,
    pub workspace_root: PathBuf,
}

/// Whether this workspace root can be used as a repository at all. Absence is
/// a value, not a failure: a project folder without `.git` is a normal state
/// that a host can offer to initialize. Only an undeterminable state (missing
/// or too old installed Git) is absent here, and `GitTool` explains it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitRepositoryState {
    Repository(GitRepository),
    /// No repository at or above the root; Git itself confirmed this.
    Absent {
        root: PathBuf,
    },
    Unusable {
        root: PathBuf,
        reason: GitUnusable,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitUnusable {
    BareRepository,
    /// A `.git` entry exists but cannot be resolved as a worktree of this root.
    Metadata,
}

/// Installed-tool facts. A missing or outdated Git is an environment state to
/// explain, not a transport failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitTool {
    Available {
        version: String,
    },
    Missing,
    /// Present, but it refuses the required commands or options.
    TooOld {
        version: String,
        requirement: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct GitIdentity {
    pub name: String,
    pub email: String,
}

/// One bounded, side-effect-free read of workspace Git facts. `state` is None
/// when the installed tool cannot answer; identity and default branch are read
/// from configuration and do not require a repository.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitProbe {
    pub tool: GitTool,
    pub state: Option<GitRepositoryState>,
    pub identity: Option<GitIdentity>,
    pub default_branch: String,
}

/// Creation request for a workspace root that has no repository yet.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct GitInitRequest {
    pub initial_branch: String,
    /// Written to repository-local configuration only when that configuration
    /// does not already define an identity.
    pub identity: Option<GitIdentity>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitObservation<T> {
    /// Fresh controller-service incarnation, including when the same workspace
    /// is reopened in the same Backend. Compare this before comparing revisions.
    pub service: ServiceId,
    pub workspace: WorkspaceKey,
    pub repository: GitRepository,
    /// Monotonic within one controller lifetime, not a filesystem transaction.
    pub revision: u64,
    pub observed_at: SystemTime,
    pub value: T,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GitSnapshot {
    pub status: GitStatus,
    pub branches: Vec<GitBranch>,
    pub worktrees: Vec<GitWorktree>,
    pub remotes: Vec<GitRemote>,
    /// At most 100 local commits reachable from the observed HEAD.
    pub log: Vec<GitCommit>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct GitCommit {
    pub oid: String,
    pub parents: Vec<String>,
    pub author: String,
    pub committed_at: i64,
    pub subject: String,
}

/// Independent history query. A branch is an exact full local or tracking ref.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize)]
pub struct GitGraphFilter {
    pub branch: Option<String>,
    pub search: Option<String>,
    pub first_parent: bool,
    /// Exact author identity; same display names with another email differ.
    pub author: Option<GitIdentity>,
    /// Literal repository-relative path. A directory is marked separately so
    /// a file and a prefix directory stay distinct.
    pub path: Option<GitPath>,
    pub path_directory: bool,
    /// Half-open commit-time range `[since, until)` in Unix seconds.
    pub since: Option<i64>,
    pub until: Option<i64>,
    /// Exact full tag ref, distinct from a branch of the same short name.
    pub tag: Option<String>,
}

impl GitGraphFilter {
    pub fn has_structured_filters(&self) -> bool {
        self.author.is_some()
            || self.path.is_some()
            || self.since.is_some()
            || self.until.is_some()
            || self.tag.is_some()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct GitTag {
    pub reference: String,
    /// Commit the tag peels to; `None` when it does not point to a commit.
    pub target: Option<String>,
    pub annotated: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct GitGraphQuery {
    pub filter: GitGraphFilter,
    pub limit: u32,
    pub cursor: Option<GitGraphCursor>,
    pub topology: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct GitGraphCursor {
    pub filter: GitGraphFilter,
    pub tips: Vec<String>,
    pub offset: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitGraphPage {
    pub branches: Vec<GitBranch>,
    pub commits: Vec<GitCommit>,
    pub next: Option<GitGraphCursor>,
    pub topology: Option<GitBranchTopology>,
    /// Bounded tag directory with peeled commit targets. Old daemons omit it.
    pub tags: Vec<GitTag>,
    /// Bounded authors observed on the resolved tips for filter choices.
    pub authors: Vec<GitIdentity>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitBranchTopology {
    pub baseline: Option<String>,
    pub nodes: Vec<GitBranchNode>,
    pub worktrees: Vec<GitWorktree>,
    pub limited: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitBranchNode {
    pub branch: GitBranch,
    pub tip: GitCommit,
    pub parent: Option<String>,
    pub base: Option<GitCommit>,
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
    pub commits: Vec<GitCommit>,
}

/// Immutable commit selected from a particular controller incarnation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct GitCommitTarget {
    pub service: ServiceId,
    pub workspace: WorkspaceKey,
    pub repository: GitRepository,
    pub commit: GitCommit,
    /// Explicit immutable ancestor for a cumulative comparison.
    pub range_base: Option<String>,
}

impl GitCommitTarget {
    pub fn comparison_base(&self) -> Option<String> {
        self.range_base
            .clone()
            .or_else(|| self.commit.parents.first().cloned())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct GitCommitFile {
    pub path: GitPath,
    pub original_path: Option<GitPath>,
    pub change: GitChange,
    pub old_mode: String,
    pub new_mode: String,
    pub old_oid: String,
    pub new_oid: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitCommitChanges {
    pub commit: GitCommit,
    /// First parent, or None for comparison with the empty tree.
    pub base: Option<String>,
    /// Repository-wide, not limited to a selected workspace subdirectory.
    pub files: Vec<GitCommitFile>,
    /// Available direct parents, in commit order.
    pub parent_commits: Vec<GitCommit>,
    pub author_email: String,
    pub body: String,
    pub refs: Vec<String>,
    /// Aligned with `files`; absent entries are binary or unavailable.
    pub lines: Vec<Option<GitLineStats>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitCommitDiff {
    pub oid: String,
    pub base: Option<String>,
    pub file: GitCommitFile,
    pub content: GitDiffContent,
}

/// Which side of the working-tree observation a comparison reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GitDiffSide {
    /// HEAD to index, or the empty tree for an unborn branch.
    Staged,
    /// Index to working tree.
    Unstaged,
    /// Empty content to the current untracked file.
    Untracked,
}

/// A bounded read-only working-tree comparison request. The status version is
/// the `GitStatus::version()` of the observation the path and side came from;
/// a controller refuses the request when the current status differs.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct GitWorktreeDiffRequest {
    pub workspace: WorkspaceKey,
    pub repository: GitRepository,
    pub path: GitPath,
    pub side: GitDiffSide,
    pub status_version: u64,
    pub ignore_whitespace: bool,
}

/// One path's working-tree comparison. The response repeats the validated
/// path, side, repository and status version so the client can reject stale
/// or foreign results without trusting a display label.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitWorktreeDiff {
    pub workspace: WorkspaceKey,
    pub repository: GitRepository,
    pub path: GitPath,
    pub side: GitDiffSide,
    pub status_version: u64,
    pub ignore_whitespace: bool,
    pub content: GitDiffContent,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitDiffContent {
    /// Exact UTF-8 patch output. Names refer to a/ and b/ commit paths.
    Text(String),
    /// Original UTF-8 sides and patch from the same immutable comparison.
    Sides {
        before: String,
        after: String,
        patch: String,
    },
    Binary {
        before_bytes: u64,
        after_bytes: u64,
    },
    TooLarge {
        actual_bytes: u64,
        limit: u64,
    },
    UnsupportedEncoding,
    Submodule,
    MetadataOnly,
    /// Unmerged path. No textual patch is invented for conflict markers.
    Conflict,
    /// A special entry (for example a symbolic link or non-regular file) that
    /// is reported but never followed or previewed as text.
    Unsupported,
}

/// A nonempty, normalized, repository-relative path. Not a pathspec or a
/// workspace file identity. Conversion to a native path belongs to Backend.
#[derive(Clone, Debug, Eq, Hash, PartialEq, serde::Serialize)]
pub struct GitPath(Vec<u8>);

impl GitPath {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Result<Self, &'static str> {
        let bytes = bytes.into();
        if bytes.contains(&0)
            || bytes
                .split(|byte| *byte == b'/')
                .any(|part| part.is_empty() || part == b"." || part == b"..")
        {
            return Err("expected a normalized repository-relative Git path");
        }
        Ok(Self(bytes))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize)]
pub enum GitChange {
    #[default]
    Unchanged,
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Unmerged,
    Untracked,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitSubmoduleStatus {
    pub commit_changed: bool,
    pub tracked_changes: bool,
    pub untracked_changes: bool,
}

/// Added and removed text lines of one side of a change; absent for binary
/// content or when the count could not be taken.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GitLineStats {
    pub added: u64,
    pub removed: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitPathStatus {
    pub path: GitPath,
    pub original_path: Option<GitPath>,
    pub index: GitChange,
    pub worktree: GitChange,
    pub conflicted: bool,
    pub submodule: Option<GitSubmoduleStatus>,
    /// HEAD to index, for the staged group.
    pub index_lines: Option<GitLineStats>,
    /// Index to worktree, for the unstaged group.
    pub worktree_lines: Option<GitLineStats>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GitHead {
    /// None for detached HEAD; an unborn branch still has a name.
    pub branch: Option<String>,
    pub oid: Option<String>,
    pub upstream: Option<String>,
    /// Local tracking-ref comparison only; never implies a fetch.
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GitStatus {
    /// Repository-wide metadata even when paths are workspace-scoped.
    pub head: GitHead,
    pub paths: Vec<GitPathStatus>,
}

impl GitStatus {
    /// Clean in this observation's scope, not necessarily the entire repository.
    pub fn is_clean(&self) -> bool {
        self.paths.is_empty()
    }

    /// Deterministic content fingerprint of the status facts a worktree
    /// comparison is built from. Clients send this version and the controller
    /// re-reads status before and after generating a patch, refusing stale
    /// requests instead of relabelling a changed path.
    pub fn version(&self) -> u64 {
        fn fnv(bytes: &[u8], hash: &mut u64) {
            for byte in bytes {
                *hash ^= u64::from(*byte);
                *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        fn text(value: &Option<String>, hash: &mut u64) {
            match value {
                Some(value) => {
                    fnv(
                        &u64::try_from(value.len()).unwrap_or(u64::MAX).to_le_bytes(),
                        hash,
                    );
                    fnv(value.as_bytes(), hash);
                }
                None => fnv(&0_u64.to_le_bytes(), hash),
            }
        }
        fn change(value: GitChange, hash: &mut u64) {
            fnv(
                &[match value {
                    GitChange::Unchanged => 0,
                    GitChange::Added => 1,
                    GitChange::Modified => 2,
                    GitChange::Deleted => 3,
                    GitChange::Renamed => 4,
                    GitChange::Copied => 5,
                    GitChange::TypeChanged => 6,
                    GitChange::Unmerged => 7,
                    GitChange::Untracked => 8,
                }],
                hash,
            );
        }
        fn lines(value: &Option<GitLineStats>, hash: &mut u64) {
            match value {
                Some(stats) => {
                    fnv(&[1], hash);
                    fnv(&stats.added.to_le_bytes(), hash);
                    fnv(&stats.removed.to_le_bytes(), hash);
                }
                None => fnv(&[0], hash),
            }
        }
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        fnv(b"morino-git-status-v1", &mut hash);
        text(&self.head.branch, &mut hash);
        text(&self.head.oid, &mut hash);
        text(&self.head.upstream, &mut hash);
        for value in [self.head.ahead, self.head.behind] {
            match value {
                Some(value) => {
                    fnv(&[1], &mut hash);
                    fnv(&value.to_le_bytes(), &mut hash);
                }
                None => fnv(&[0], &mut hash),
            }
        }
        fnv(&(self.paths.len() as u64).to_le_bytes(), &mut hash);
        for path in &self.paths {
            fnv(
                &(path.path.as_bytes().len() as u64).to_le_bytes(),
                &mut hash,
            );
            fnv(path.path.as_bytes(), &mut hash);
            match &path.original_path {
                Some(original) => {
                    fnv(&[1], &mut hash);
                    fnv(&(original.as_bytes().len() as u64).to_le_bytes(), &mut hash);
                    fnv(original.as_bytes(), &mut hash);
                }
                None => fnv(&[0], &mut hash),
            }
            change(path.index, &mut hash);
            change(path.worktree, &mut hash);
            fnv(&[u8::from(path.conflicted)], &mut hash);
            match &path.submodule {
                Some(submodule) => {
                    fnv(&[1], &mut hash);
                    fnv(
                        &[
                            u8::from(submodule.commit_changed),
                            u8::from(submodule.tracked_changes),
                            u8::from(submodule.untracked_changes),
                        ],
                        &mut hash,
                    );
                }
                None => fnv(&[0], &mut hash),
            }
            lines(&path.index_lines, &mut hash);
            lines(&path.worktree_lines, &mut hash);
        }
        hash
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitBranch {
    pub reference: String,
    pub oid: String,
    pub current: bool,
    pub upstream: Option<String>,
    pub symbolic_target: Option<String>,
    pub remote: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitWorktree {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub main: bool,
    pub bare: bool,
    pub detached: bool,
    /// Some("") represents a lock with no reason.
    pub locked: Option<String>,
    pub prunable: Option<String>,
    pub exists: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitRemote {
    pub name: String,
    /// Configured URLs, before insteadOf rewriting; credentials may be present.
    /// Consumers must not log these values indiscriminately.
    pub fetch_urls: Vec<String>,
    /// Falls back to fetch_urls when pushurl is absent.
    pub push_urls: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub enum GitWorktreeCheckout {
    ExistingBranch {
        name: String,
    },
    NewBranch {
        name: String,
        start_point: Option<String>,
    },
    Detached {
        start_point: Option<String>,
    },
}

/// No raw Git arguments, implicit network access, force/reset-hard/clean,
/// discard or push operation is exposed by this controller. Repository creation
/// is not a mutation: it needs `GitController::init`, which has no repository
/// to open first.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub enum GitMutation {
    /// Explicit changed files only; rename pairs are staged together.
    Stage {
        paths: Vec<GitPath>,
    },
    /// Leaves worktree bytes untouched, including in an unborn repository.
    Unstage {
        paths: Vec<GitPath>,
    },
    /// Commits exactly the current index. Never stages, amends or forces.
    Commit {
        message: String,
    },
    /// Configures a remote URL. Never fetches, never verifies reachability and
    /// never rewrites an existing remote name.
    AddRemote {
        name: String,
        url: String,
    },
    /// Writes the repository-local author identity. Never global configuration
    /// and never over a value already set in that scope.
    SetIdentity {
        identity: GitIdentity,
    },
    CreateBranch {
        name: String,
        start_point: Option<String>,
    },
    SwitchBranch {
        name: String,
    },
    AddManagedWorktree {
        base: String,
    },
    AddWorktree {
        path: PathBuf,
        checkout: GitWorktreeCheckout,
    },
    MoveWorktree {
        path: PathBuf,
        destination: PathBuf,
    },
    RemoveWorktree {
        path: PathBuf,
    },
    LockWorktree {
        path: PathBuf,
        reason: Option<String>,
    },
    UnlockWorktree {
        path: PathBuf,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitMutationReceipt {
    pub service: ServiceId,
    pub workspace: WorkspaceKey,
    pub repository: GitRepository,
    pub created_worktree: Option<PathBuf>,
    /// Invalidates earlier observations. Refresh separately after success.
    pub revision: u64,
}
