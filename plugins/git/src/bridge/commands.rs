//! Action decoding, pane-state updates, and navigation admission for `MorinoGit`.

use std::path::PathBuf;

use morino_api::{
    BackendId, ServiceId, WorkspaceKey,
    git::{
        GitChange, GitCommit, GitCommitFile, GitCommitTarget, GitDiffSide, GitGraphCursor,
        GitGraphFilter, GitGraphQuery, GitIdentity, GitInitRequest, GitMutation, GitPath,
        GitRepository, GitWorktreeCheckout, GitWorktreeDiffRequest,
    },
};
use morino_ui_surface::plugin::{RequestKind, ResourceKey};
use serde::Deserialize;

use super::{
    parse_workspace_key,
    types::{
        ActionResultDto, CommitFileDto, CommitTargetDto, GraphCursorDto, GraphFilterDto,
        IdentityDto, OpenTileResultDto, RepositoryDto, WorktreeFileDto,
    },
};
use crate::{
    pane::{GitChangeSide, GitHistoryFile, GitPaneView, GitWorktreeFile},
    reader::{GitAction, GitIntent, GitLogPage, LOG_PAGE},
    setup::{SetupStep, commit_paths},
    surface::{GitBindingHandle, GitState, admit_pane_navigation},
};

#[derive(Debug, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum ActionDto {
    Observe,
    Probe,
    LogLatest {
        count: Option<usize>,
    },
    LogOlder {
        skip: usize,
        count: Option<usize>,
    },
    LogNewer {
        skip: usize,
        count: Option<usize>,
    },
    Graph {
        filter: GraphFilterDto,
        cursor: Option<GraphCursorDto>,
        #[serde(default)]
        topology: bool,
        limit: Option<u32>,
    },
    Timeline {
        filter: GraphFilterDto,
        cursor: Option<GraphCursorDto>,
        limit: Option<u32>,
    },
    Changes {
        target: CommitTargetDto,
    },
    Diff {
        target: CommitTargetDto,
        file: CommitFileDto,
        #[serde(default)]
        ignore_whitespace: bool,
    },
    WorktreeDiff {
        path_bytes: Vec<u8>,
        side: String,
        status_version: String,
        #[serde(default)]
        ignore_whitespace: bool,
    },
    Init {
        initial_branch: String,
        identity: Option<IdentityDto>,
    },
    SetIdentity {
        name: String,
        email: String,
    },
    FirstCommit {
        message: String,
    },
    AddWorktree {
        path: String,
        branch: String,
    },
    AddRemote {
        name: String,
        url: String,
    },
    DismissSetup {
        step: String,
    },
    ReportSetupRefusal {
        message: String,
    },
}

fn parse_change(raw: &str) -> GitChange {
    match raw {
        "added" => GitChange::Added,
        "deleted" => GitChange::Deleted,
        "renamed" => GitChange::Renamed,
        "copied" => GitChange::Copied,
        "typeChanged" => GitChange::TypeChanged,
        "unmerged" => GitChange::Unmerged,
        "untracked" => GitChange::Untracked,
        "modified" => GitChange::Modified,
        _ => GitChange::Unchanged,
    }
}

fn parse_side(raw: &str) -> GitChangeSide {
    match raw {
        "staged" => GitChangeSide::Staged,
        "untracked" => GitChangeSide::Untracked,
        _ => GitChangeSide::Unstaged,
    }
}

fn parse_diff_side(raw: &str) -> GitDiffSide {
    match raw {
        "staged" => GitDiffSide::Staged,
        "untracked" => GitDiffSide::Untracked,
        _ => GitDiffSide::Unstaged,
    }
}

fn parse_view(raw: &str) -> Option<GitPaneView> {
    match raw {
        "graph" => Some(GitPaneView::Graph),
        "worktree" => Some(GitPaneView::Worktree),
        "topology" => Some(GitPaneView::Topology),
        _ => None,
    }
}

fn parse_step(raw: &str) -> Option<SetupStep> {
    match raw {
        "tool" => Some(SetupStep::Tool),
        "init" => Some(SetupStep::Init),
        "identity" => Some(SetupStep::Identity),
        "firstCommit" => Some(SetupStep::FirstCommit),
        "worktree" => Some(SetupStep::Worktree),
        "remote" => Some(SetupStep::Remote),
        _ => None,
    }
}

