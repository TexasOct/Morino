use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use morino_api::{
    BackendId, ServiceId, WorkspaceKey,
    git::{GitCommit, GitCommitTarget, GitHead, GitPathStatus, GitRepository, GitStatus},
    observe::resources::GitOverview,
};
use morino_domain::{settings::locale::SupportedLocale, workspace::WorkspaceId};
use morino_plugin_sdk::i18n::I18n;
use morino_ui_core::runtime::{
    scope::{ScopeStamp, SurfaceUpdates},
    worker::{RuntimeEnv, WorkerPlugin},
};
use morino_ui_surface::{
    frame::close::CloseKind,
    plugin::{
        DemandLedger, FontTokens, HostBridge, HostDependencies, HostSnapshot, LinkPhase, MountMode,
        PluginRegistry, ResourceKey, ServiceContainer, SurfaceSlot, WorkerRegistry, start_workers,
    },
};
use nsh_core::prelude::{IntoElement, ReadSignal, SignalEquals, computed, signal_with};
use tokio::sync::Notify;

use super::{GIT_DRAWER_KIND, GIT_KIND, GitPlugin};

fn snapshot() -> HostSnapshot {
    let locale: ReadSignal<Rc<RefCell<I18n>>> = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::default()))),
        SignalEquals::Never,
    )
    .read_only();
    HostSnapshot {
        keyboard_visible: nsh_core::prelude::computed(|| false),
        compact: computed(|| false),
        single_pane: computed(|| false),
        connected: computed(|| true),
        link_phase: computed(|| LinkPhase::Connected),
        visible: computed(|| true),
        focused: computed(|| true),
        window_foreground: computed(|| true),
        maximized: computed(|| false),
        bounds: computed(|| Some([0.0, 0.0, 1200.0, 800.0])),
        header_visible: computed(|| true),
        clip_scope: computed(|| Some([0.0, 0.0, 1200.0, 800.0])),
        leaf_id: computed(|| Some(0)),
        connection_epoch: computed(|| 0),
        active_resource: computed(|| None),
        placements: computed(Vec::new),
        leaves: computed(Vec::new),
        visible_resources: computed(Vec::new),
        tucked_resources: computed(Vec::new),
        stage_placements: computed(Vec::new),
        workspace_id: computed(|| Some("workspace".to_owned())),
        locale,
        font_tokens: computed(FontTokens::default),
    }
}

fn host() -> HostBridge {
    HostBridge::new(snapshot(), HostDependencies::new(Rc::new(|_command| {})))
}

