//! Pure projection from Rust `GitState`/`GitView`/`GitPaneState` into JSON DTOs.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use morino_api::{
    WorkspaceKey,
    git::{
        GitBranch, GitBranchNode, GitBranchTopology, GitChange, GitCommit, GitCommitFile,
        GitCommitTarget, GitDiffContent, GitDiffSide, GitGraphCursor, GitGraphFilter, GitLineStats,
        GitRepository, GitStatus, GitUnusable, GitWorktree,
    },
};
use morino_domain::settings::locale::SupportedLocale;
use morino_plugin_sdk::i18n::{I18n, format::SystemTimeZone, message::MessageId};

use super::types::*;
use crate::{
    changes, graph,
    pane::{GitChangeSide, GitPaneState, GitPaneView},
    patch,
    reader::{GitPresence, GitView},
    setup::{SetupStep, commit_paths},
    status,
    surface::GitState,
};

const SHORT_OID: usize = 8;

fn short_oid(oid: &str) -> String {
    oid.chars().take(SHORT_OID).collect()
}

fn branch_name(full_ref: &str) -> String {
    full_ref
        .strip_prefix("refs/heads/")
        .or_else(|| full_ref.strip_prefix("refs/remotes/"))
        .or_else(|| full_ref.strip_prefix("refs/tags/"))
        .unwrap_or(full_ref)
        .to_owned()
}

fn remote_group(full_ref: &str) -> Option<String> {
    let rest = full_ref.strip_prefix("refs/remotes/")?;
    rest.split_once('/').map(|(remote, _)| remote.to_owned())
}

fn resolve_i18n(tag: Option<&str>) -> I18n {
    let locale = tag
        .and_then(SupportedLocale::from_candidate)
        .unwrap_or_default();
    I18n::new(locale)
}

fn format_relative_time(i18n: &mut I18n, committed_at: i64) -> String {
    let offset = Duration::from_secs(committed_at.unsigned_abs());
    let instant = if committed_at < 0 {
        UNIX_EPOCH.checked_sub(offset)
    } else {
        UNIX_EPOCH.checked_add(offset)
    };
    match instant {
        Some(instant) => i18n.relative_time(instant, SystemTime::now(), &SystemTimeZone),
        None => i18n.tr(MessageId::TimeUnavailable, &[]),
    }
}

fn project_repo(repo: &GitRepository) -> RepositoryDto {
    RepositoryDto {
        common_directory: repo.common_directory.to_string_lossy().into_owned(),
        git_directory: repo.git_directory.to_string_lossy().into_owned(),
        worktree_root: repo.worktree_root.to_string_lossy().into_owned(),
        workspace_root: repo.workspace_root.to_string_lossy().into_owned(),
    }
}

fn project_raw_commit(commit: &GitCommit) -> RawCommitDto {
    RawCommitDto {
        oid: commit.oid.clone(),
        parents: commit.parents.clone(),
        author: commit.author.clone(),
        committed_at: commit.committed_at,
        subject: commit.subject.clone(),
    }
}

fn project_commit(commit: &GitCommit, head_oid: Option<&str>, i18n: &mut I18n) -> CommitDto {
    CommitDto {
        oid: commit.oid.clone(),
        short_oid: short_oid(&commit.oid),
        parents: commit.parents.clone(),
        author: commit.author.clone(),
        committed_at: commit.committed_at,
        relative_time: format_relative_time(i18n, commit.committed_at),
        subject: commit.subject.clone(),
        is_head: head_oid == Some(commit.oid.as_str()),
    }
}

fn project_target(target: &GitCommitTarget) -> CommitTargetDto {
    CommitTargetDto {
        service: ServiceIdDto {
            backend: target.service.backend.as_str().to_owned(),
            epoch: target.service.epoch.to_string(),
        },
        workspace_key: serde_json::to_string(&target.workspace).unwrap_or_default(),
        repository: project_repo(&target.repository),
        commit: project_raw_commit(&target.commit),
        range_base: target.range_base.clone(),
    }
}

fn project_file(file: &GitCommitFile) -> CommitFileDto {
    CommitFileDto {
        path: String::from_utf8_lossy(file.path.as_bytes()).into_owned(),
        path_bytes: file.path.as_bytes().to_vec(),
        original_path: file
            .original_path
            .as_ref()
            .map(|p| String::from_utf8_lossy(p.as_bytes()).into_owned()),
        original_path_bytes: file.original_path.as_ref().map(|p| p.as_bytes().to_vec()),
        change: status::change_key(file.change).to_owned(),
        status_code: status::code(file.change).to_owned(),
        old_mode: file.old_mode.clone(),
        new_mode: file.new_mode.clone(),
        old_oid: file.old_oid.clone(),
        new_oid: file.new_oid.clone(),
    }
}

fn project_lines(lines: Option<GitLineStats>) -> Option<LineStatsDto> {
    lines.map(|stats| LineStatsDto {
        added: stats.added,
        removed: stats.removed,
    })
}

