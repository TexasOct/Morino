//! Serializable DTO types shared between `morino-ui-git/native` and TSX.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SnapshotOptions {
    pub locale: Option<String>,
    #[serde(default)]
    pub inspector_flat: bool,
    #[serde(default)]
    pub worktree_flat: bool,
    #[serde(default)]
    pub inspector_query: Option<String>,
    #[serde(default)]
    pub expand_commit_patch: bool,
    #[serde(default)]
    pub expand_worktree_patch: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActionResultDto {
    pub ok: bool,
    pub error: Option<String>,
    pub request_kind: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OpenTileResultDto {
    pub ok: bool,
    pub filter_cleared: bool,
    pub resource_key: Option<String>,
    pub error_key: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LineStatsDto {
    pub added: u64,
    pub removed: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChangeRowDto {
    pub key: String,
    pub name: String,
    pub depth: usize,
    pub directory: bool,
    pub expanded: bool,
    pub change: Option<String>,
    pub status_code: Option<String>,
    pub file_index: Option<usize>,
    pub lines: Option<LineStatsDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatusGroupDto {
    pub id: String,
    pub title_key: String,
    pub count: usize,
    pub rows: Vec<ChangeRowDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatusCountsDto {
    pub total: usize,
    pub staged: usize,
    pub unstaged: usize,
    pub conflicts: usize,
    pub has_dual_side: bool,
    pub total_lines: Option<LineStatsDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HeadDto {
    pub branch: Option<String>,
    pub oid: Option<String>,
    pub short_oid: Option<String>,
    pub upstream: Option<String>,
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
    pub clean: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SummaryDto {
    pub branch: Option<String>,
    pub worktree: String,
    pub linked_worktree: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScopeDto {
    pub workspace_key: String,
    pub request: u64,
    pub incarnation: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum PresenceDto {
    Unknown,
    Repository,
    Absent,
    Unusable {
        reason: String,
    },
    ToolMissing,
    ToolTooOld {
        version: String,
        requirement: String,
    },
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IdentityDto {
    pub name: String,
    pub email: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetupDto {
    pub default_branch: String,
    pub identity: Option<IdentityDto>,
    pub initialized: bool,
    pub busy: Option<String>,
    pub refusal: Option<String>,
    pub dismissed_worktree: bool,
    pub dismissed_remote: bool,
    pub worktree_root: Option<String>,
    pub linked_worktree_path: Option<String>,
    pub commit_paths_count: usize,
    pub has_linked_worktree: bool,
    pub has_remotes: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommitDto {
    pub oid: String,
    pub short_oid: String,
    pub parents: Vec<String>,
    pub author: String,
    pub committed_at: i64,
    pub relative_time: String,
    pub subject: String,
    pub is_head: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LogDto {
    pub offset: usize,
    pub has_older: bool,
    pub commits: Vec<CommitDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServiceIdDto {
    pub backend: String,
    pub epoch: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RepositoryDto {
    pub common_directory: String,
    pub git_directory: String,
    pub worktree_root: String,
    pub workspace_root: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommitTargetDto {
    pub service: ServiceIdDto,
    pub workspace_key: String,
    pub repository: RepositoryDto,
    pub commit: RawCommitDto,
    pub range_base: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawCommitDto {
    pub oid: String,
    pub parents: Vec<String>,
    pub author: String,
    pub committed_at: i64,
    pub subject: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommitFileDto {
    pub path: String,
    pub path_bytes: Vec<u8>,
    pub original_path: Option<String>,
    pub original_path_bytes: Option<Vec<u8>>,
    pub change: String,
    pub status_code: String,
    pub old_mode: String,
    pub new_mode: String,
    pub old_oid: String,
    pub new_oid: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GraphFilterDto {
    pub branch: Option<String>,
    pub search: Option<String>,
    #[serde(default)]
    pub first_parent: bool,
    pub author: Option<IdentityDto>,
    pub path: Option<String>,
    pub path_bytes: Option<Vec<u8>>,
    #[serde(default)]
    pub path_directory: bool,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub tag: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GraphCursorDto {
    pub filter: GraphFilterDto,
    pub tips: Vec<String>,
    pub offset: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BranchDto {
    pub reference: String,
    pub name: String,
    pub oid: String,
    pub current: bool,
    pub upstream: Option<String>,
    pub remote: bool,
    pub remote_group: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TagDto {
    pub reference: String,
    pub name: String,
    pub target: Option<String>,
    pub annotated: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LaneEdgeDto {
    pub lane: usize,
    pub color: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LaneRowDto {
    pub lane: usize,
    pub color: usize,
    pub incoming: bool,
    pub rails: Vec<LaneEdgeDto>,
    pub parents: Vec<LaneEdgeDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RefPillDto {
    pub kind: String,
    pub label: String,
    pub full_ref: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GraphRowDto {
    pub commit: CommitDto,
    pub lane: LaneRowDto,
    pub refs: Vec<RefPillDto>,
    pub target: CommitTargetDto,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GraphDto {
    pub available: bool,
    pub branches: Vec<BranchDto>,
    pub tags: Vec<TagDto>,
    pub authors: Vec<IdentityDto>,
    pub has_next: bool,
    pub next_cursor: Option<GraphCursorDto>,
    pub filter: Option<GraphFilterDto>,
    pub error: Option<String>,
    pub rows: Vec<GraphRowDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommitChangesDto {
    pub subject: String,
    pub body: String,
    pub author: String,
    pub author_email: String,
    pub relative_time: String,
    pub short_oid: String,
    pub full_oid: String,
    pub base: Option<String>,
    pub parents: Vec<CommitTargetDto>,
    pub refs: Vec<RefPillDto>,
    pub totals: Option<LineStatsDto>,
    pub files: Vec<CommitFileDto>,
    pub file_lines: Vec<Option<LineStatsDto>>,
    pub file_rows: Vec<ChangeRowDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SelectedCommitDto {
    pub target: Option<CommitTargetDto>,
    pub valid_authority: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub changes: Option<CommitChangesDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InlineRangeDto {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PatchRowDto {
    pub old: Option<u64>,
    pub new: Option<u64>,
    pub kind: String,
    pub text: String,
    pub inline: Vec<InlineRangeDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PatchDto {
    pub rows: Vec<PatchRowDto>,
    pub limited: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum DiffContentDto {
    Text {
        patch: String,
        parsed: PatchDto,
        lines: LineStatsDto,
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

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommitDiffDto {
    pub matches_selection: bool,
    pub file: Option<CommitFileDto>,
    pub comparison_label: String,
    pub ignore_whitespace: bool,
    pub content: Option<DiffContentDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorktreeFileDto {
    pub workspace_key: String,
    pub repository: RepositoryDto,
    pub path: String,
    pub path_bytes: Vec<u8>,
    pub side: String,
    pub status_version: String,
    pub change: Option<String>,
    pub lines: Option<LineStatsDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorktreeDiffDto {
    pub matches_selection: bool,
    pub path: Option<String>,
    pub path_bytes: Vec<u8>,
    pub side: Option<String>,
    pub status_version: String,
    pub ignore_whitespace: bool,
    pub content: Option<DiffContentDto>,
    pub ordered_files: Vec<WorktreeFileDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TopologyWorktreeDto {
    pub path: String,
    pub branch: Option<String>,
    pub main: bool,
    pub bare: bool,
    pub detached: bool,
    pub exists: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TopologyNodeDto {
    pub branch: BranchDto,
    pub depth: usize,
    pub parent: Option<String>,
    pub children: Vec<String>,
    pub status: String,
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
    pub tip: CommitDto,
    pub tip_target: CommitTargetDto,
    pub base: Option<CommitDto>,
    pub base_target: Option<CommitTargetDto>,
    pub compare_target: Option<CommitTargetDto>,
    pub commits: Vec<CommitDto>,
    pub worktrees: Vec<TopologyWorktreeDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TimelineDto {
    pub branch: Option<String>,
    pub commits: Vec<CommitDto>,
    pub targets: Vec<CommitTargetDto>,
    pub has_next: bool,
    pub next_cursor: Option<GraphCursorDto>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TopologyDto {
    pub available: bool,
    pub limited: bool,
    pub baseline: Option<String>,
    pub error: Option<String>,
    pub nodes: Vec<TopologyNodeDto>,
    pub worktrees: Vec<TopologyWorktreeDto>,
    pub timeline: TimelineDto,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HistoryFileSelectionDto {
    pub target: CommitTargetDto,
    pub file: CommitFileDto,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PaneStateDto {
    pub view: String,
    pub selected: Option<CommitTargetDto>,
    pub topology_branch: Option<String>,
    pub graph_filter: GraphFilterDto,
    pub topology_rail_ratio: Option<f32>,
    pub history_file: Option<HistoryFileSelectionDto>,
    pub worktree_file: Option<WorktreeFileDto>,
    pub preview_open: bool,
    pub worktree_closed: bool,
    pub preview_maximized: bool,
    pub diff_split: bool,
    pub diff_wrap: bool,
    pub ignore_whitespace: bool,
    pub diff_height: Option<f32>,
    pub folded_paths: Vec<String>,
    pub branch_rail_collapsed: bool,
    pub inspector_open: bool,
    pub inspector_collapsed: bool,
    pub branch_rail_width: Option<f32>,
    pub inspector_width: Option<f32>,
    pub details_height: Option<f32>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GitSnapshotDto {
    pub available: bool,
    pub scope: Option<ScopeDto>,
    pub generation: u64,
    pub loading: bool,
    pub error: Option<String>,
    pub presence: PresenceDto,
    pub diagnostic: Option<String>,
    pub displayed_repository: bool,
    pub repository: Option<RepositoryDto>,
    pub unborn: bool,
    pub overview_pending: bool,
    pub setup_step: Option<String>,
    pub setup: SetupDto,
    pub head: Option<HeadDto>,
    pub summary: Option<SummaryDto>,
    pub status_version: String,
    pub status_counts: StatusCountsDto,
    pub status_groups: Vec<StatusGroupDto>,
    pub log: LogDto,
    pub graph: GraphDto,
    pub selected_commit: SelectedCommitDto,
    pub commit_diff: CommitDiffDto,
    pub worktree_diff: WorktreeDiffDto,
    pub topology: TopologyDto,
    pub pane: PaneStateDto,
}

impl GitSnapshotDto {
    pub(crate) fn unavailable() -> Self {
        Self {
            available: false,
            scope: None,
            generation: 0,
            loading: false,
            error: None,
            presence: PresenceDto::Unknown,
            diagnostic: None,
            displayed_repository: false,
            repository: None,
            unborn: false,
            overview_pending: false,
            setup_step: None,
            setup: SetupDto {
                default_branch: "main".to_owned(),
                identity: None,
                initialized: false,
                busy: None,
                refusal: None,
                dismissed_worktree: false,
                dismissed_remote: false,
                worktree_root: None,
                linked_worktree_path: None,
                commit_paths_count: 0,
                has_linked_worktree: false,
                has_remotes: false,
            },
            head: None,
            summary: None,
            status_version: "0".to_owned(),
            status_counts: StatusCountsDto {
                total: 0,
                staged: 0,
                unstaged: 0,
                conflicts: 0,
                has_dual_side: false,
                total_lines: None,
            },
            status_groups: Vec::new(),
            log: LogDto {
                offset: 0,
                has_older: false,
                commits: Vec::new(),
            },
            graph: GraphDto {
                available: false,
                branches: Vec::new(),
                tags: Vec::new(),
                authors: Vec::new(),
                has_next: false,
                next_cursor: None,
                filter: None,
                error: None,
                rows: Vec::new(),
            },
            selected_commit: SelectedCommitDto {
                target: None,
                valid_authority: false,
                loading: false,
                error: None,
                changes: None,
            },
            commit_diff: CommitDiffDto {
                matches_selection: false,
                file: None,
                comparison_label: String::new(),
                ignore_whitespace: false,
                content: None,
            },
            worktree_diff: WorktreeDiffDto {
                matches_selection: false,
                path: None,
                path_bytes: Vec::new(),
                side: None,
                status_version: "0".to_owned(),
                ignore_whitespace: false,
                content: None,
                ordered_files: Vec::new(),
            },
            topology: TopologyDto {
                available: false,
                limited: false,
                baseline: None,
                error: None,
                nodes: Vec::new(),
                worktrees: Vec::new(),
                timeline: TimelineDto {
                    branch: None,
                    commits: Vec::new(),
                    targets: Vec::new(),
                    has_next: false,
                    next_cursor: None,
                    error: None,
                },
            },
            pane: PaneStateDto {
                view: "graph".to_owned(),
                selected: None,
                topology_branch: None,
                graph_filter: GraphFilterDto {
                    branch: None,
                    search: None,
                    first_parent: false,
                    author: None,
                    path: None,
                    path_bytes: None,
                    path_directory: false,
                    since: None,
                    until: None,
                    tag: None,
                },
                topology_rail_ratio: None,
                history_file: None,
                worktree_file: None,
                preview_open: false,
                worktree_closed: false,
                preview_maximized: false,
                diff_split: false,
                diff_wrap: false,
                ignore_whitespace: false,
                diff_height: None,
                folded_paths: Vec::new(),
                branch_rail_collapsed: false,
                inspector_open: false,
                inspector_collapsed: false,
                branch_rail_width: None,
                inspector_width: None,
                details_height: None,
            },
        }
    }
}
