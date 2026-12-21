//! Owned Git messages. Repository-relative paths preserve Git's bytes; native
//! paths use the negotiated host-path vocabulary, never shell arguments.
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use octarium_api::git as api;

use crate::{
    error::WireBackendError,
    ids::{WirePath, WireServiceId, WireWorkspaceKey},
};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct WireGitBranchTopology {
    pub baseline: Option<String>,
    pub nodes: Vec<WireGitBranchNode>,
    #[serde(default)]
    pub worktrees: Vec<WireGitWorktree>,
    pub limited: bool,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct WireGitBranchNode {
    pub branch: WireGitBranch,
    pub tip: WireGitCommit,
    pub parent: Option<String>,
    pub base: Option<WireGitCommit>,
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
    pub commits: Vec<WireGitCommit>,
}

pub const OPERATION_GIT_BEGIN: &str = "git.begin";
pub const OPERATION_GIT_RUN: &str = "git.run";
pub const OPERATION_GIT_CANCEL: &str = "git.cancel";
pub const OPERATION_GIT_SUMMARIES: &str = "git.summaries.v1";
pub const MAX_GIT_SUMMARY_WORKSPACES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireGitSummariesRequest {
    pub schema: u32,
    pub workspaces: Vec<WireWorkspaceKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireGitSummaryEntry {
    pub workspace: WireWorkspaceKey,
    pub root: WirePath,
    pub branch: Option<String>,
    pub worktree: WirePath,
    pub linked_worktree: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireGitSummariesReply {
    pub schema: u32,
    pub summaries: Vec<WireGitSummaryEntry>,
}

impl WireGitGraphFilter {
    pub fn has_structured_filters(&self) -> bool {
        self.author.is_some()
            || self.path.is_some()
            || self.since.is_some()
            || self.until.is_some()
            || self.tag.is_some()
    }
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct WireGitGraphFilter {
    pub branch: Option<String>,
    pub search: Option<String>,
    pub first_parent: bool,
    #[serde(default)]
    pub author: Option<WireGitIdentity>,
    #[serde(default)]
    pub path: Option<WireGitPath>,
    #[serde(default)]
    pub path_directory: bool,
    #[serde(default)]
    pub since: Option<i64>,
    #[serde(default)]
    pub until: Option<i64>,
    #[serde(default)]
    pub tag: Option<String>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct WireGitGraphQuery {
    pub filter: WireGitGraphFilter,
    pub limit: u32,
    pub cursor: Option<WireGitGraphCursor>,
    #[serde(default)]
    pub topology: bool,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct WireGitGraphCursor {
    pub filter: WireGitGraphFilter,
    pub tips: Vec<String>,
    pub offset: u32,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct WireGitGraphPage {
    pub branches: Vec<WireGitBranch>,
    pub commits: Vec<WireGitCommit>,
    pub next: Option<WireGitGraphCursor>,
    #[serde(default)]
    pub topology: Option<WireGitBranchTopology>,
    #[serde(default)]
    pub tags: Vec<WireGitTag>,
    #[serde(default)]
    pub authors: Vec<WireGitIdentity>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitTag {
    pub reference: String,
    pub target: Option<String>,
    pub annotated: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct WireGitBegin {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct WireGitJob {
    pub schema: u32,
    pub job: u64,
    #[serde(default)]
    pub graph: bool,
    #[serde(default)]
    pub topology: bool,
    #[serde(default)]
    pub diff_whitespace: bool,
    #[serde(default)]
    pub worktree_diff: bool,
    #[serde(default)]
    pub graph_filters: bool,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct WireGitRequest {
    pub schema: u32,
    pub job: u64,
    pub operation: WireGitOperation,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireGitOperation {
    Observe {
        /// Newest commits to read; absent keeps the controller's default.
        #[serde(default)]
        log: Option<u32>,
        /// Commits to skip from HEAD before reading `log`.
        #[serde(default)]
        skip: Option<u32>,
    },
    /// Side-effect-free facts about the workspace root and installed tool. A
    /// root without `.git` answers successfully with an absence state.
    Probe,
    /// Creates the repository, opens a controller and returns its first
    /// observation. Never dispatched to an already-open controller, because
    /// there is no repository to bind one to.
    Init {
        request: WireGitInitRequest,
    },
    Mutate {
        mutation: WireGitMutation,
    },
    Graph {
        query: WireGitGraphQuery,
    },
    CommitChanges {
        target: WireGitCommitTarget,
    },
    CommitDiff {
        target: WireGitCommitTarget,
        file: WireGitCommitFile,
        #[serde(default)]
        ignore_whitespace: bool,
    },
    WorktreeDiff {
        request: WireGitWorktreeDiffRequest,
    },
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireGitResult {
    Snapshot {
        mutation: Option<Result<WireGitMutationReceipt, WireBackendError>>,
        observation: Result<WireGitObservation<WireGitSnapshot>, WireBackendError>,
    },
    Probe {
        probe: WireGitProbe,
    },
    Initialized {
        observation: WireGitObservation<WireGitSnapshot>,
    },
    Graph {
        observation: WireGitObservation<WireGitGraphPage>,
    },
    CommitChanges {
        observation: WireGitObservation<WireGitCommitChanges>,
    },
    CommitDiff {
        observation: WireGitObservation<WireGitCommitDiff>,
    },
    WorktreeDiff {
        observation: WireGitObservation<WireGitWorktreeDiff>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitRepository {
    pub common_directory: WirePath,
    pub git_directory: WirePath,
    pub worktree_root: WirePath,
    pub workspace_root: WirePath,
}
/// Presence is part of the answer, so a host renders guidance instead of an
/// error for an ordinary project folder.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireGitRepositoryState {
    Repository {
        repository: WireGitRepository,
    },
    Absent {
        root: WirePath,
    },
    Unusable {
        root: WirePath,
        reason: WireGitUnusable,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireGitUnusable {
    BareRepository,
    Metadata,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireGitTool {
    Available {
        version: String,
    },
    Missing,
    TooOld {
        version: String,
        requirement: String,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitIdentity {
    pub name: String,
    pub email: String,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitProbe {
    pub tool: WireGitTool,
    pub state: Option<WireGitRepositoryState>,
    pub identity: Option<WireGitIdentity>,
    pub default_branch: String,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitInitRequest {
    pub initial_branch: String,
    pub identity: Option<WireGitIdentity>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitObservation<T> {
    pub service: WireServiceId,
    pub workspace: WireWorkspaceKey,
    pub repository: WireGitRepository,
    pub revision: u64,
    pub observed_unix_ms: u64,
    pub value: T,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitSnapshot {
    pub status: WireGitStatus,
    pub branches: Vec<WireGitBranch>,
    pub worktrees: Vec<WireGitWorktree>,
    pub remotes: Vec<WireGitRemote>,
    pub log: Vec<WireGitCommit>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitCommit {
    pub oid: String,
    pub parents: Vec<String>,
    pub author: String,
    pub committed_at: i64,
    pub subject: String,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitCommitTarget {
    pub service: WireServiceId,
    pub workspace: WireWorkspaceKey,
    pub repository: WireGitRepository,
    pub commit: WireGitCommit,
    #[serde(default)]
    pub range_base: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitCommitFile {
    pub path: WireGitPath,
    pub original_path: Option<WireGitPath>,
    pub change: WireGitChange,
    pub old_mode: String,
    pub new_mode: String,
    pub old_oid: String,
    pub new_oid: String,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitCommitChanges {
    pub commit: WireGitCommit,
    pub base: Option<String>,
    pub files: Vec<WireGitCommitFile>,
    #[serde(default)]
    pub parent_commits: Vec<WireGitCommit>,
    #[serde(default)]
    pub author_email: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub refs: Vec<String>,
    #[serde(default)]
    pub lines: Vec<Option<WireGitLineStats>>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitCommitDiff {
    pub oid: String,
    pub base: Option<String>,
    pub file: WireGitCommitFile,
    pub content: WireGitDiffContent,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitWorktreeDiffRequest {
    pub workspace: WireWorkspaceKey,
    pub repository: WireGitRepository,
    pub path: WireGitPath,
    pub side: WireGitDiffSide,
    pub status_version: u64,
    #[serde(default)]
    pub ignore_whitespace: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitWorktreeDiff {
    pub workspace: WireWorkspaceKey,
    pub repository: WireGitRepository,
    pub path: WireGitPath,
    pub side: WireGitDiffSide,
    pub status_version: u64,
    #[serde(default)]
    pub ignore_whitespace: bool,
    pub content: WireGitDiffContent,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireGitDiffSide {
    Staged,
    Unstaged,
    Untracked,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum WireGitDiffContent {
    Text(String),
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
    Conflict,
    Unsupported,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct WireGitPath(pub Vec<u8>);
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireGitChange {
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
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitSubmoduleStatus {
    pub commit_changed: bool,
    pub tracked_changes: bool,
    pub untracked_changes: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitLineStats {
    pub added: u64,
    pub removed: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitPathStatus {
    pub path: WireGitPath,
    pub original_path: Option<WireGitPath>,
    pub index: WireGitChange,
    pub worktree: WireGitChange,
    pub conflicted: bool,
    pub submodule: Option<WireGitSubmoduleStatus>,
    #[serde(default)]
    pub index_lines: Option<WireGitLineStats>,
    #[serde(default)]
    pub worktree_lines: Option<WireGitLineStats>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitHead {
    pub branch: Option<String>,
    pub oid: Option<String>,
    pub upstream: Option<String>,
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitStatus {
    pub head: WireGitHead,
    pub paths: Vec<WireGitPathStatus>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitBranch {
    pub reference: String,
    pub oid: String,
    pub current: bool,
    pub upstream: Option<String>,
    pub symbolic_target: Option<String>,
    pub remote: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitWorktree {
    pub path: WirePath,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub main: bool,
    pub bare: bool,
    pub detached: bool,
    pub locked: Option<String>,
    pub prunable: Option<String>,
    pub exists: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitRemote {
    pub name: String,
    pub fetch_urls: Vec<String>,
    pub push_urls: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireGitWorktreeCheckout {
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
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireGitMutation {
    Stage {
        paths: Vec<WireGitPath>,
    },
    Unstage {
        paths: Vec<WireGitPath>,
    },
    Commit {
        message: String,
    },
    SetIdentity {
        identity: WireGitIdentity,
    },
    AddRemote {
        name: String,
        url: String,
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
        path: WirePath,
        checkout: WireGitWorktreeCheckout,
    },
    MoveWorktree {
        path: WirePath,
        destination: WirePath,
    },
    RemoveWorktree {
        path: WirePath,
    },
    LockWorktree {
        path: WirePath,
        reason: Option<String>,
    },
    UnlockWorktree {
        path: WirePath,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireGitMutationReceipt {
    pub service: WireServiceId,
    pub workspace: WireWorkspaceKey,
    pub repository: WireGitRepository,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_worktree: Option<WirePath>,
}

// Every conversion is explicit and validated. These private helpers only remove
// repetition in struct fields, not a domain-serde tunnel through the protocol.
// Local conversion traits cover containers and existing identity/path DTOs.
trait Encode<W> {
    fn wire(&self) -> Result<W, WireBackendError>;
}
trait Decode<T> {
    fn native(self) -> Result<T, WireBackendError>;
}
macro_rules! scalar {
    ($($t:ty),*) => { $(impl Encode<$t> for $t { fn wire(&self) -> Result<$t, WireBackendError> { Ok(self.clone()) } } impl Decode<$t> for $t { fn native(self) -> Result<$t, WireBackendError> { Ok(self) } })* };
}
scalar!(String, u32, u64, i64, bool);
impl<T: Encode<W>, W> Encode<Vec<W>> for Vec<T> {
    fn wire(&self) -> Result<Vec<W>, WireBackendError> {
        self.iter().map(Encode::wire).collect()
    }
}
impl<T: Encode<W>, W> Encode<Option<W>> for Option<T> {
    fn wire(&self) -> Result<Option<W>, WireBackendError> {
        self.as_ref().map(Encode::wire).transpose()
    }
}
impl<W: Decode<T>, T> Decode<Vec<T>> for Vec<W> {
    fn native(self) -> Result<Vec<T>, WireBackendError> {
        self.into_iter().map(Decode::native).collect()
    }
}
impl<W: Decode<T>, T> Decode<Option<T>> for Option<W> {
    fn native(self) -> Result<Option<T>, WireBackendError> {
        self.map(Decode::native).transpose()
    }
}
macro_rules! conversion {
    ($native:ty, $wire:ty) => {
        impl Encode<$wire> for $native {
            fn wire(&self) -> Result<$wire, WireBackendError> {
                <$wire>::try_from(self)
            }
        }
        impl Decode<$native> for $wire {
            fn native(self) -> Result<$native, WireBackendError> {
                <$native>::try_from(self)
            }
        }
    };
}
macro_rules! identity {
    ($native:ty, $wire:ty, $encode:expr, $decode:expr) => {
        impl Encode<$wire> for $native {
            fn wire(&self) -> Result<$wire, WireBackendError> {
                ($encode)(self)
            }
        }
        impl Decode<$native> for $wire {
            fn native(self) -> Result<$native, WireBackendError> {
                ($decode)(self)
            }
        }
    };
}
identity!(
    std::path::PathBuf,
    WirePath,
    |v: &std::path::PathBuf| WirePath::from_path(v),
    |v: WirePath| Ok(v.to_path_buf())
);
identity!(
    octarium_api::ServiceId,
    WireServiceId,
    |v: &octarium_api::ServiceId| Ok(WireServiceId::from(v)),
    |v: WireServiceId| v.to_api()
);
identity!(
    octarium_api::WorkspaceKey,
    WireWorkspaceKey,
    |v: &octarium_api::WorkspaceKey| Ok(WireWorkspaceKey::from(v)),
    |v: WireWorkspaceKey| v.to_api()
);
identity!(
    api::GitPath,
    WireGitPath,
    |v: &api::GitPath| Ok(WireGitPath(v.as_bytes().to_vec())),
    |v: WireGitPath| api::GitPath::new(v.0).map_err(WireBackendError::invalid)
);

macro_rules! fields {
    ($wire:ident, $native:ident { $($field:ident),* $(,)? }) => {
        impl TryFrom<&api::$native> for $wire { type Error = WireBackendError; fn try_from(v: &api::$native) -> Result<Self, Self::Error> { Ok(Self { $($field: v.$field.wire()?),* }) } }
        impl TryFrom<$wire> for api::$native { type Error = WireBackendError; fn try_from(v: $wire) -> Result<Self, Self::Error> { Ok(Self { $($field: v.$field.native()?),* }) } }
        conversion!(api::$native, $wire);
    };
}
fields!(
    WireGitRepository,
    GitRepository {
        common_directory,
        git_directory,
        worktree_root,
        workspace_root
    }
);
fields!(
    WireGitSnapshot,
    GitSnapshot {
        status,
        branches,
        worktrees,
        remotes,
        log
    }
);
fields!(
    WireGitCommit,
    GitCommit {
        oid,
        parents,
        author,
        committed_at,
        subject
    }
);
fields!(
    WireGitGraphFilter,
    GitGraphFilter {
        branch,
        search,
        first_parent,
        author,
        path,
        path_directory,
        since,
        until,
        tag
    }
);
fields!(
    WireGitTag,
    GitTag {
        reference,
        target,
        annotated
    }
);
fields!(
    WireGitGraphQuery,
    GitGraphQuery {
        filter,
        limit,
        cursor,
        topology
    }
);
fields!(
    WireGitGraphCursor,
    GitGraphCursor {
        filter,
        tips,
        offset
    }
);
fields!(
    WireGitGraphPage,
    GitGraphPage {
        branches,
        commits,
        next,
        topology,
        tags,
        authors
    }
);
fields!(
    WireGitBranchTopology,
    GitBranchTopology {
        baseline,
        nodes,
        worktrees,
        limited
    }
);
fields!(
    WireGitBranchNode,
    GitBranchNode {
        branch,
        tip,
        parent,
        base,
        ahead,
        behind,
        commits
    }
);
fields!(
    WireGitCommitTarget,
    GitCommitTarget {
        service,
        workspace,
        repository,
        commit,
        range_base
    }
);
fields!(
    WireGitCommitFile,
    GitCommitFile {
        path,
        original_path,
        change,
        old_mode,
        new_mode,
        old_oid,
        new_oid
    }
);
fields!(
    WireGitCommitChanges,
    GitCommitChanges {
        commit,
        base,
        parent_commits,
        author_email,
        body,
        refs,
        lines,
        files
    }
);
fields!(
    WireGitCommitDiff,
    GitCommitDiff {
        oid,
        base,
        file,
        content
    }
);
fields!(
    WireGitWorktreeDiffRequest,
    GitWorktreeDiffRequest {
        workspace,
        repository,
        path,
        side,
        status_version,
        ignore_whitespace
    }
);
fields!(
    WireGitWorktreeDiff,
    GitWorktreeDiff {
        workspace,
        repository,
        path,
        side,
        status_version,
        ignore_whitespace,
        content
    }
);
fields!(
    WireGitSubmoduleStatus,
    GitSubmoduleStatus {
        commit_changed,
        tracked_changes,
        untracked_changes
    }
);
fields!(
    WireGitPathStatus,
    GitPathStatus {
        path,
        original_path,
        index,
        worktree,
        conflicted,
        submodule,
        index_lines,
        worktree_lines
    }
);
fields!(WireGitLineStats, GitLineStats { added, removed });
fields!(
    WireGitHead,
    GitHead {
        branch,
        oid,
        upstream,
        ahead,
        behind
    }
);
fields!(WireGitStatus, GitStatus { head, paths });
fields!(
    WireGitBranch,
    GitBranch {
        reference,
        oid,
        current,
        upstream,
        symbolic_target,
        remote
    }
);
fields!(
    WireGitWorktree,
    GitWorktree {
        path,
        head,
        branch,
        main,
        bare,
        detached,
        locked,
        prunable,
        exists
    }
);
fields!(
    WireGitRemote,
    GitRemote {
        name,
        fetch_urls,
        push_urls
    }
);
fields!(WireGitIdentity, GitIdentity { name, email });
fields!(
    WireGitInitRequest,
    GitInitRequest {
        initial_branch,
        identity
    }
);
fields!(
    WireGitProbe,
    GitProbe {
        tool,
        state,
        identity,
        default_branch
    }
);
fields!(
    WireGitMutationReceipt,
    GitMutationReceipt {
        service,
        workspace,
        repository,
        revision,
        created_worktree
    }
);

macro_rules! variants {
    ($wire:ident, $native:ident { $($unit:ident),* ; $($case:ident { $($field:ident),* }),* $(,)? }) => {
        impl TryFrom<&api::$native> for $wire { type Error = WireBackendError; fn try_from(v: &api::$native) -> Result<Self, Self::Error> { Ok(match v { $(api::$native::$unit => Self::$unit,)* $(api::$native::$case { $($field),* } => Self::$case { $($field: $field.wire()?),* },)* }) } }
        impl TryFrom<$wire> for api::$native { type Error = WireBackendError; fn try_from(v: $wire) -> Result<Self, Self::Error> { Ok(match v { $($wire::$unit => Self::$unit,)* $($wire::$case { $($field),* } => Self::$case { $($field: $field.native()?),* },)* }) } }
        conversion!(api::$native, $wire);
    };
}
variants!(WireGitChange, GitChange { Unchanged, Added, Modified, Deleted, Renamed, Copied, TypeChanged, Unmerged, Untracked; });
variants!(WireGitDiffSide, GitDiffSide { Staged, Unstaged, Untracked; });
variants!(WireGitWorktreeCheckout, GitWorktreeCheckout { ; ExistingBranch { name }, NewBranch { name, start_point }, Detached { start_point } });
variants!(WireGitMutation, GitMutation { ; Stage { paths }, Unstage { paths }, Commit { message }, SetIdentity { identity }, AddRemote { name, url }, CreateBranch { name, start_point }, SwitchBranch { name }, AddManagedWorktree { base }, AddWorktree { path, checkout }, MoveWorktree { path, destination }, RemoveWorktree { path }, LockWorktree { path, reason }, UnlockWorktree { path } });
variants!(WireGitUnusable, GitUnusable { BareRepository, Metadata; });
variants!(WireGitTool, GitTool { Missing; Available { version }, TooOld { version, requirement } });
impl TryFrom<&api::GitRepositoryState> for WireGitRepositoryState {
    type Error = WireBackendError;
    fn try_from(v: &api::GitRepositoryState) -> Result<Self, Self::Error> {
        Ok(match v {
            api::GitRepositoryState::Repository(repository) => Self::Repository {
                repository: repository.try_into()?,
            },
            api::GitRepositoryState::Absent { root } => Self::Absent { root: root.wire()? },
            api::GitRepositoryState::Unusable { root, reason } => Self::Unusable {
                root: root.wire()?,
                reason: reason.wire()?,
            },
        })
    }
}
impl TryFrom<WireGitRepositoryState> for api::GitRepositoryState {
    type Error = WireBackendError;
    fn try_from(v: WireGitRepositoryState) -> Result<Self, Self::Error> {
        Ok(match v {
            WireGitRepositoryState::Repository { repository } => {
                Self::Repository(repository.try_into()?)
            }
            WireGitRepositoryState::Absent { root } => Self::Absent {
                root: root.to_path_buf(),
            },
            WireGitRepositoryState::Unusable { root, reason } => Self::Unusable {
                root: root.to_path_buf(),
                reason: reason.native()?,
            },
        })
    }
}
conversion!(api::GitRepositoryState, WireGitRepositoryState);
impl TryFrom<&api::GitDiffContent> for WireGitDiffContent {
    type Error = WireBackendError;
    fn try_from(v: &api::GitDiffContent) -> Result<Self, Self::Error> {
        Ok(match v {
            api::GitDiffContent::Text(s) => Self::Text(s.clone()),
            api::GitDiffContent::Sides {
                before,
                after,
                patch,
            } => Self::Sides {
                before: before.clone(),
                after: after.clone(),
                patch: patch.clone(),
            },
            api::GitDiffContent::Binary {
                before_bytes,
                after_bytes,
            } => Self::Binary {
                before_bytes: *before_bytes,
                after_bytes: *after_bytes,
            },
            api::GitDiffContent::TooLarge {
                actual_bytes,
                limit,
            } => Self::TooLarge {
                actual_bytes: *actual_bytes,
                limit: *limit,
            },
            api::GitDiffContent::UnsupportedEncoding => Self::UnsupportedEncoding,
            api::GitDiffContent::Submodule => Self::Submodule,
            api::GitDiffContent::MetadataOnly => Self::MetadataOnly,
            api::GitDiffContent::Conflict => Self::Conflict,
            api::GitDiffContent::Unsupported => Self::Unsupported,
        })
    }
}
impl TryFrom<WireGitDiffContent> for api::GitDiffContent {
    type Error = WireBackendError;
    fn try_from(v: WireGitDiffContent) -> Result<Self, Self::Error> {
        Ok(match v {
            WireGitDiffContent::Text(s) => Self::Text(s),
            WireGitDiffContent::Sides {
                before,
                after,
                patch,
            } => Self::Sides {
                before,
                after,
                patch,
            },
            WireGitDiffContent::Binary {
                before_bytes,
                after_bytes,
            } => Self::Binary {
                before_bytes,
                after_bytes,
            },
            WireGitDiffContent::TooLarge {
                actual_bytes,
                limit,
            } => Self::TooLarge {
                actual_bytes,
                limit,
            },
            WireGitDiffContent::UnsupportedEncoding => Self::UnsupportedEncoding,
            WireGitDiffContent::Submodule => Self::Submodule,
            WireGitDiffContent::MetadataOnly => Self::MetadataOnly,
            WireGitDiffContent::Conflict => Self::Conflict,
            WireGitDiffContent::Unsupported => Self::Unsupported,
        })
    }
}
conversion!(api::GitDiffContent, WireGitDiffContent);
impl<T: Encode<W>, W> TryFrom<&api::GitObservation<T>> for WireGitObservation<W> {
    type Error = WireBackendError;
    fn try_from(v: &api::GitObservation<T>) -> Result<Self, Self::Error> {
        let observed_unix_ms = u64::try_from(
            v.observed_at
                .duration_since(UNIX_EPOCH)
                .map_err(|_| WireBackendError::invalid("Git observation precedes Unix epoch"))?
                .as_millis(),
        )
        .map_err(|_| WireBackendError::invalid("Git observation clock overflow"))?;
        Ok(Self {
            service: (&v.service).into(),
            workspace: (&v.workspace).into(),
            repository: (&v.repository).try_into()?,
            revision: v.revision,
            observed_unix_ms,
            value: v.value.wire()?,
        })
    }
}
impl<W: Decode<T>, T> TryFrom<WireGitObservation<W>> for api::GitObservation<T> {
    type Error = WireBackendError;
    fn try_from(v: WireGitObservation<W>) -> Result<Self, Self::Error> {
        let observed_at: SystemTime = UNIX_EPOCH
            .checked_add(Duration::from_millis(v.observed_unix_ms))
            .ok_or_else(|| WireBackendError::invalid("Git observation clock overflow"))?;
        Ok(Self {
            service: v.service.to_api()?,
            workspace: v.workspace.to_api()?,
            repository: v.repository.try_into()?,
            revision: v.revision,
            observed_at,
            value: v.value.native()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_round_trips_without_requiring_a_new_wire_schema() {
        let old_job: WireGitJob =
            serde_json::from_value(serde_json::json!({"schema": 28, "job": 7})).unwrap();
        assert!(!old_job.graph);
        let filter = api::GitGraphFilter {
            branch: Some("refs/remotes/origin/main".into()),
            search: Some("[literal]".into()),
            first_parent: true,
            ..Default::default()
        };
        let native = api::GitGraphQuery {
            limit: 100,
            topology: false,
            filter: filter.clone(),
            cursor: Some(api::GitGraphCursor {
                filter,
                tips: vec!["a".repeat(40)],
                offset: 200,
            }),
        };
        let wire = WireGitRequest {
            schema: old_job.schema,
            job: old_job.job,
            operation: WireGitOperation::Graph {
                query: (&native).try_into().unwrap(),
            },
        };
        let decoded: WireGitRequest =
            serde_json::from_value(serde_json::to_value(wire).unwrap()).unwrap();
        let WireGitOperation::Graph { query } = decoded.operation else {
            panic!("wrong Git operation")
        };
        assert_eq!(api::GitGraphQuery::try_from(query).unwrap(), native);
    }

    fn probe() -> api::GitProbe {
        api::GitProbe {
            tool: api::GitTool::Available {
                version: "2.56.1".into(),
            },
            state: Some(api::GitRepositoryState::Absent {
                root: "/tmp/project".into(),
            }),
            identity: Some(api::GitIdentity {
                name: "Octarium".into(),
                email: "octarium@example.invalid".into(),
            }),
            default_branch: "main".into(),
        }
    }

    /// Presence crosses the protocol as a value in every state, so a host never
    /// has to reconstruct guidance from an error string.
    #[test]
    fn probe_round_trips_every_presence_state() {
        let cases = [
            probe(),
            api::GitProbe {
                state: Some(api::GitRepositoryState::Unusable {
                    root: "/tmp/bare".into(),
                    reason: api::GitUnusable::BareRepository,
                }),
                ..probe()
            },
            api::GitProbe {
                tool: api::GitTool::Missing,
                state: None,
                identity: None,
                default_branch: "main".into(),
            },
            api::GitProbe {
                tool: api::GitTool::TooOld {
                    version: "2.20.1".into(),
                    requirement: "Git 2.45 or newer".into(),
                },
                state: None,
                identity: None,
                default_branch: "main".into(),
            },
        ];
        for native in cases {
            let wire: WireGitProbe = (&native).try_into().unwrap();
            let encoded = serde_json::to_value(&wire).unwrap();
            let decoded: WireGitProbe = serde_json::from_value(encoded).unwrap();
            let round: api::GitProbe = decoded.try_into().unwrap();
            assert_eq!(round, native);
        }
    }

    #[test]
    fn overview_absence_survives_enumeration() {
        let native = octarium_api::observe::resources::GitOverview::Absent {
            root: "/tmp/project".into(),
        };
        let wire: crate::observe::WireGitOverview = (&native).try_into().unwrap();
        let encoded = serde_json::to_value(&wire).unwrap();
        let decoded: crate::observe::WireGitOverview = serde_json::from_value(encoded).unwrap();
        let round: octarium_api::observe::resources::GitOverview = decoded.try_into().unwrap();
        assert_eq!(round, native);
        assert!(round.repository().is_none());
        assert_eq!(round.root(), Some(std::path::Path::new("/tmp/project")));
    }
    #[test]
    fn worktree_diff_round_trips_and_old_jobs_do_not_claim_the_capability() {
        let old_job: WireGitJob =
            serde_json::from_value(serde_json::json!({"schema": 28, "job": 7})).unwrap();
        assert!(!old_job.worktree_diff);
        assert!(!old_job.graph_filters);
        let old_filter: WireGitGraphFilter = serde_json::from_value(
            serde_json::json!({"branch": null, "search": null, "first_parent": false}),
        )
        .unwrap();
        assert!(!old_filter.has_structured_filters());
        let old_page: WireGitGraphPage = serde_json::from_value(
            serde_json::json!({"branches": [], "commits": [], "next": null}),
        )
        .unwrap();
        assert!(old_page.tags.is_empty() && old_page.authors.is_empty());
        let workspace = octarium_api::WorkspaceKey {
            backend: octarium_api::BackendId::parse("tests").unwrap(),
            workspace: octarium_domain::workspace::WorkspaceId::new(),
        };
        let repository = api::GitRepository {
            common_directory: "/repo/.git".into(),
            git_directory: "/repo/.git".into(),
            worktree_root: "/repo".into(),
            workspace_root: "/repo".into(),
        };
        let request = api::GitWorktreeDiffRequest {
            workspace: workspace.clone(),
            repository: repository.clone(),
            path: api::GitPath::new(b"src/lib.rs".to_vec()).unwrap(),
            side: api::GitDiffSide::Unstaged,
            status_version: 0xfeed_beef,
            ignore_whitespace: true,
        };
        let wire: WireGitWorktreeDiffRequest = (&request).try_into().unwrap();
        let value = serde_json::to_value(&wire).unwrap();
        let decoded: WireGitWorktreeDiffRequest = serde_json::from_value(value).unwrap();
        assert_eq!(
            api::GitWorktreeDiffRequest::try_from(decoded).unwrap(),
            request
        );
        let operation = WireGitOperation::WorktreeDiff { request: wire };
        let json = serde_json::to_value(&operation).unwrap();
        assert_eq!(json["kind"], "worktree_diff");
        let decoded: WireGitOperation = serde_json::from_value(json).unwrap();
        assert!(matches!(decoded, WireGitOperation::WorktreeDiff { .. }));
        let result = api::GitWorktreeDiff {
            workspace,
            repository,
            path: api::GitPath::new(b"src/lib.rs".to_vec()).unwrap(),
            side: api::GitDiffSide::Staged,
            status_version: 7,
            ignore_whitespace: false,
            content: api::GitDiffContent::Conflict,
        };
        let wire: WireGitWorktreeDiff = (&result).try_into().unwrap();
        let value = serde_json::to_value(&wire).unwrap();
        assert_eq!(value["content"]["kind"], "conflict");
        let decoded: WireGitWorktreeDiff = serde_json::from_value(value).unwrap();
        assert_eq!(api::GitWorktreeDiff::try_from(decoded).unwrap(), result);
    }

    #[test]
    fn summaries_request_and_reply_round_trip_strictly() {
        let workspace = WireWorkspaceKey::from(&octarium_api::WorkspaceKey {
            backend: octarium_api::BackendId::parse("tests").unwrap(),
            workspace: octarium_domain::workspace::WorkspaceId::new(),
        });
        let request = WireGitSummariesRequest {
            schema: crate::WIRE_SCHEMA_VERSION,
            workspaces: vec![workspace.clone()],
        };
        let encoded = serde_json::to_value(&request).unwrap();
        let decoded: WireGitSummariesRequest = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, request);

        let reply = WireGitSummariesReply {
            schema: crate::WIRE_SCHEMA_VERSION,
            summaries: vec![WireGitSummaryEntry {
                workspace,
                root: WirePath::from_path(std::path::Path::new("/repo")).unwrap(),
                branch: Some("main".into()),
                worktree: WirePath::from_path(std::path::Path::new("/repo")).unwrap(),
                linked_worktree: false,
            }],
        };
        let encoded = serde_json::to_value(&reply).unwrap();
        let decoded: WireGitSummariesReply = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, reply);
    }
}