fn project_change_row(row: changes::ChangeRow) -> ChangeRowDto {
    ChangeRowDto {
        key: row.key,
        name: row.name,
        depth: row.depth,
        directory: row.directory,
        expanded: row.expanded,
        change: row.change.map(|c| status::change_key(c).to_owned()),
        status_code: row.change.map(|c| status::code(c).to_owned()),
        file_index: row.file,
        lines: project_lines(row.lines),
    }
}

fn project_filter(filter: &GitGraphFilter) -> GraphFilterDto {
    GraphFilterDto {
        branch: filter.branch.clone(),
        search: filter.search.clone(),
        first_parent: filter.first_parent,
        author: filter.author.as_ref().map(|a| IdentityDto {
            name: a.name.clone(),
            email: a.email.clone(),
        }),
        path: filter
            .path
            .as_ref()
            .map(|p| String::from_utf8_lossy(p.as_bytes()).into_owned()),
        path_bytes: filter.path.as_ref().map(|p| p.as_bytes().to_vec()),
        path_directory: filter.path_directory,
        since: filter.since,
        until: filter.until,
        tag: filter.tag.clone(),
    }
}

fn project_cursor(cursor: &GitGraphCursor) -> GraphCursorDto {
    GraphCursorDto {
        filter: project_filter(&cursor.filter),
        tips: cursor.tips.clone(),
        offset: cursor.offset,
    }
}

fn project_branch(branch: &GitBranch) -> BranchDto {
    BranchDto {
        reference: branch.reference.clone(),
        name: branch_name(&branch.reference),
        oid: branch.oid.clone(),
        current: branch.current,
        upstream: branch.upstream.clone(),
        remote: branch.remote,
        remote_group: if branch.remote {
            remote_group(&branch.reference)
        } else {
            None
        },
    }
}

fn ref_pill(full_ref: &str) -> RefPillDto {
    if full_ref == "HEAD" {
        RefPillDto {
            kind: "head".to_owned(),
            label: "HEAD".to_owned(),
            full_ref: full_ref.to_owned(),
        }
    } else if full_ref.starts_with("refs/tags/") {
        RefPillDto {
            kind: "tag".to_owned(),
            label: branch_name(full_ref),
            full_ref: full_ref.to_owned(),
        }
    } else if full_ref.starts_with("refs/remotes/") {
        RefPillDto {
            kind: "remote".to_owned(),
            label: branch_name(full_ref),
            full_ref: full_ref.to_owned(),
        }
    } else {
        RefPillDto {
            kind: "local".to_owned(),
            label: branch_name(full_ref),
            full_ref: full_ref.to_owned(),
        }
    }
}

pub(crate) fn project_patch(raw: &str, expanded: bool) -> PatchDto {
    let parsed = patch::parse_hunks(raw, expanded);
    PatchDto {
        limited: parsed.limited,
        rows: parsed
            .rows
            .into_iter()
            .map(|row| PatchRowDto {
                old: row.old,
                new: row.new,
                kind: match row.kind {
                    patch::Kind::Header => "header",
                    patch::Kind::Context => "context",
                    patch::Kind::Add => "add",
                    patch::Kind::Delete => "delete",
                    patch::Kind::Note => "note",
                }
                .to_owned(),
                text: row.text.clone(),
                inline: row
                    .inline
                    .iter()
                    .map(|r| InlineRangeDto {
                        start: r.start,
                        end: r.end,
                    })
                    .collect(),
            })
            .collect(),
    }
}

fn count_patch_lines(raw: &str) -> LineStatsDto {
    let mut added = 0_u64;
    let mut removed = 0_u64;
    for line in raw.lines() {
        if let Some(first) = line.as_bytes().first() {
            if *first == b'+' && !line.starts_with("+++") {
                added += 1;
            } else if *first == b'-' && !line.starts_with("---") {
                removed += 1;
            }
        }
    }
    LineStatsDto { added, removed }
}

fn project_diff_content(content: &GitDiffContent, expanded: bool) -> DiffContentDto {
    match content {
        GitDiffContent::Text(patch_str)
        | GitDiffContent::Sides {
            patch: patch_str, ..
        } => DiffContentDto::Text {
            lines: count_patch_lines(patch_str),
            parsed: project_patch(patch_str, expanded),
            patch: patch_str.clone(),
        },
        GitDiffContent::Binary {
            before_bytes,
            after_bytes,
        } => DiffContentDto::Binary {
            before_bytes: *before_bytes,
            after_bytes: *after_bytes,
        },
        GitDiffContent::TooLarge {
            actual_bytes,
            limit,
        } => DiffContentDto::TooLarge {
            actual_bytes: *actual_bytes,
            limit: *limit,
        },
        GitDiffContent::UnsupportedEncoding => DiffContentDto::UnsupportedEncoding,
        GitDiffContent::Submodule => DiffContentDto::Submodule,
        GitDiffContent::MetadataOnly => DiffContentDto::MetadataOnly,
        GitDiffContent::Conflict => DiffContentDto::Conflict,
        GitDiffContent::Unsupported => DiffContentDto::Unsupported,
    }
}