fn to_repo(dto: &RepositoryDto) -> GitRepository {
    GitRepository {
        common_directory: PathBuf::from(&dto.common_directory),
        git_directory: PathBuf::from(&dto.git_directory),
        worktree_root: PathBuf::from(&dto.worktree_root),
        workspace_root: PathBuf::from(&dto.workspace_root),
    }
}

fn to_target(dto: &CommitTargetDto) -> Result<GitCommitTarget, String> {
    let backend =
        BackendId::parse(&dto.service.backend).map_err(|_| "Invalid backend id".to_owned())?;
    let workspace: WorkspaceKey =
        serde_json::from_str(&dto.workspace_key).map_err(|e| e.to_string())?;
    let epoch = dto
        .service
        .epoch
        .parse::<u128>()
        .map_err(|_| "Invalid service epoch".to_owned())?;
    Ok(GitCommitTarget {
        service: ServiceId { backend, epoch },
        workspace,
        repository: to_repo(&dto.repository),
        commit: GitCommit {
            oid: dto.commit.oid.clone(),
            parents: dto.commit.parents.clone(),
            author: dto.commit.author.clone(),
            committed_at: dto.commit.committed_at,
            subject: dto.commit.subject.clone(),
        },
        range_base: dto.range_base.clone(),
    })
}

fn to_file(dto: &CommitFileDto) -> Result<GitCommitFile, String> {
    let bytes = if !dto.path_bytes.is_empty() {
        dto.path_bytes.clone()
    } else {
        dto.path.as_bytes().to_vec()
    };
    let path = GitPath::new(bytes).map_err(str::to_owned)?;
    let original_path = match (&dto.original_path_bytes, &dto.original_path) {
        (Some(bytes), _) if !bytes.is_empty() => {
            Some(GitPath::new(bytes.clone()).map_err(str::to_owned)?)
        }
        (_, Some(text)) if !text.is_empty() => {
            Some(GitPath::new(text.as_bytes().to_vec()).map_err(str::to_owned)?)
        }
        _ => None,
    };
    Ok(GitCommitFile {
        path,
        original_path,
        change: parse_change(&dto.change),
        old_mode: dto.old_mode.clone(),
        new_mode: dto.new_mode.clone(),
        old_oid: dto.old_oid.clone(),
        new_oid: dto.new_oid.clone(),
    })
}

fn to_filter(dto: &GraphFilterDto) -> Result<GitGraphFilter, String> {
    let path = match (&dto.path_bytes, &dto.path) {
        (Some(bytes), _) if !bytes.is_empty() => {
            Some(GitPath::new(bytes.clone()).map_err(str::to_owned)?)
        }
        (_, Some(text)) if !text.trim().is_empty() => {
            let trimmed = text.trim().trim_end_matches('/');
            if trimmed.is_empty() {
                None
            } else {
                Some(GitPath::new(trimmed.as_bytes().to_vec()).map_err(str::to_owned)?)
            }
        }
        _ => None,
    };
    Ok(GitGraphFilter {
        branch: dto.branch.clone().filter(|b| !b.is_empty()),
        search: dto.search.clone().filter(|s| !s.is_empty()),
        first_parent: dto.first_parent,
        author: dto.author.as_ref().map(|a| GitIdentity {
            name: a.name.clone(),
            email: a.email.clone(),
        }),
        path,
        path_directory: dto.path_directory,
        since: dto.since,
        until: dto.until,
        tag: dto.tag.clone().filter(|t| !t.is_empty()),
    })
}

fn to_cursor(dto: &GraphCursorDto) -> Result<GitGraphCursor, String> {
    Ok(GitGraphCursor {
        filter: to_filter(&dto.filter)?,
        tips: dto.tips.clone(),
        offset: dto.offset,
    })
}

fn request_kind_str(kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::BackgroundRead => "background",
        RequestKind::InteractiveRead => "interactive",
        RequestKind::Mutation => "mutation",
    }
}

