use std::sync::Arc;

use morino_api::{
    BackendId, ServiceId, WorkspaceKey,
    git::{GitChange, GitCommit, GitHead, GitPath, GitPathStatus, GitRepository, GitStatus},
    observe::resources::GitOverview,
};
use morino_domain::workspace::WorkspaceId;
use morino_ui_surface::plugin::DemandLedger;
use nsh_core::{element::Runtime, prelude::Owner};

use super::*;
use crate::{
    pane::GitPaneView,
    plugin::GitPublication,
    reader::{GitPresence, GitScope, GitView},
    surface::GitState,
};

#[test]
fn bridge_projects_snapshot_and_updates_pane_state() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let ws = WorkspaceKey {
        backend: BackendId::parse("local").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let ws_json = serde_json::to_string(&ws).unwrap();
    let repo = GitRepository {
        common_directory: "/repo/.git".into(),
        git_directory: "/repo/.git".into(),
        worktree_root: "/repo".into(),
        workspace_root: "/repo".into(),
    };
    let state = GitState::new(&Owner::current());
    state.apply_snapshot(GitPublication {
        view: GitView {
            scope: Some(GitScope {
                workspace: ws.clone(),
                request: 1,
                incarnation: 1,
            }),
            presence: GitPresence::Repository,
            overview: Some(Arc::new(GitOverview::Repository {
                repository: repo,
                status: GitStatus {
                    head: GitHead {
                        branch: Some("main".into()),
                        oid: Some("0123456789abcdef0123456789abcdef01234567".into()),
                        upstream: Some("origin/main".into()),
                        ahead: Some(2),
                        behind: Some(1),
                    },
                    paths: vec![GitPathStatus {
                        path: GitPath::new("src/main.rs").unwrap(),
                        original_path: None,
                        index: GitChange::Modified,
                        worktree: GitChange::Unchanged,
                        conflicted: false,
                        submodule: None,
                        index_lines: Some(morino_api::git::GitLineStats { added: 4, removed: 1 }),
                        worktree_lines: None,
                    }],
                },
            })),
            ..Default::default()
        },
        summaries: Default::default(),
    });

    let snap = projection::project_snapshot(&state, Some(&ws), &types::SnapshotOptions::default());
    assert!(snap.available);
    assert!(snap.displayed_repository);
    assert_eq!(snap.status_counts.total, 1);
    assert_eq!(snap.status_counts.staged, 1);
    assert_eq!(snap.head.as_ref().and_then(|h| h.branch.as_deref()), Some("main"));
    assert_eq!(snap.head.as_ref().and_then(|h| h.short_oid.as_deref()), Some("01234567"));

    assert!(commands::update_pane(
        &state,
        Some(&ws_json),
        r#"{"view":"worktree","diffSplit":true,"toggleFoldPath":"src"}"#
    ));
    let pane = state.panes.state(&ws);
    assert_eq!(pane.view, GitPaneView::Worktree);
    assert!(pane.diff_split);
    assert!(pane.folded_paths.contains("src"));

    let _ = (GitCommit {
        oid: "0".repeat(40),
        parents: vec![],
        author: "Ada".into(),
        committed_at: 0,
        subject: "init".into(),
    }, DemandLedger::default());
}

#[test]
fn seed_worktree_default_derives_sibling_path() {
    let raw = MorinoGit::seed_worktree_default("/Users/dev/project".to_owned(), "feat".to_owned());
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(value["path"], "/Users/dev/project-feat");
    assert_eq!(value["branch"], "feat");
}

#[test]
fn parse_patch_json_returns_bounded_rows_with_inline_ranges() {
    let raw = MorinoGit::parse_patch_json("@@ -1,1 +1,1 @@\n-old val\n+new val\n".to_owned(), false);
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(value["limited"], false);
    assert_eq!(value["rows"].as_array().unwrap().len(), 3);
    assert!(!value["rows"][1]["inline"].as_array().unwrap().is_empty());
    let _ = ServiceId {
        backend: BackendId::parse("local").unwrap(),
        epoch: 1,
    };
}

#[test]
fn bridge_sync_methods_work_outside_reactive_runtime() {
    let runtime = Runtime::default();
    let demands = {
        let _entered = runtime.enter();
        let ws = WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        };
        let binding = crate::surface::worker::GitBinding::new(None, &Owner::current());
        binding.state.apply_snapshot(GitPublication {
            view: GitView {
                scope: Some(GitScope {
                    workspace: ws,
                    request: 1,
                    incarnation: 1,
                }),
                presence: GitPresence::Repository,
                ..Default::default()
            },
            summaries: Default::default(),
        });
        let demands = DemandLedger::default();
        install_runtime(binding, demands.clone());
        demands
    };

    // Outside `runtime.enter()` — exact execution context of sync JS #[module] calls.
    assert!(MorinoGit::acquire_demand("drawer-1".to_owned()));
    let ws = with_runtime(|rt| rt.binding.state.scope().unwrap().workspace).unwrap();
    let ws_json = serde_json::to_string(&ws).unwrap();

    let raw_before = MorinoGit::snapshot_json(Some(ws_json.clone()), None);
    let snap_before: serde_json::Value = serde_json::from_str(&raw_before).unwrap();
    assert_eq!(snap_before["pane"]["view"], "graph");

    assert!(MorinoGit::update_pane_json(
        Some(ws_json.clone()),
        r#"{"view":"worktree","diffSplit":true}"#.to_owned()
    ));
    let raw_after = MorinoGit::snapshot_json(Some(ws_json.clone()), None);
    let snap_after: serde_json::Value = serde_json::from_str(&raw_after).unwrap();
    assert_eq!(snap_after["pane"]["view"], "worktree");
    assert_eq!(snap_after["pane"]["diffSplit"], true);

    let open_raw = MorinoGit::prepare_open_tile(ws_json.clone(), None, None);
    let open_val: serde_json::Value = serde_json::from_str(&open_raw).unwrap();
    assert_eq!(open_val["ok"], true);

    let action_raw =
        MorinoGit::submit_action_json(Some(ws_json), r#"{"type":"observe"}"#.to_owned());
    let action_val: serde_json::Value = serde_json::from_str(&action_raw).unwrap();
    assert_eq!(action_val["ok"], false);

    // Re-enter runtime to verify pending demand flush, release flush, and teardown.
    {
        let _entered = runtime.enter();
        let active = demands.snapshot();
        sync_engine_tick();
        assert!(
            active
                .get_untracked()
                .contains(&DemandKey::new("git_overview", "tsx"))
        );
    }

    assert!(MorinoGit::release_demand("drawer-1".to_owned()));
    assert!(!MorinoGit::release_demand("drawer-1".to_owned()));

    {
        let _entered = runtime.enter();
        let active = demands.snapshot();
        sync_engine_tick();
        assert!(
            !active
                .get_untracked()
                .contains(&DemandKey::new("git_overview", "tsx"))
        );
        clear_runtime();
    }
}