fn setup_step_name(step: SetupStep) -> &'static str {
    match step {
        SetupStep::Tool => "tool",
        SetupStep::Init => "init",
        SetupStep::Identity => "identity",
        SetupStep::FirstCommit => "firstCommit",
        SetupStep::Worktree => "worktree",
        SetupStep::Remote => "remote",
    }
}

fn view_name(view: GitPaneView) -> &'static str {
    match view {
        GitPaneView::Graph => "graph",
        GitPaneView::Worktree => "worktree",
        GitPaneView::Topology => "topology",
    }
}

fn side_name(side: GitChangeSide) -> &'static str {
    match side {
        GitChangeSide::Unstaged => "unstaged",
        GitChangeSide::Staged => "staged",
        GitChangeSide::Untracked => "untracked",
    }
}

fn diff_side_name(side: GitDiffSide) -> &'static str {
    match side {
        GitDiffSide::Unstaged => "unstaged",
        GitDiffSide::Staged => "staged",
        GitDiffSide::Untracked => "untracked",
    }
}

fn side_for_group(group: status::Group, change: GitChange) -> GitChangeSide {
    match group {
        status::Group::Staged => GitChangeSide::Staged,
        status::Group::Conflicts | status::Group::Unstaged => {
            if change == GitChange::Untracked {
                GitChangeSide::Untracked
            } else {
                GitChangeSide::Unstaged
            }
        }
    }
}

fn project_worktree(wt: &GitWorktree) -> TopologyWorktreeDto {
    TopologyWorktreeDto {
        path: wt.path.to_string_lossy().into_owned(),
        branch: wt.branch.clone(),
        main: wt.main,
        bare: wt.bare,
        detached: wt.detached,
        exists: wt.exists,
    }
}

fn node_status(node: &GitBranchNode, baseline: Option<&str>) -> &'static str {
    let merged =
        node.ahead == Some(0) && node.behind.is_some_and(|b| b > 0) && node.parent.is_some();
    if baseline == Some(node.branch.reference.as_str()) {
        if node.branch.current {
            "baselineHead"
        } else {
            "baseline"
        }
    } else if node.parent.is_none() {
        "unrelated"
    } else if node.ahead == Some(0) && node.behind == Some(0) {
        "equal"
    } else if merged {
        "merged"
    } else if node.ahead.is_some_and(|a| a > 0) && node.behind.is_some_and(|b| b > 0) {
        "diverged"
    } else {
        "active"
    }
}

fn ancestry_depth(topology: &GitBranchTopology, node: &GitBranchNode) -> usize {
    let mut depth = 0;
    let mut current = node;
    let mut seen = HashSet::new();
    seen.insert(node.branch.reference.as_str());
    while let Some(parent_ref) = current.parent.as_deref() {
        if !seen.insert(parent_ref) {
            break;
        }
        let Some(parent) = topology
            .nodes
            .iter()
            .find(|n| n.branch.reference == parent_ref)
        else {
            break;
        };
        depth += 1;
        current = parent;
    }
    depth
}

fn order_topology_nodes<'a>(topology: &'a GitBranchTopology) -> Vec<(&'a GitBranchNode, usize)> {
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    fn visit<'a>(
        topology: &'a GitBranchTopology,
        node: &'a GitBranchNode,
        depth: usize,
        visited: &mut HashSet<&'a str>,
        out: &mut Vec<(&'a GitBranchNode, usize)>,
    ) {
        if !visited.insert(node.branch.reference.as_str()) {
            return;
        }
        out.push((node, depth));
        let mut children: Vec<_> = topology
            .nodes
            .iter()
            .filter(|n| n.parent.as_deref() == Some(node.branch.reference.as_str()))
            .collect();
        children.sort_by(|a, b| a.branch.reference.cmp(&b.branch.reference));
        for child in children {
            visit(topology, child, depth + 1, visited, out);
        }
    }
    let mut roots: Vec<_> = topology
        .nodes
        .iter()
        .filter(|n| {
            n.parent.as_deref().is_none_or(|p| {
                !topology
                    .nodes
                    .iter()
                    .any(|other| other.branch.reference == p)
            })
        })
        .collect();
    roots.sort_by(|a, b| {
        let a_base = topology.baseline.as_deref() == Some(a.branch.reference.as_str());
        let b_base = topology.baseline.as_deref() == Some(b.branch.reference.as_str());
        b_base
            .cmp(&a_base)
            .then_with(|| a.branch.reference.cmp(&b.branch.reference))
    });
    for root in roots {
        visit(topology, root, 0, &mut visited, &mut out);
    }
    for node in &topology.nodes {
        if !visited.contains(node.branch.reference.as_str()) {
            let depth = ancestry_depth(topology, node);
            out.push((node, depth));
        }
    }
    out
}