pub(crate) fn submit_action(
    binding: &GitBindingHandle,
    workspace_key: Option<&str>,
    action_json: &str,
) -> ActionResultDto {
    let dto: ActionDto = match serde_json::from_str(action_json) {
        Ok(dto) => dto,
        Err(error) => {
            return ActionResultDto {
                ok: false,
                error: Some(format!("Invalid Git action payload: {error}")),
                request_kind: "background".to_owned(),
            };
        }
    };
    let view = binding.state.view();
    let Some(scope) = view.scope.clone() else {
        return ActionResultDto {
            ok: false,
            error: Some("Git scope unavailable".to_owned()),
            request_kind: "background".to_owned(),
        };
    };
    if let Some(requested) = parse_workspace_key(workspace_key)
        && requested != scope.workspace
    {
        return ActionResultDto {
            ok: false,
            error: Some("Git workspace scope changed".to_owned()),
            request_kind: "background".to_owned(),
        };
    }

    let action_res: Result<GitAction, String> = match dto {
        ActionDto::Observe => Ok(GitAction::Observe),
        ActionDto::Probe => Ok(GitAction::Probe),
        ActionDto::LogLatest { count } => Ok(GitAction::Log(GitLogPage::Latest(
            count.unwrap_or(LOG_PAGE),
        ))),
        ActionDto::LogOlder { skip, count } => Ok(GitAction::Log(GitLogPage::Older {
            skip,
            count: count.unwrap_or(LOG_PAGE),
        })),
        ActionDto::LogNewer { skip, count } => Ok(GitAction::Log(GitLogPage::Newer {
            skip,
            count: count.unwrap_or(LOG_PAGE),
        })),
        ActionDto::Graph {
            filter,
            cursor,
            topology,
            limit,
        } => (|| {
            Ok(GitAction::Graph(GitGraphQuery {
                filter: to_filter(&filter)?,
                cursor: cursor.as_ref().map(to_cursor).transpose()?,
                topology,
                limit: limit.unwrap_or(100),
            }))
        })(),
        ActionDto::Timeline {
            filter,
            cursor,
            limit,
        } => (|| {
            Ok(GitAction::Timeline(GitGraphQuery {
                filter: to_filter(&filter)?,
                cursor: cursor.as_ref().map(to_cursor).transpose()?,
                topology: false,
                limit: limit.unwrap_or(50),
            }))
        })(),
        ActionDto::Changes { target } => to_target(&target).map(GitAction::Changes),
        ActionDto::Diff {
            target,
            file,
            ignore_whitespace,
        } => (|| {
            Ok(GitAction::Diff(
                to_target(&target)?,
                to_file(&file)?,
                ignore_whitespace,
            ))
        })(),
        ActionDto::WorktreeDiff {
            path_bytes,
            side,
            status_version,
            ignore_whitespace,
        } => (|| {
            let Some(repository) = view.observed_repository().cloned() else {
                return Err("Git repository unavailable".to_owned());
            };
            let path = GitPath::new(path_bytes).map_err(str::to_owned)?;
            let status_version = status_version
                .parse::<u64>()
                .map_err(|_| "Invalid status version".to_owned())?;
            Ok(GitAction::WorktreeDiff(GitWorktreeDiffRequest {
                workspace: scope.workspace.clone(),
                repository,
                path,
                side: parse_diff_side(&side),
                status_version,
                ignore_whitespace,
            }))
        })(),
        ActionDto::Init {
            initial_branch,
            identity,
        } => Ok(GitAction::Init(GitInitRequest {
            initial_branch: {
                let b = initial_branch.trim();
                if b.is_empty() {
                    "main".to_owned()
                } else {
                    b.to_owned()
                }
            },
            identity: identity.and_then(|id| {
                let name = id.name.trim();
                let email = id.email.trim();
                (!name.is_empty() && !email.is_empty()).then(|| GitIdentity {
                    name: name.to_owned(),
                    email: email.to_owned(),
                })
            }),
        })),
        ActionDto::SetIdentity { name, email } => Ok(GitAction::Mutate(GitMutation::SetIdentity {
            identity: GitIdentity {
                name: name.trim().to_owned(),
                email: email.trim().to_owned(),
            },
        })),
        ActionDto::FirstCommit { message } => {
            let paths = view
                .displayed_status()
                .map(commit_paths)
                .unwrap_or_default();
            let trimmed = message.trim();
            Ok(GitAction::FirstCommit {
                paths,
                message: if trimmed.is_empty() {
                    "Initial commit".to_owned()
                } else {
                    trimmed.to_owned()
                },
            })
        }
        ActionDto::AddWorktree { path, branch } => {
            Ok(GitAction::Mutate(GitMutation::AddWorktree {
                path: PathBuf::from(path.trim()),
                checkout: GitWorktreeCheckout::NewBranch {
                    name: branch.trim().to_owned(),
                    start_point: None,
                },
            }))
        }
        ActionDto::AddRemote { name, url } => {
            let name = name.trim();
            Ok(GitAction::Mutate(GitMutation::AddRemote {
                name: if name.is_empty() {
                    "origin".to_owned()
                } else {
                    name.to_owned()
                },
                url: url.trim().to_owned(),
            }))
        }
        ActionDto::DismissSetup { step } => parse_step(&step)
            .map(GitAction::DismissSetup)
            .ok_or_else(|| format!("Unknown setup step: {step}")),
        ActionDto::ReportSetupRefusal { message } => Ok(GitAction::ReportSetupRefusal(message)),
    };

    let action = match action_res {
        Ok(action) => action,
        Err(error) => {
            return ActionResultDto {
                ok: false,
                error: Some(error),
                request_kind: "interactive".to_owned(),
            };
        }
    };
    let kind = request_kind_str(action.request_kind()).to_owned();
    let Some(handle) = binding.handle.as_ref() else {
        return ActionResultDto {
            ok: false,
            error: Some("Git worker unavailable".to_owned()),
            request_kind: kind,
        };
    };
    match handle.submit(GitIntent {
        scope,
        generation: view.generation,
        action,
    }) {
        Ok(()) => ActionResultDto {
            ok: true,
            error: None,
            request_kind: kind,
        },
        Err(error) => ActionResultDto {
            ok: false,
            error: Some(error),
            request_kind: kind,
        },
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PanePatchDto {
    view: Option<String>,
    selected: Option<Option<CommitTargetDto>>,
    topology_branch: Option<Option<String>>,
    graph_filter: Option<GraphFilterDto>,
    topology_rail_ratio: Option<Option<f32>>,
    history_file: Option<Option<HistoryFilePatchDto>>,
    worktree_file: Option<Option<WorktreeFileDto>>,
    preview_open: Option<bool>,
    worktree_closed: Option<bool>,
    preview_maximized: Option<bool>,
    diff_split: Option<bool>,
    diff_wrap: Option<bool>,
    ignore_whitespace: Option<bool>,
    diff_height: Option<Option<f32>>,
    toggle_fold_path: Option<String>,
    clear_folded_paths: Option<bool>,
    set_folded_paths: Option<Vec<String>>,
    branch_rail_collapsed: Option<bool>,
    inspector_open: Option<bool>,
    inspector_collapsed: Option<bool>,
    branch_rail_width: Option<Option<f32>>,
    inspector_width: Option<Option<f32>>,
    details_height: Option<Option<f32>>,
    clear_stale_history_for_selected: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryFilePatchDto {
    target: CommitTargetDto,
    file: CommitFileDto,
}

pub(crate) fn update_pane(state: &GitState, workspace_key: Option<&str>, patch_json: &str) -> bool {
    let Some(ws) =
        parse_workspace_key(workspace_key).or_else(|| state.scope().map(|s| s.workspace))
    else {
        return false;
    };
    let Ok(patch) = serde_json::from_str::<PanePatchDto>(patch_json) else {
        return false;
    };
    state.panes.update(&ws, |pane| {
        if let Some(view) = patch.view.as_deref().and_then(parse_view) {
            pane.view = view;
        }
        if let Some(selected) = patch.selected {
            match selected {
                Some(dto) => {
                    if let Ok(target) = to_target(&dto) {
                        pane.selected = Some(target);
                    }
                }
                None => pane.selected = None,
            }
        }
        if let Some(branch) = patch.topology_branch {
            pane.topology_branch = branch;
        }
        if let Some(filter) = patch.graph_filter
            && let Ok(next) = to_filter(&filter)
        {
            pane.graph_filter = next;
        }
        if let Some(ratio) = patch.topology_rail_ratio {
            pane.topology_rail_ratio = ratio;
        }
        if let Some(history) = patch.history_file {
            match history {
                Some(dto) => {
                    if let (Ok(target), Ok(file)) = (to_target(&dto.target), to_file(&dto.file)) {
                        pane.files.history = Some(GitHistoryFile { target, file });
                    }
                }
                None => pane.files.history = None,
            }
        }
        if let Some(worktree) = patch.worktree_file {
            match worktree {
                Some(dto) => {
                    if let (Some(workspace), Ok(path), Ok(status_version)) = (
                        parse_workspace_key(Some(&dto.workspace_key)),
                        GitPath::new(dto.path_bytes),
                        dto.status_version.parse::<u64>(),
                    ) {
                        pane.files.worktree = Some(GitWorktreeFile {
                            workspace,
                            repository: to_repo(&dto.repository),
                            path,
                            side: parse_side(&dto.side),
                            status_version,
                        });
                    }
                }
                None => pane.files.worktree = None,
            }
        }
        if let Some(v) = patch.preview_open {
            pane.preview_open = v;
        }
        if let Some(v) = patch.worktree_closed {
            pane.worktree_closed = v;
        }
        if let Some(v) = patch.preview_maximized {
            pane.preview_maximized = v;
        }
        if let Some(v) = patch.diff_split {
            pane.diff_split = v;
        }
        if let Some(v) = patch.diff_wrap {
            pane.diff_wrap = v;
        }
        if let Some(v) = patch.ignore_whitespace {
            pane.ignore_whitespace = v;
        }
        if let Some(v) = patch.diff_height {
            pane.diff_height = v;
        }
        if let Some(key) = patch.toggle_fold_path {
            if !pane.folded_paths.remove(&key) {
                pane.folded_paths.insert(key);
            }
        }
        if patch.clear_folded_paths == Some(true) {
            pane.folded_paths.clear();
        }
        if let Some(paths) = patch.set_folded_paths {
            pane.folded_paths = paths.into_iter().collect();
        }
        if let Some(v) = patch.branch_rail_collapsed {
            pane.branch_rail_collapsed = v;
        }
        if let Some(v) = patch.inspector_open {
            pane.inspector_open = v;
        }
        if let Some(v) = patch.inspector_collapsed {
            pane.inspector_collapsed = v;
        }
        if let Some(v) = patch.branch_rail_width {
            pane.branch_rail_width = v;
        }
        if let Some(v) = patch.inspector_width {
            pane.inspector_width = v;
        }
        if let Some(v) = patch.details_height {
            pane.details_height = v;
        }
        if patch.clear_stale_history_for_selected == Some(true)
            && let Some(selected) = pane.selected.as_ref()
            && pane
                .files
                .history
                .as_ref()
                .is_some_and(|h| &h.target != selected)
        {
            pane.files.history = None;
        }
    });
    true
}

pub(crate) fn prepare_open_tile(
    state: &GitState,
    workspace_key: &str,
    target_json: Option<&str>,
    source_resource: Option<&str>,
) -> OpenTileResultDto {
    let Some(ws) = parse_workspace_key(Some(workspace_key)) else {
        return OpenTileResultDto {
            ok: false,
            filter_cleared: false,
            resource_key: None,
            error_key: Some("git-stale".to_owned()),
        };
    };
    let Some(scope) = state.scope() else {
        return OpenTileResultDto {
            ok: false,
            filter_cleared: false,
            resource_key: None,
            error_key: Some("git-stale".to_owned()),
        };
    };
    if scope.workspace != ws {
        return OpenTileResultDto {
            ok: false,
            filter_cleared: false,
            resource_key: None,
            error_key: Some("git-stale".to_owned()),
        };
    }
    let target = match target_json.filter(|raw| !raw.trim().is_empty()) {
        Some(raw) => match serde_json::from_str::<CommitTargetDto>(raw)
            .map_err(|e| e.to_string())
            .and_then(|dto| to_target(&dto))
        {
            Ok(target) => Some(target),
            Err(_) => {
                return OpenTileResultDto {
                    ok: false,
                    filter_cleared: false,
                    resource_key: None,
                    error_key: Some("git-stale".to_owned()),
                };
            }
        },
        None => None,
    };
    let before = state.panes.state(&scope.workspace).graph_filter;
    if !admit_pane_navigation(state, &scope, target.clone()) {
        return OpenTileResultDto {
            ok: false,
            filter_cleared: false,
            resource_key: None,
            error_key: Some("git-stale".to_owned()),
        };
    }
    let after = state.panes.state(&scope.workspace).graph_filter;
    let filter_cleared = target.is_some() && before != after;
    if let Some(source) = source_resource.filter(|s| !s.trim().is_empty())
        && let Some((kind, key)) = source.split_once(':')
    {
        let static_kind: &'static str = match kind {
            "session" => "session",
            "terminal" => "terminal",
            "file" => "file",
            "browser" => "browser",
            _ => "",
        };
        if !static_kind.is_empty() && !key.is_empty() {
            state.remember_source(
                scope.workspace.clone(),
                ResourceKey::new(static_kind, key.to_owned()),
            );
        }
    }
    OpenTileResultDto {
        ok: true,
        filter_cleared,
        resource_key: Some(format!(
            "git:{}",
            serde_json::to_string(&scope.workspace).unwrap_or_default()
        )),
        error_key: None,
    }
}