#[test]
fn the_git_plugin_registers_the_drawer_and_the_tiling_pane() {
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();

    let mut registry = PluginRegistry::new();
    registry.install(&GitPlugin::new()).unwrap();

    let drawer = registry.descriptor(GIT_DRAWER_KIND).unwrap();
    assert_eq!(drawer.slot, SurfaceSlot::RightDrawer);
    assert_eq!(drawer.mount_mode, MountMode::Inline);
    let drawer_spec = drawer.drawer.as_ref().expect("drawer spec");
    assert_eq!(drawer_spec.id, GIT_DRAWER_KIND);
    assert_eq!(registry.drawers().len(), 1);

    let pane = registry.descriptor(GIT_KIND).unwrap();
    assert_eq!(pane.slot, SurfaceSlot::Tiling);
    assert_eq!(pane.mount_mode, MountMode::Inline);
    assert!(pane.persisted);

    let workspace = WorkspaceKey {
        backend: BackendId::parse("backend").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let key = serde_json::to_string(&workspace).unwrap();
    let provider = registry.provider(GIT_KIND).unwrap();
    assert_eq!(
        provider.merge_key(&ResourceKey::new("git", key.clone())),
        Some(key.clone())
    );

    let host = host();
    let instance = provider.instantiate(ResourceKey::new("git", key), host);
    let presentation = instance
        .tab_presentation()
        .expect("tiling tab presentation");
    assert_eq!(presentation.title.get(), "Git");
    assert!(!presentation.dirty.get());
    assert!(matches!(instance.close_kind(), CloseKind::Direct));
    let _hidden = instance.hides_compact_header();
}

#[nsh_core::prelude::component]
fn GitHarness() -> impl IntoElement {
    let workspace = WorkspaceKey {
        backend: BackendId::parse("backend").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let key = serde_json::to_string(&workspace).unwrap();
    let mut registry = PluginRegistry::new();
    registry.install(&GitPlugin::new()).unwrap();
    let provider = registry.provider(GIT_KIND).unwrap();
    let instance = provider.instantiate(ResourceKey::new("git", key), host());
    instance.mount()
}

#[test]
fn the_git_pane_mounts_in_a_core_harness() {
    let mut core = nsh_core::Core::new(
        nsh_core::ApproxTextEngine,
        nsh_core::Size::new(
            nsh_core::prelude::Points(800.0),
            nsh_core::prelude::Points(700.0),
        ),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&nsh_core::element::Root::new::<GitHarness>(|| ()));
    core.commit().unwrap();
}

#[test]
fn git_state_clear_view_preserves_summaries() {
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();

    let workspace = WorkspaceKey {
        backend: BackendId::parse("backend").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let state = super::GitState::new(&nsh_core::prelude::Owner::current());
    let mut publication = crate::plugin::GitPublication::default();
    publication.view.scope = Some(crate::reader::GitScope {
        workspace: workspace.clone(),
        request: 3,
        incarnation: 1,
    });
    publication.summaries.insert(
        workspace.clone(),
        crate::reader::WorkspaceGitSummary {
            branch: Some("main".to_owned()),
            worktree: std::path::PathBuf::from("/repo"),
            linked_worktree: false,
        },
    );
    state.apply_frame(publication, true);
    assert!(state.scope().is_some());
    assert_eq!(state.summaries().len(), 1);

    state.clear_view();
    assert!(state.scope().is_none());
    assert_eq!(
        state
            .summaries()
            .get(&workspace)
            .and_then(|s| s.branch.as_deref()),
        Some("main")
    );
    assert_eq!(
        state.summary_for(&workspace).and_then(|s| s.branch),
        Some("main".to_owned())
    );
}

#[test]
fn summary_for_prefers_live_overview_over_cached_summary() {
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();

    let workspace = WorkspaceKey {
        backend: BackendId::parse("backend").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let state = super::GitState::new(&nsh_core::prelude::Owner::current());
    let mut publication = crate::plugin::GitPublication::default();
    publication.view.presence = crate::reader::GitPresence::Repository;
    publication.view.scope = Some(crate::reader::GitScope {
        workspace: workspace.clone(),
        request: 4,
        incarnation: 1,
    });
    publication.view.overview = Some(
        GitOverview::Repository {
            repository: GitRepository {
                common_directory: std::path::PathBuf::from("/repo/.git"),
                git_directory: std::path::PathBuf::from("/repo/.git/worktrees/w"),
                worktree_root: std::path::PathBuf::from("/repo/worktree"),
                workspace_root: std::path::PathBuf::from("/repo/worktree"),
            },
            status: GitStatus {
                head: GitHead {
                    branch: Some("feature/split".to_owned()),
                    oid: None,
                    upstream: None,
                    ahead: None,
                    behind: None,
                },
                paths: Vec::new(),
            },
        }
        .into(),
    );
    publication.summaries.insert(
        workspace.clone(),
        crate::reader::WorkspaceGitSummary {
            branch: Some("stale-cached".to_owned()),
            worktree: std::path::PathBuf::from("/repo"),
            linked_worktree: false,
        },
    );
    state.apply_frame(publication, true);

    let live = state.summary_for(&workspace).expect("live git summary");
    assert_eq!(live.branch.as_deref(), Some("feature/split"));
    assert_eq!(live.worktree, std::path::PathBuf::from("/repo/worktree"));
    assert!(live.linked_worktree);

    state.clear_view();
    let fallback = state.summary_for(&workspace).expect("cached git summary");
    assert_eq!(fallback.branch.as_deref(), Some("stale-cached"));
    assert!(!fallback.linked_worktree);
}

#[test]
fn git_worker_registers_state_and_tracks_overview_demand() {
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();

    let plugin = GitPlugin::new();
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();

    let demands = DemandLedger::default();
    let mut workers = WorkerRegistry::new();
    plugin.register_worker(&mut workers, demands.clone());

    let services = ServiceContainer::default();
    let updates = Rc::new(SurfaceUpdates::default());
    services.register(updates.clone());

    let env = Rc::new(RuntimeEnv {
        request: Arc::new(AtomicU64::new(1)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: std::env::temp_dir(),
    });
    let (kept, started_plugins) =
        start_workers::<Box<dyn WorkerPlugin>>(workers, env.clone(), services.clone());
    assert!(services.service::<super::GitState>().is_some());
    assert_eq!(started_plugins.len(), 1);

    let mut deps = HostDependencies::new(Rc::new(|_| {}));
    deps.demands = demands.clone();
    let host = HostBridge::new(snapshot(), deps);
    let _drawer = registry
        .provider(GIT_DRAWER_KIND)
        .unwrap()
        .instantiate(ResourceKey::new(GIT_DRAWER_KIND, "drawer"), host);
    assert!(
        demands
            .snapshot()
            .with(|keys| keys.iter().any(|k| k.namespace == "git_overview"))
    );

    updates.poll(&ScopeStamp::default());
    for (_, handle) in kept {
        handle.shutdown();
    }
    env.stop.store(true, Ordering::Release);
}

#[test]
fn poll_rehydrates_view_from_snapshot_clears_stale_view_and_dedups_by_scope() {
    use super::worker::GitBinding;
    use crate::{
        plugin::{GitHandle, GitPublication},
        reader::{GitScope, GitView, WorkspaceGitSummary},
    };

    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();

    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(1)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: std::env::temp_dir(),
    };
    let handle = GitHandle::for_test(env);
    let binding = GitBinding::new(Some(handle.clone()), &nsh_core::prelude::Owner::current());

    let backend_id = BackendId::parse("local").unwrap();
    let service = ServiceId {
        backend: backend_id.clone(),
        epoch: 1,
    };
    let ws_a = WorkspaceKey {
        backend: backend_id.clone(),
        workspace: WorkspaceId::new(),
    };
    let ws_b = WorkspaceKey {
        backend: backend_id.clone(),
        workspace: WorkspaceId::new(),
    };
    let ws_c = WorkspaceKey {
        backend: backend_id,
        workspace: WorkspaceId::new(),
    };
    let scope_a = ScopeStamp {
        request: 1,
        service: Some(service.clone()),
        workspace: Some(ws_a.clone()),
    };
    let scope_b = ScopeStamp {
        request: 2,
        service: Some(service.clone()),
        workspace: Some(ws_b.clone()),
    };
    let scope_c = ScopeStamp {
        request: 3,
        service: Some(service),
        workspace: Some(ws_c.clone()),
    };

    let pub_a = GitPublication {
        view: GitView {
            scope: Some(GitScope {
                workspace: ws_a.clone(),
                request: 1,
                incarnation: 1,
            }),
            ..GitView::default()
        },
        summaries: HashMap::new(),
    };
    assert!(handle.publish_for_test(scope_a.clone(), pub_a));
    binding.poll(&scope_a);
    assert_eq!(
        binding.state.view().scope.as_ref().map(|s| &s.workspace),
        Some(&ws_a)
    );

    let summary_b = WorkspaceGitSummary {
        branch: Some("feat/b".to_owned()),
        worktree: std::path::PathBuf::from("/repo-b"),
        linked_worktree: false,
    };
    let pub_b = GitPublication {
        view: GitView {
            scope: Some(GitScope {
                workspace: ws_b.clone(),
                request: 2,
                incarnation: 1,
            }),
            ..GitView::default()
        },
        summaries: HashMap::from([(ws_b.clone(), summary_b)]),
    };
    assert!(handle.publish_for_test(scope_b.clone(), pub_b));

    // Poll on scope A consumes B's publication for global summaries while keeping A's view.
    binding.poll(&scope_a);
    assert_eq!(
        binding.state.view().scope.as_ref().map(|s| &s.workspace),
        Some(&ws_a)
    );
    assert_eq!(
        binding
            .state
            .summaries()
            .get(&ws_b)
            .and_then(|s| s.branch.as_deref()),
        Some("feat/b")
    );

    // Switching UI to scope B re-hydrates B's view from Publisher::snapshot_for_scope.
    binding.poll(&scope_b);
    assert_eq!(
        binding.state.view().scope.as_ref().map(|s| &s.workspace),
        Some(&ws_b)
    );

    // Equal value published under a new ScopeStamp (C) must NOT be deduplicated away.
    let empty_pub = GitPublication::default();
    assert!(handle.publish_for_test(scope_b.clone(), empty_pub.clone()));
    assert!(!handle.publish_for_test(scope_b.clone(), empty_pub.clone()));
    assert!(handle.publish_for_test(scope_c.clone(), empty_pub));

    // Re-publish B right before switching to C: polling C clears B's view instead of leaking it.
    let stale_b = GitPublication {
        view: GitView {
            scope: Some(GitScope {
                workspace: ws_b.clone(),
                request: 2,
                incarnation: 1,
            }),
            ..GitView::default()
        },
        summaries: HashMap::from([(
            ws_c.clone(),
            WorkspaceGitSummary {
                branch: Some("main-c".to_owned()),
                worktree: std::path::PathBuf::from("/repo-c"),
                linked_worktree: false,
            },
        )]),
    };
    assert!(handle.publish_for_test(scope_b, stale_b));
    binding.poll(&scope_c);
    assert!(
        binding.state.view().scope.is_none(),
        "stale B view must be cleared when switching to C"
    );
    assert_eq!(
        binding
            .state
            .summaries()
            .get(&ws_c)
            .and_then(|s| s.branch.as_deref()),
        Some("main-c")
    );
}

#[test]
fn poll_retains_view_across_link_lost_and_clears_on_workspace_switch() {
    use super::worker::GitBinding;
    use crate::{
        plugin::{GitHandle, GitPublication},
        reader::{GitPresence, GitScope, GitView},
    };

    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();

    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(1)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: std::env::temp_dir(),
    };
    let handle = GitHandle::for_test(env);
    let binding = GitBinding::new(Some(handle.clone()), &nsh_core::prelude::Owner::current());

    let backend_id = BackendId::parse("local").unwrap();
    let service = ServiceId {
        backend: backend_id.clone(),
        epoch: 1,
    };
    let ws_a = WorkspaceKey {
        backend: backend_id.clone(),
        workspace: WorkspaceId::new(),
    };
    let ws_b = WorkspaceKey {
        backend: backend_id,
        workspace: WorkspaceId::new(),
    };
    let online_a = ScopeStamp {
        request: 1,
        service: Some(service.clone()),
        workspace: Some(ws_a.clone()),
    };
    let offline_a = ScopeStamp {
        request: 2,
        service: None,
        workspace: Some(ws_a.clone()),
    };
    let scope_b = ScopeStamp {
        request: 3,
        service: Some(service),
        workspace: Some(ws_b),
    };

    let pub_a = GitPublication {
        view: GitView {
            presence: GitPresence::Repository,
            scope: Some(GitScope {
                workspace: ws_a.clone(),
                request: 1,
                incarnation: 1,
            }),
            ..GitView::default()
        },
        summaries: HashMap::new(),
    };
    assert!(handle.publish_for_test(online_a.clone(), pub_a));
    binding.poll(&online_a);
    assert_eq!(binding.state.view().presence, GitPresence::Repository);
    assert_eq!(
        binding.state.view().scope.as_ref().map(|s| &s.workspace),
        Some(&ws_a)
    );

    // Same-workspace disconnect with request bump keeps cached GitView visible.
    binding.poll(&offline_a);
    assert_eq!(binding.state.view().presence, GitPresence::Repository);
    assert_eq!(
        binding.state.view().scope.as_ref().map(|s| &s.workspace),
        Some(&ws_a)
    );

    // Switching to another workspace still clears the cached view.
    binding.poll(&scope_b);
    assert!(binding.state.view().scope.is_none());
    assert_eq!(binding.state.view().presence, GitPresence::Unknown);
}

#[test]
fn git_overview_demand_survives_tab_hide_and_drops_on_close() {
    use nsh_core::prelude::signal;

    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();

    let plugin = GitPlugin::new();
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();

    let demands = DemandLedger::default();
    let has_demand = || {
        demands
            .snapshot()
            .with(|keys| keys.iter().any(|k| k.namespace == "git_overview"))
    };

    let visible = signal(true);
    let mut snap = snapshot();
    snap.visible = computed(move || visible.get());
    let mut deps = HostDependencies::new(Rc::new(|_| {}));
    deps.demands = demands.clone();
    let drawer = registry.provider(GIT_DRAWER_KIND).unwrap().instantiate(
        ResourceKey::new(GIT_DRAWER_KIND, "drawer"),
        HostBridge::new(snap, deps),
    );

    assert!(has_demand());
    visible.set(false);
    assert!(
        has_demand(),
        "hiding the Git drawer tab while the drawer stays open must keep git_overview demand warm"
    );
    drop(drawer);
    assert!(
        !has_demand(),
        "closing/disposing the Git drawer instance must release git_overview demand"
    );

    let tiling_visible = signal(true);
    let mut tiling_snap = snapshot();
    tiling_snap.visible = computed(move || tiling_visible.get());
    let mut tiling_deps = HostDependencies::new(Rc::new(|_| {}));
    tiling_deps.demands = demands.clone();
    let tiling = registry.provider(GIT_KIND).unwrap().instantiate(
        ResourceKey::new(GIT_KIND, "ws"),
        HostBridge::new(tiling_snap, tiling_deps),
    );
    assert!(has_demand());
    tiling_visible.set(false);
    assert!(has_demand());
    drop(tiling);
    assert!(!has_demand());
}

fn test_workspace(backend: &str) -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse(backend).unwrap(),
        workspace: WorkspaceId::new(),
    }
}

fn test_repository() -> GitRepository {
    GitRepository {
        common_directory: "/repo/.git".into(),
        git_directory: "/repo/.git".into(),
        worktree_root: "/repo".into(),
        workspace_root: "/repo".into(),
    }
}

fn test_target(workspace: &WorkspaceKey) -> GitCommitTarget {
    let _ = test_repository();
    GitCommitTarget {
        service: ServiceId {
            backend: workspace.backend.clone(),
            epoch: 1,
        },
        workspace: workspace.clone(),
        repository: GitRepository {
            common_directory: "/repo/.git".into(),
            git_directory: "/repo/.git".into(),
            worktree_root: "/repo".into(),
            workspace_root: "/repo".into(),
        },
        commit: GitCommit {
            oid: "0123456789abcdef0123456789abcdef01234567".into(),
            parents: Vec::new(),
            author: "Ada".into(),
            committed_at: 0,
            subject: "detail subject".into(),
        },
        range_base: None,
    }
}

#[test]
fn pane_navigation_retargets_detail_and_keeps_tab_state_after_scope_clear() {
    use crate::{pane::GitPaneView, reader::GitScope};

    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();

    let workspace = test_workspace("backend");
    let state = super::GitState::new(&nsh_core::prelude::Owner::current());
    state.panes.update(&workspace, |pane| {
        pane.graph_filter.branch = Some("refs/heads/topic".into());
        pane.topology_branch = Some("refs/heads/topic".into());
        pane.topology_rail_ratio = Some(0.42);
    });
    let scope = GitScope {
        workspace: workspace.clone(),
        request: 7,
        incarnation: 2,
    };
    let mut publication = crate::plugin::GitPublication::default();
    publication.view.scope = Some(scope.clone());
    state.apply_frame(publication, true);

    let target = test_target(&workspace);
    assert!(super::admit_pane_navigation(
        &state,
        &scope,
        Some(target.clone())
    ));
    let pane = state.panes.state(&workspace);
    assert_eq!(pane.view, GitPaneView::Graph);
    assert_eq!(pane.selected.as_ref(), Some(&target));

    // Re-entering with no target only focuses the pane; it keeps the view.
    assert!(super::admit_pane_navigation(&state, &scope, None));
    let pane = state.panes.state(&workspace);
    assert_eq!(pane.view, GitPaneView::Graph);
    assert_eq!(pane.selected.as_ref(), Some(&target));
    assert!(super::admit_pane_navigation(
        &state,
        &scope,
        Some(target.clone())
    ));

    // Clearing the live view (workspace focus moved elsewhere) never clears
    // the feature-owned pane selection or preferences.
    state.clear_view();
    let pane = state.panes.state(&workspace);
    assert_eq!(pane.view, GitPaneView::Graph);
    assert_eq!(pane.selected.as_ref(), Some(&target));
    assert_eq!(
        pane.graph_filter.branch.as_deref(),
        Some("refs/heads/topic")
    );
    assert_eq!(pane.topology_branch.as_deref(), Some("refs/heads/topic"));
    assert_eq!(pane.topology_rail_ratio, Some(0.42));

    let other = test_workspace("backend");
    assert_eq!(
        state.panes.state(&other),
        crate::pane::GitPaneState::default()
    );
}

#[test]
fn bridge_drawer_observes_distinct_worktrees_and_reports_presence_states() {
    use crate::{
        bridge::MorinoGit,
        plugin::{GitHandle, GitPublication},
        reader::{GitPresence, GitScope, GitView},
    };

    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();

    let ws_main = test_workspace("local");
    let ws_wt = test_workspace("local");
    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(1)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: std::env::temp_dir(),
    };
    let (handle, mut rx) = GitHandle::for_test_with_rx(env);
    let binding =
        super::worker::GitBinding::new(Some(handle), &nsh_core::prelude::Owner::current());
    let demands = DemandLedger::default();
    crate::bridge::install_runtime(binding.clone(), demands.clone());

    assert!(MorinoGit::acquire_demand("drawer-1".to_owned()));
    assert!(
        demands
            .snapshot()
            .with(|keys| keys.iter().any(|k| k.namespace == "git_overview"))
    );

    // 1. Main worktree snapshot.
    binding.state.apply_snapshot(GitPublication {
        view: GitView {
            presence: GitPresence::Repository,
            scope: Some(GitScope {
                workspace: ws_main.clone(),
                request: 1,
                incarnation: 1,
            }),
            ..Default::default()
        },
        summaries: HashMap::new(),
    });
    let main_key = serde_json::to_string(&ws_main).unwrap();
    let res: serde_json::Value = serde_json::from_str(&MorinoGit::submit_action_json(
        Some(main_key.clone()),
        r#"{"type":"observe"}"#.to_owned(),
    ))
    .unwrap();
    assert_eq!(res["ok"], true);
    let intent_main = rx.try_recv().expect("main observe intent");
    assert_eq!(intent_main.scope.workspace, ws_main);
    assert!(matches!(
        intent_main.action,
        crate::reader::GitAction::Observe
    ));

    // 2. Switching to a second linked worktree of the same repository submits independently.
    binding.state.apply_snapshot(GitPublication {
        view: GitView {
            presence: GitPresence::Repository,
            scope: Some(GitScope {
                workspace: ws_wt.clone(),
                request: 1,
                incarnation: 2,
            }),
            ..Default::default()
        },
        summaries: HashMap::new(),
    });
    let wt_key = serde_json::to_string(&ws_wt).unwrap();
    let res: serde_json::Value = serde_json::from_str(&MorinoGit::submit_action_json(
        Some(wt_key.clone()),
        r#"{"type":"observe"}"#.to_owned(),
    ))
    .unwrap();
    assert_eq!(res["ok"], true);
    let intent_wt = rx.try_recv().expect("worktree observe intent");
    assert_eq!(intent_wt.scope.workspace, ws_wt);
    assert!(matches!(
        intent_wt.action,
        crate::reader::GitAction::Observe
    ));

    // 3. Stale workspace key is refused.
    let stale: serde_json::Value = serde_json::from_str(&MorinoGit::submit_action_json(
        Some(main_key),
        r#"{"type":"observe"}"#.to_owned(),
    ))
    .unwrap();
    assert_eq!(stale["ok"], false);

    // 4. Absent and Failed presence states project cleanly.
    binding.state.apply_snapshot(GitPublication {
        view: GitView {
            presence: GitPresence::Absent,
            scope: Some(GitScope {
                workspace: ws_wt.clone(),
                request: 1,
                incarnation: 2,
            }),
            ..Default::default()
        },
        summaries: HashMap::new(),
    });
    let absent: serde_json::Value =
        serde_json::from_str(&MorinoGit::snapshot_json(Some(wt_key.clone()), None)).unwrap();
    assert_eq!(absent["presence"]["kind"], "absent");
    assert_eq!(absent["setupStep"], "init");

    binding.state.apply_snapshot(GitPublication {
        view: GitView {
            presence: GitPresence::Failed,
            error: Some("git read failed".into()),
            scope: Some(GitScope {
                workspace: ws_wt,
                request: 1,
                incarnation: 2,
            }),
            ..Default::default()
        },
        summaries: HashMap::new(),
    });
    let failed: serde_json::Value =
        serde_json::from_str(&MorinoGit::snapshot_json(Some(wt_key), None)).unwrap();
    assert_eq!(failed["presence"]["kind"], "failed");
    assert_eq!(failed["error"], "git read failed");

    assert!(MorinoGit::release_demand("drawer-1".to_owned()));
    crate::bridge::clear_runtime();
    let _ = GitStatus {
        head: GitHead {
            branch: Some("main".into()),
            oid: None,
            upstream: None,
            ahead: None,
            behind: None,
        },
        paths: Vec::<GitPathStatus>::new(),
    };
}