fn sum_lines(lines: impl IntoIterator<Item = Option<GitLineStats>>) -> Option<LineStatsDto> {
    let mut added = 0_u64;
    let mut removed = 0_u64;
    let mut seen = false;
    for entry in lines.into_iter().flatten() {
        seen = true;
        added += entry.added;
        removed += entry.removed;
    }
    seen.then_some(LineStatsDto { added, removed })
}

fn project_pane_state(pane: &GitPaneState) -> PaneStateDto {
    PaneStateDto {
        view: view_name(pane.view).to_owned(),
        selected: pane.selected.as_ref().map(project_target),
        topology_branch: pane.topology_branch.clone(),
        graph_filter: project_filter(&pane.graph_filter),
        topology_rail_ratio: pane.topology_rail_ratio,
        history_file: pane
            .files
            .history
            .as_ref()
            .map(|h| HistoryFileSelectionDto {
                target: project_target(&h.target),
                file: project_file(&h.file),
            }),
        worktree_file: pane.files.worktree.as_ref().map(|w| WorktreeFileDto {
            workspace_key: serde_json::to_string(&w.workspace).unwrap_or_default(),
            repository: project_repo(&w.repository),
            path: String::from_utf8_lossy(w.path.as_bytes()).into_owned(),
            path_bytes: w.path.as_bytes().to_vec(),
            side: side_name(w.side).to_owned(),
            status_version: w.status_version.to_string(),
            change: None,
            lines: None,
        }),
        preview_open: pane.preview_open,
        worktree_closed: pane.worktree_closed,
        preview_maximized: pane.preview_maximized,
        diff_split: pane.diff_split,
        diff_wrap: pane.diff_wrap,
        ignore_whitespace: pane.ignore_whitespace,
        diff_height: pane.diff_height,
        folded_paths: pane.folded_paths.iter().cloned().collect(),
        branch_rail_collapsed: pane.branch_rail_collapsed,
        inspector_open: pane.inspector_open,
        inspector_collapsed: pane.inspector_collapsed,
        branch_rail_width: pane.branch_rail_width,
        inspector_width: pane.inspector_width,
        details_height: pane.details_height,
    }
}

pub(crate) fn project_snapshot(
    state: &GitState,
    requested_ws: Option<&WorkspaceKey>,
    options: &SnapshotOptions,
) -> GitSnapshotDto {
    let view: GitView = state.view();
    let effective_ws = requested_ws
        .cloned()
        .or_else(|| view.scope.as_ref().map(|s| s.workspace.clone()));
    let pane = effective_ws
        .as_ref()
        .map(|ws| state.panes.state(ws))
        .unwrap_or_default();
    let summary = effective_ws
        .as_ref()
        .and_then(|ws| state.summary_for(ws))
        .map(|s| SummaryDto {
            branch: s.branch,
            worktree: s.worktree.to_string_lossy().into_owned(),
            linked_worktree: s.linked_worktree,
        });
    let mut i18n = resolve_i18n(options.locale.as_deref());

    let presence = match &view.presence {
        GitPresence::Unknown => PresenceDto::Unknown,
        GitPresence::Repository => PresenceDto::Repository,
        GitPresence::Absent => PresenceDto::Absent,
        GitPresence::Unusable(reason) => PresenceDto::Unusable {
            reason: match reason {
                GitUnusable::BareRepository => "bareRepository",
                GitUnusable::Metadata => "metadata",
            }
            .to_owned(),
        },
        GitPresence::ToolMissing => PresenceDto::ToolMissing,
        GitPresence::ToolTooOld {
            version,
            requirement,
        } => PresenceDto::ToolTooOld {
            version: version.clone(),
            requirement: requirement.clone(),
        },
        GitPresence::Failed => PresenceDto::Failed,
    };

    let scope = view.scope.as_ref().map(|s| ScopeDto {
        workspace_key: serde_json::to_string(&s.workspace).unwrap_or_default(),
        request: s.request,
        incarnation: s.incarnation,
    });

    let displayed_status = view.displayed_status();
    let head_oid = displayed_status
        .and_then(|s| s.head.oid.as_deref())
        .or_else(|| {
            view.snapshot
                .as_ref()
                .and_then(|s| s.value.status.head.oid.as_deref())
        });
    let head = displayed_status
        .or_else(|| view.snapshot.as_ref().map(|s| &s.value.status))
        .map(|status| HeadDto {
            branch: status.head.branch.clone(),
            oid: status.head.oid.clone(),
            short_oid: status.head.oid.as_deref().map(short_oid),
            upstream: status.head.upstream.clone(),
            ahead: status.head.ahead,
            behind: status.head.behind,
            clean: status.is_clean(),
        });

    let repo = view.observed_repository();
    let status_version = displayed_status.map_or(0, GitStatus::version).to_string();
    let (status_counts, status_groups, ordered_files) = project_status_groups(
        displayed_status,
        repo,
        view.scope.as_ref().map(|s| &s.workspace),
        &pane.folded_paths,
        options.worktree_flat,
    );

    let linked_wt_path = view
        .snapshot
        .as_ref()
        .and_then(|s| s.value.worktrees.iter().find(|wt| !wt.main))
        .map(|wt| wt.path.to_string_lossy().into_owned());
    let setup = SetupDto {
        default_branch: view
            .probe
            .as_ref()
            .map(|p| p.default_branch.clone())
            .filter(|b| !b.is_empty())
            .or_else(|| (!view.setup.branch.is_empty()).then(|| view.setup.branch.clone()))
            .unwrap_or_else(|| "main".to_owned()),
        identity: view
            .probe
            .as_ref()
            .and_then(|p| p.identity.as_ref())
            .map(|id| IdentityDto {
                name: id.name.clone(),
                email: id.email.clone(),
            }),
        initialized: view.setup.initialized,
        busy: view.setup.busy.map(|s| setup_step_name(s).to_owned()),
        refusal: view.setup.refusal.clone(),
        dismissed_worktree: view.setup.dismissed_worktree,
        dismissed_remote: view.setup.dismissed_remote,
        worktree_root: repo.map(|r| r.worktree_root.to_string_lossy().into_owned()),
        has_linked_worktree: linked_wt_path.is_some(),
        linked_worktree_path: linked_wt_path,
        commit_paths_count: displayed_status.map_or(0, |s| commit_paths(s).len()),
        has_remotes: view
            .snapshot
            .as_ref()
            .is_some_and(|s| !s.value.remotes.is_empty()),
    };

    let log = LogDto {
        offset: view.log_offset,
        has_older: view.log_has_older,
        commits: view
            .snapshot
            .as_ref()
            .map(|s| {
                s.value
                    .log
                    .iter()
                    .map(|c| project_commit(c, head_oid, &mut i18n))
                    .collect()
            })
            .unwrap_or_default(),
    };

    let graph_dto = project_graph(&view, head_oid, &mut i18n);
    let selected_commit = project_selected_commit(&view, &pane, options, &mut i18n);
    let commit_diff = project_commit_diff(&view, &pane, options);
    let worktree_diff = project_worktree_diff(&view, &pane, ordered_files, options);
    let topology = project_topology(&view, &mut i18n, head_oid);

    GitSnapshotDto {
        available: true,
        scope,
        generation: view.generation,
        loading: view.loading,
        error: view.error.clone(),
        presence,
        diagnostic: view.diagnostic.clone(),
        displayed_repository: view.displayed_repository(),
        repository: repo.map(project_repo),
        unborn: view.unborn(),
        overview_pending: view.overview_pending,
        setup_step: view.setup_step().map(|s| setup_step_name(s).to_owned()),
        setup,
        head,
        summary,
        status_version,
        status_counts,
        status_groups,
        log,
        graph: graph_dto,
        selected_commit,
        commit_diff,
        worktree_diff,
        topology,
        pane: project_pane_state(&pane),
    }
}

fn project_status_groups(
    displayed: Option<&GitStatus>,
    repo: Option<&GitRepository>,
    workspace: Option<&WorkspaceKey>,
    folded: &BTreeSet<String>,
    flat: bool,
) -> (StatusCountsDto, Vec<StatusGroupDto>, Vec<WorktreeFileDto>) {
    let Some(status_val) = displayed else {
        return (
            StatusCountsDto {
                total: 0,
                staged: 0,
                unstaged: 0,
                conflicts: 0,
                has_dual_side: false,
                total_lines: None,
            },
            Vec::new(),
            Vec::new(),
        );
    };
    let mut seen = HashSet::new();
    let unique_total = status_val
        .paths
        .iter()
        .filter(|entry| seen.insert(entry.path.as_bytes()))
        .count();
    let mut groups = Vec::new();
    let mut ordered = Vec::new();
    let mut all_lines = Vec::new();
    let mut staged_count = 0;
    let mut unstaged_count = 0;
    let mut conflicts_count = 0;
    let mut raw_total = 0;
    let status_version = status_val.version();
    let ws_key = workspace
        .map(|w| serde_json::to_string(w).unwrap_or_default())
        .unwrap_or_default();

    for group in status::Group::ALL {
        let rows = status::rows(&status_val.paths, group);
        match group {
            status::Group::Staged => staged_count = rows.len(),
            status::Group::Unstaged => unstaged_count = rows.len(),
            status::Group::Conflicts => conflicts_count = rows.len(),
        }
        raw_total += rows.len();
        for row in &rows {
            all_lines.push(row.lines);
            if let Some(repo) = repo {
                ordered.push(WorktreeFileDto {
                    workspace_key: ws_key.clone(),
                    repository: project_repo(repo),
                    path: String::from_utf8_lossy(row.path.as_bytes()).into_owned(),
                    path_bytes: row.path.as_bytes().to_vec(),
                    side: side_name(side_for_group(group, row.change)).to_owned(),
                    status_version: status_version.to_string(),
                    change: Some(status::change_key(row.change).to_owned()),
                    lines: project_lines(row.lines),
                });
            }
        }
        let tree_rows = changes::rows_of_with_mode(
            rows.into_iter().map(|row| {
                (
                    String::from_utf8_lossy(row.path.as_bytes()).into_owned(),
                    row.change,
                    row.lines,
                )
            }),
            folded,
            flat,
        )
        .into_iter()
        .map(project_change_row)
        .collect();
        groups.push(StatusGroupDto {
            id: group.id().to_owned(),
            title_key: group.title_key().to_owned(),
            count: match group {
                status::Group::Staged => staged_count,
                status::Group::Unstaged => unstaged_count,
                status::Group::Conflicts => conflicts_count,
            },
            rows: tree_rows,
        });
    }

    (
        StatusCountsDto {
            total: unique_total,
            staged: staged_count,
            unstaged: unstaged_count,
            conflicts: conflicts_count,
            has_dual_side: raw_total > unique_total,
            total_lines: sum_lines(all_lines),
        },
        groups,
        ordered,
    )
}

fn project_graph(view: &GitView, head_oid: Option<&str>, i18n: &mut I18n) -> GraphDto {
    let Some(obs) = view.graph.as_ref() else {
        return GraphDto {
            available: false,
            branches: Vec::new(),
            tags: Vec::new(),
            authors: Vec::new(),
            has_next: false,
            next_cursor: None,
            filter: view.graph_filter.as_ref().map(project_filter),
            error: view.graph_error.clone(),
            rows: Vec::new(),
        };
    };
    let linear = view.graph_filter.as_ref().is_some_and(|f| f.first_parent);
    let lanes = graph::compute_graph_layout(&obs.value.commits, linear);

    // Map commit OID -> ref pills (HEAD, local branches, remotes, tags).
    let mut refs_by_oid: HashMap<&str, Vec<RefPillDto>> = HashMap::new();
    if let Some(head) = head_oid {
        refs_by_oid.entry(head).or_default().push(ref_pill("HEAD"));
    }
    for branch in &obs.value.branches {
        refs_by_oid
            .entry(branch.oid.as_str())
            .or_default()
            .push(ref_pill(&branch.reference));
    }
    for tag in &obs.value.tags {
        if let Some(target) = tag.target.as_deref() {
            refs_by_oid
                .entry(target)
                .or_default()
                .push(ref_pill(&tag.reference));
        }
    }

    let rows = obs
        .value
        .commits
        .iter()
        .zip(lanes)
        .map(|(commit, lane)| {
            let target = GitCommitTarget {
                service: obs.service.clone(),
                workspace: obs.workspace.clone(),
                repository: obs.repository.clone(),
                commit: commit.clone(),
                range_base: None,
            };
            GraphRowDto {
                commit: project_commit(commit, head_oid, i18n),
                lane: LaneRowDto {
                    lane: lane.lane,
                    color: lane.color,
                    incoming: lane.incoming,
                    rails: lane
                        .rails
                        .into_iter()
                        .map(|(l, c)| LaneEdgeDto { lane: l, color: c })
                        .collect(),
                    parents: lane
                        .parents
                        .into_iter()
                        .map(|(l, c)| LaneEdgeDto { lane: l, color: c })
                        .collect(),
                },
                refs: refs_by_oid.remove(commit.oid.as_str()).unwrap_or_default(),
                target: project_target(&target),
            }
        })
        .collect();

    GraphDto {
        available: true,
        branches: obs.value.branches.iter().map(project_branch).collect(),
        tags: obs
            .value
            .tags
            .iter()
            .map(|t| TagDto {
                reference: t.reference.clone(),
                name: branch_name(&t.reference),
                target: t.target.clone(),
                annotated: t.annotated,
            })
            .collect(),
        authors: obs
            .value
            .authors
            .iter()
            .map(|a| IdentityDto {
                name: a.name.clone(),
                email: a.email.clone(),
            })
            .collect(),
        has_next: obs.value.next.is_some(),
        next_cursor: obs.value.next.as_ref().map(project_cursor),
        filter: view.graph_filter.as_ref().map(project_filter),
        error: view.graph_error.clone(),
        rows,
    }
}

fn project_selected_commit(
    view: &GitView,
    pane: &GitPaneState,
    options: &SnapshotOptions,
    i18n: &mut I18n,
) -> SelectedCommitDto {
    let Some(target) = pane.selected.as_ref() else {
        return SelectedCommitDto {
            target: None,
            valid_authority: false,
            loading: view.loading,
            error: view.error.clone(),
            changes: None,
        };
    };
    let valid_authority = view.knows_commit(target) || view.target_authority_matches(target);
    let matches_changes = view.target.as_ref() == Some(target) && view.changes.is_some();
    let changes_dto = if matches_changes {
        view.changes.as_ref().map(|changes_val| {
            let query = options
                .inspector_query
                .as_deref()
                .map(str::trim)
                .filter(|q| !q.is_empty())
                .map(str::to_lowercase);
            let mut filtered_files = Vec::new();
            let mut filtered_lines = Vec::new();
            for (idx, file) in changes_val.files.iter().enumerate() {
                let line = changes_val.lines.get(idx).copied().flatten();
                if let Some(q) = &query {
                    let text = String::from_utf8_lossy(file.path.as_bytes()).to_lowercase();
                    if !text.contains(q) {
                        continue;
                    }
                }
                filtered_files.push(file.clone());
                filtered_lines.push(line);
            }
            let flat = options.inspector_flat || query.is_some();
            let file_rows =
                changes::rows_with_mode(&filtered_files, &filtered_lines, &pane.folded_paths, flat)
                    .into_iter()
                    .map(|mut row| {
                        // Remap filtered index back to the full `changes_val.files` index.
                        if let Some(local_idx) = row.file {
                            let matched_file = &filtered_files[local_idx];
                            row.file = changes_val.files.iter().position(|f| f == matched_file);
                        }
                        project_change_row(row)
                    })
                    .collect();

            CommitChangesDto {
                subject: changes_val.commit.subject.clone(),
                body: changes_val.body.clone(),
                author: changes_val.commit.author.clone(),
                author_email: changes_val.author_email.clone(),
                relative_time: format_relative_time(i18n, changes_val.commit.committed_at),
                short_oid: short_oid(&changes_val.commit.oid),
                full_oid: changes_val.commit.oid.clone(),
                base: changes_val.base.clone(),
                parents: changes_val
                    .parent_commits
                    .iter()
                    .map(|parent| {
                        project_target(&GitCommitTarget {
                            service: target.service.clone(),
                            workspace: target.workspace.clone(),
                            repository: target.repository.clone(),
                            commit: parent.clone(),
                            range_base: None,
                        })
                    })
                    .collect(),
                refs: changes_val.refs.iter().map(|r| ref_pill(r)).collect(),
                totals: sum_lines(changes_val.lines.iter().copied()),
                files: changes_val.files.iter().map(project_file).collect(),
                file_lines: changes_val
                    .lines
                    .iter()
                    .copied()
                    .map(project_lines)
                    .collect(),
                file_rows,
            }
        })
    } else {
        None
    };

    SelectedCommitDto {
        target: Some(project_target(target)),
        valid_authority,
        loading: view.loading,
        error: view.error.clone(),
        changes: changes_dto,
    }
}

fn project_commit_diff(
    view: &GitView,
    pane: &GitPaneState,
    options: &SnapshotOptions,
) -> CommitDiffDto {
    let Some(history) = pane.files.history.as_ref() else {
        return CommitDiffDto {
            matches_selection: false,
            file: None,
            comparison_label: String::new(),
            ignore_whitespace: view.diff_ignores_whitespace,
            content: None,
        };
    };
    let base_short = history
        .target
        .comparison_base()
        .as_deref()
        .map(short_oid)
        .unwrap_or_else(|| "EmptyTree".to_owned());
    let comparison_label = format!("{base_short} → {}", short_oid(&history.target.commit.oid));
    let matches = view.target.as_ref() == Some(&history.target)
        && view.diff_ignores_whitespace == pane.ignore_whitespace
        && view.diff.as_ref().is_some_and(|diff| {
            diff.oid == history.target.commit.oid
                && diff.base == history.target.comparison_base()
                && diff.file == history.file
        });
    let content = if matches {
        view.diff
            .as_ref()
            .map(|d| project_diff_content(&d.content, options.expand_commit_patch))
    } else {
        None
    };
    CommitDiffDto {
        matches_selection: matches,
        file: Some(project_file(&history.file)),
        comparison_label,
        ignore_whitespace: view.diff_ignores_whitespace,
        content,
    }
}

fn project_worktree_diff(
    view: &GitView,
    pane: &GitPaneState,
    ordered_files: Vec<WorktreeFileDto>,
    options: &SnapshotOptions,
) -> WorktreeDiffDto {
    let Some(selected) = pane.files.worktree.as_ref() else {
        return WorktreeDiffDto {
            matches_selection: false,
            path: None,
            path_bytes: Vec::new(),
            side: None,
            status_version: "0".to_owned(),
            ignore_whitespace: pane.ignore_whitespace,
            content: None,
            ordered_files,
        };
    };
    let side = match selected.side {
        GitChangeSide::Staged => GitDiffSide::Staged,
        GitChangeSide::Unstaged => GitDiffSide::Unstaged,
        GitChangeSide::Untracked => GitDiffSide::Untracked,
    };
    let matches = view.worktree_diff.as_ref().is_some_and(|diff| {
        diff.workspace == selected.workspace
            && diff.repository == selected.repository
            && diff.path == selected.path
            && diff.side == side
            && diff.status_version == selected.status_version
            && diff.ignore_whitespace == pane.ignore_whitespace
    });
    let content = if matches {
        view.worktree_diff
            .as_ref()
            .map(|d| project_diff_content(&d.content, options.expand_worktree_patch))
    } else {
        None
    };
    WorktreeDiffDto {
        matches_selection: matches,
        path: Some(String::from_utf8_lossy(selected.path.as_bytes()).into_owned()),
        path_bytes: selected.path.as_bytes().to_vec(),
        side: Some(diff_side_name(side).to_owned()),
        status_version: selected.status_version.to_string(),
        ignore_whitespace: pane.ignore_whitespace,
        content,
        ordered_files,
    }
}

fn project_topology(view: &GitView, i18n: &mut I18n, head_oid: Option<&str>) -> TopologyDto {
    let timeline = match view.timeline.as_ref() {
        Some(obs) => TimelineDto {
            branch: view.timeline_branch.clone(),
            commits: obs
                .value
                .commits
                .iter()
                .map(|c| project_commit(c, head_oid, i18n))
                .collect(),
            targets: obs
                .value
                .commits
                .iter()
                .map(|c| {
                    project_target(&GitCommitTarget {
                        service: obs.service.clone(),
                        workspace: obs.workspace.clone(),
                        repository: obs.repository.clone(),
                        commit: c.clone(),
                        range_base: None,
                    })
                })
                .collect(),
            has_next: obs.value.next.is_some(),
            next_cursor: obs.value.next.as_ref().map(project_cursor),
            error: view.timeline_error.clone(),
        },
        None => TimelineDto {
            branch: view.timeline_branch.clone(),
            commits: Vec::new(),
            targets: Vec::new(),
            has_next: false,
            next_cursor: None,
            error: view.timeline_error.clone(),
        },
    };
    let Some(obs) = view.topology.as_ref() else {
        return TopologyDto {
            available: false,
            limited: false,
            baseline: None,
            error: view.topology_error.clone(),
            nodes: Vec::new(),
            worktrees: Vec::new(),
            timeline,
        };
    };
    let topo = &obs.value;
    let ordered = order_topology_nodes(topo);
    let nodes = ordered
        .into_iter()
        .map(|(node, depth)| {
            let mut children: Vec<String> = topo
                .nodes
                .iter()
                .filter(|c| c.parent.as_deref() == Some(node.branch.reference.as_str()))
                .map(|c| c.branch.reference.clone())
                .collect();
            children.sort();
            let linked_wt: Vec<TopologyWorktreeDto> = topo
                .worktrees
                .iter()
                .filter(|wt| {
                    wt.branch.as_deref() == Some(node.branch.reference.as_str())
                        || wt.branch.as_deref()
                            == Some(branch_name(&node.branch.reference).as_str())
                })
                .map(project_worktree)
                .collect();
            let tip_target = GitCommitTarget {
                service: obs.service.clone(),
                workspace: obs.workspace.clone(),
                repository: obs.repository.clone(),
                commit: node.tip.clone(),
                range_base: None,
            };
            let base_target = node.base.as_ref().map(|base| {
                project_target(&GitCommitTarget {
                    service: obs.service.clone(),
                    workspace: obs.workspace.clone(),
                    repository: obs.repository.clone(),
                    commit: base.clone(),
                    range_base: None,
                })
            });
            let compare_target = node.base.as_ref().map(|base| {
                project_target(&GitCommitTarget {
                    service: obs.service.clone(),
                    workspace: obs.workspace.clone(),
                    repository: obs.repository.clone(),
                    commit: node.tip.clone(),
                    range_base: Some(base.oid.clone()),
                })
            });
            TopologyNodeDto {
                branch: project_branch(&node.branch),
                depth,
                parent: node.parent.clone(),
                children,
                status: node_status(node, topo.baseline.as_deref()).to_owned(),
                ahead: node.ahead,
                behind: node.behind,
                tip: project_commit(&node.tip, head_oid, i18n),
                tip_target: project_target(&tip_target),
                base: node
                    .base
                    .as_ref()
                    .map(|c| project_commit(c, head_oid, i18n)),
                base_target,
                compare_target,
                commits: node
                    .commits
                    .iter()
                    .map(|c| project_commit(c, head_oid, i18n))
                    .collect(),
                worktrees: linked_wt,
            }
        })
        .collect();

    TopologyDto {
        available: true,
        limited: topo.limited,
        baseline: topo.baseline.clone(),
        error: view.topology_error.clone(),
        nodes,
        worktrees: topo.worktrees.iter().map(project_worktree).collect(),
        timeline,
    }
}
