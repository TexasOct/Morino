use std::{cell::RefCell, rc::Rc};

use morino_api::{BackendId, ServiceId, SessionKey, WorkspaceKey};
use morino_domain::{
    RuntimeState, SessionId, settings::locale::SupportedLocale, workspace::WorkspaceId,
};
use morino_i18n::I18n;
use morino_ui_core::runtime::scope::ScopeStamp;
use morino_ui_sessions::surface::SessionsPlugin;
use morino_ui_surface::{
    frame::{FrameServices, FrameState, WorkspaceFrame},
    plugin::{
        HostCommand, HostSnapshot, MountMode, PanelDescriptor, PanelInstance, PanelProvider,
        PluginRegistry, ResourceKey, SurfaceSlot,
    },
};
use nsh_core::prelude::*;

use super::*;
use crate::core::client::{HostUiSignals, with_headless_runtime};

fn seeded_environment(
    sessions: &[(SessionKey, &str, RuntimeState)],
) -> (
    WorkspaceKey,
    ScopeStamp,
    SessionsPlugin,
    PluginRegistry,
    SnapshotSignals,
) {
    let workspace = WorkspaceKey {
        backend: BackendId::parse("backend").unwrap(),
        workspace: WorkspaceId::parse("project").unwrap(),
    };
    let scope = ScopeStamp {
        request: 7,
        service: Some(ServiceId {
            backend: workspace.backend.clone(),
            epoch: 1,
        }),
        workspace: Some(workspace.clone()),
    };
    let plugin = SessionsPlugin::new();
    plugin.seed_test_sessions(
        scope.clone(),
        sessions
            .iter()
            .map(|(key, title, runtime)| (key.clone(), (*title).to_owned(), runtime.clone()))
            .collect(),
        true,
    );
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let signals = SnapshotSignals::new(workspace.clone());
    (workspace, scope, plugin, registry, signals)
}

struct SnapshotSignals {
    locale_cell: Rc<RefCell<I18n>>,
    snapshot: HostSnapshot,
}

impl SnapshotSignals {
    fn new(workspace: WorkspaceKey) -> Self {
        let locale_cell = Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)));
        let locale = signal_with(locale_cell.clone(), SignalEquals::Never).read_only();
        let mut snapshot = HostSnapshot::new(locale);
        snapshot.compact = computed(|| false);
        snapshot.single_pane = computed(|| false);
        snapshot.keyboard_visible = computed(|| false);
        snapshot.window_foreground = computed(|| true);
        snapshot.connected = computed(|| true);
        let workspace_scope = serde_json::to_string(&workspace).unwrap();
        snapshot.workspace_id = computed(move || Some(workspace_scope.clone()));
        Self {
            locale_cell,
            snapshot,
        }
    }
}

#[test]
fn rust_frame_and_shared_surface_sessions_actions_reach_the_same_state() {
    use morino_ui_sessions::window::identity;
    use morino_ui_surface::plugin::PlacementHint;

    with_headless_runtime(|| {
        let first = SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("backend").unwrap(),
                workspace: WorkspaceId::parse("project").unwrap(),
            },
            session: SessionId::new("parity-a"),
        };
        let second = SessionKey {
            session: SessionId::new("parity-b"),
            ..first.clone()
        };
        let sessions = [
            (first.clone(), "Parity A", RuntimeState::Running),
            (second.clone(), "Parity B", RuntimeState::Running),
        ];
        let (workspace, scope, plugin_r, registry_r, signals_r) = seeded_environment(&sessions);
        let (_workspace_s, _scope_s, plugin_s, registry_s, signals_s) =
            seeded_environment(&sessions);
        let res_first = identity::resource(&first);
        let res_second = identity::resource(&second);

        // Direct Rust-host actions on FrameState: the shell layout restores
        // the primary workspace resources with the same placement policy.
        let mut rust_state = FrameState::new(
            registry_r,
            signals_r.snapshot,
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        rust_state
            .open_panel(
                SurfaceSlot::Tiling,
                res_first.clone(),
                PlacementHint::ActivePane,
            )
            .unwrap();
        rust_state
            .open_panel(
                SurfaceSlot::Tiling,
                res_second.clone(),
                PlacementHint::NewStage,
            )
            .unwrap();
        rust_state.focus_resource(&res_first).unwrap();
        let rust_first_key = rust_state
            .instance_for_resource(&res_first)
            .unwrap()
            .key
            .clone();
        let rust_second_key = rust_state
            .instance_for_resource(&res_second)
            .unwrap()
            .key
            .clone();

        // TSX-host actions through the shared SurfaceCore projection.
        let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
            registry_s,
            signals_s.snapshot,
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        ))));
        let core = SurfaceCore::new(frame.clone(), signals_s.locale_cell.clone());
        let switched =
            core.switch_workspace_layout(Some(serde_json::to_string(&workspace).unwrap()));
        assert!(switched.ok);
        let first_panel = switched
            .panels
            .iter()
            .find(|panel| panel.resource_key == res_first.to_string())
            .unwrap()
            .id
            .clone();
        let second_panel = switched
            .panels
            .iter()
            .find(|panel| panel.resource_key == res_second.to_string())
            .unwrap()
            .id
            .clone();

        // Same initial focus/visibility and reading demand on both hosts.
        let rust_facts = rust_state.instance_facts(&rust_first_key);
        let shared_facts = {
            let borrowed = frame.borrow();
            borrowed.state().instance_facts(&rust_first_key)
        };
        assert_eq!(rust_facts.visible, shared_facts.visible);
        assert_eq!(rust_facts.focused, shared_facts.focused);
        let rust_demands = rust_state
            .demands()
            .snapshot()
            .get_untracked()
            .into_iter()
            .filter(|demand| demand.namespace == "session_reading")
            .collect::<std::collections::BTreeSet<_>>();
        let shared_demands = frame
            .borrow()
            .state()
            .demands()
            .snapshot()
            .get_untracked()
            .into_iter()
            .filter(|demand| demand.namespace == "session_reading")
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(rust_demands, shared_demands);

        // Same tab switch result on both hosts.
        rust_state.focus_resource(&res_second).unwrap();
        core.apply_action(
            "activate_panel",
            &serde_json::json!({"panelId": second_panel}),
        );
        let rust_facts = rust_state.instance_facts(&rust_second_key);
        let shared_facts = frame.borrow().state().instance_facts(&rust_second_key);
        assert_eq!(rust_facts.visible, shared_facts.visible);
        assert_eq!(rust_facts.focused, shared_facts.focused);
        rust_state.focus_resource(&res_first).unwrap();
        core.apply_action(
            "activate_panel",
            &serde_json::json!({"panelId": first_panel}),
        );

        // Same close-confirmation prompt for the running session.
        rust_state.request_close_resource(&res_first).unwrap();
        let rust_prompt = rust_state.close_queue().summary().unwrap();
        assert!(core.request_close_panel(&first_panel));
        let shared_close = core.snapshot().close;
        assert!(shared_close.awaiting);
        let rendered_title = signals_s
            .locale_cell
            .borrow_mut()
            .render(&rust_prompt.title);
        assert_eq!(shared_close.title, rendered_title);
        rust_state.cancel_close();
        assert!(core.cancel_close());
        assert!(
            core.snapshot()
                .panels
                .iter()
                .any(|panel| panel.id == first_panel)
        );

        // The authoritative snapshot omits the second session: both hosts
        // receive the same RetirePanel command and remove the same panel.
        plugin_r.seed_test_sessions(
            scope.clone(),
            vec![(first.clone(), "Parity A".to_owned(), RuntimeState::Running)],
            true,
        );
        plugin_s.seed_test_sessions(
            _scope_s,
            vec![(first.clone(), "Parity A".to_owned(), RuntimeState::Running)],
            true,
        );
        let rust_retire = rust_state
            .drain_host_commands()
            .into_iter()
            .find_map(|command| match command {
                HostCommand::RetirePanel(resource) => Some(resource.to_string()),
                _ => None,
            });
        let shared_retire = frame
            .borrow_mut()
            .state_mut()
            .drain_host_commands()
            .into_iter()
            .find_map(|command| match command {
                HostCommand::RetirePanel(resource) => Some(resource.to_string()),
                _ => None,
            });
        assert_eq!(
            rust_retire.as_deref(),
            Some(res_second.to_string().as_str())
        );
        assert_eq!(shared_retire, rust_retire);
        rust_state.retire_resource(&res_second).unwrap();
        assert!(
            core.apply_action(
                "retire_panel",
                &serde_json::json!({"panelId": second_panel}),
            )
            .ok
        );
        let rust_remaining = rust_state
            .instances()
            .map(|instance| instance.key.resource.to_string())
            .collect::<std::collections::BTreeSet<_>>();
        let shared_remaining = core
            .snapshot()
            .panels
            .into_iter()
            .map(|panel| panel.resource_key)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(rust_remaining, shared_remaining);
    });
}

#[test]
fn shared_surface_syncs_provider_tab_title_changes() {
    use morino_ui_sessions::window::identity;

    with_headless_runtime(|| {
        let key = SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("backend").unwrap(),
                workspace: WorkspaceId::parse("project").unwrap(),
            },
            session: SessionId::new("titled"),
        };
        let (workspace, scope, plugin, registry, signals) =
            seeded_environment(&[(key.clone(), "First title", RuntimeState::Running)]);
        let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
            registry,
            signals.snapshot,
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        ))));
        let core = SurfaceCore::new(frame.clone(), signals.locale_cell.clone());
        let switched =
            core.switch_workspace_layout(Some(serde_json::to_string(&workspace).unwrap()));
        assert!(switched.ok);
        let host_ui = HostUiSignals::new_headless();
        core.refresh(&host_ui);
        let first = core.snapshot();
        assert_eq!(first.panels.len(), 1);
        assert_eq!(
            first.panels[0].resource_key,
            identity::resource(&key).to_string()
        );
        assert_eq!(first.panels[0].title, "First title");

        plugin.seed_test_sessions(
            scope,
            vec![(
                key.clone(),
                "Renamed title".to_owned(),
                RuntimeState::Running,
            )],
            true,
        );
        core.refresh(&host_ui);
        let renamed = core.snapshot();
        assert_eq!(renamed.panels[0].title, "Renamed title");
    });
}

#[test]
fn fresh_workspace_uses_primary_empty_then_hydrates_created_session() {
    use morino_ui_sessions::window::identity;

    with_headless_runtime(|| {
        let key = SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("backend").unwrap(),
                workspace: WorkspaceId::parse("project").unwrap(),
            },
            session: SessionId::new("first"),
        };
        let (workspace, scope, plugin, registry, signals) = seeded_environment(&[]);
        let workspace_scope = serde_json::to_string(&workspace).unwrap();
        let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
            registry,
            signals.snapshot,
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        ))));
        let core = SurfaceCore::new(frame.clone(), signals.locale_cell.clone());
        let switched = core.switch_workspace_layout(Some(workspace_scope.clone()));
        assert!(switched.ok);
        assert!(switched.panels.is_empty());
        // Sessions empty-workspace draft is rendered by TSX `renderEmpty` (`SessionDraftEmpty`),
        // so the Rust frame no longer mounts a `primary_empty` element.
        assert!(frame.borrow().state().primary_empty().is_none());

        core.persist_live_layout();
        let (_, layouts) = core.load_layout_documents();
        let document = layouts.get(&workspace_scope).unwrap();
        assert!(
            document
                .stages
                .iter()
                .flat_map(|stage| stage.panes.iter())
                .all(|pane| pane.items.is_empty())
        );
        assert!(document.panes.iter().all(|pane| pane.items.is_empty()));

        plugin.seed_test_sessions(
            scope,
            vec![(key.clone(), "First".to_owned(), RuntimeState::Running)],
            true,
        );
        let host_ui = HostUiSignals::new_headless();
        core.refresh(&host_ui);
        let hydrated = core.snapshot();
        assert_eq!(hydrated.panels.len(), 1);
        assert_eq!(
            hydrated.panels[0].resource_key,
            identity::resource(&key).to_string()
        );
    });
}

#[test]
fn shared_window_close_preserves_panels_and_tracks_confirm_cancel() {
    with_headless_runtime(|| {
        let workspace = WorkspaceKey {
            backend: BackendId::parse("backend").unwrap(),
            workspace: WorkspaceId::parse("project").unwrap(),
        };
        let first = SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new("win-a"),
        };
        let second = SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new("win-b"),
        };
        let sessions = [
            (first, "Window A", RuntimeState::Running),
            (second, "Window B", RuntimeState::Running),
        ];
        let (workspace, _scope, _plugin, registry, signals) = seeded_environment(&sessions);
        let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
            registry,
            signals.snapshot,
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        ))));
        let core = SurfaceCore::new(frame, signals.locale_cell.clone());
        let switched =
            core.switch_workspace_layout(Some(serde_json::to_string(&workspace).unwrap()));
        assert!(switched.ok);
        assert_eq!(switched.panels.len(), 2);

        assert_eq!(core.request_window_close("closeWindow"), 1);
        let pending = core.snapshot().close;
        assert!(pending.awaiting);
        assert_eq!(pending.entries.len(), 2);
        assert!(pending.entries.iter().all(|entry| !entry.remove_panel));
        assert!(!pending.title.is_empty());
        assert!(!pending.items.is_empty());
        assert!(core.confirm_close());
        assert_eq!(core.take_window_close_result(), 1);
        assert_eq!(core.snapshot().panels.len(), 2);

        assert_eq!(core.request_window_close("quitClient"), 1);
        assert!(core.cancel_close());
        assert_eq!(core.take_window_close_result(), -1);
        assert_eq!(core.snapshot().panels.len(), 2);
    });
}

#[test]
fn shared_surface_projects_sessions_demand_close_and_retire_panel() {
    with_headless_runtime(|| {
        let workspace = WorkspaceKey {
            backend: BackendId::parse("backend").unwrap(),
            workspace: WorkspaceId::parse("project").unwrap(),
        };
        let first = SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new("s1"),
        };
        let second = SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new("s2"),
        };
        let scope = ScopeStamp {
            request: 7,
            service: Some(ServiceId {
                backend: workspace.backend.clone(),
                epoch: 1,
            }),
            workspace: Some(workspace.clone()),
        };
        let first_resource = format!("session:{}", serde_json::to_string(&first).unwrap());
        let second_resource = format!("session:{}", serde_json::to_string(&second).unwrap());

        let plugin = SessionsPlugin::new();
        plugin.seed_test_sessions(
            scope.clone(),
            vec![
                (first.clone(), "Build".to_owned(), RuntimeState::Running),
                (second.clone(), "Review".to_owned(), RuntimeState::Running),
            ],
            true,
        );

        let locale_cell = Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)));
        let locale = signal_with(locale_cell.clone(), SignalEquals::Never).read_only();
        let mut snapshot = HostSnapshot::new(locale);
        snapshot.compact = computed(|| false);
        snapshot.single_pane = computed(|| false);
        snapshot.keyboard_visible = computed(|| false);
        snapshot.window_foreground = computed(|| true);
        snapshot.connected = computed(|| true);
        let workspace_scope = serde_json::to_string(&workspace).unwrap();
        snapshot.workspace_id = computed(move || Some(workspace_scope.clone()));

        let mut registry = PluginRegistry::new();
        registry.install(&plugin).unwrap();
        let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
            registry,
            snapshot,
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        ))));
        let core = SurfaceCore::new(frame.clone(), locale_cell.clone());

        let switched =
            core.switch_workspace_layout(Some(serde_json::to_string(&workspace).unwrap()));
        assert!(switched.ok);
        assert_eq!(switched.panels.len(), 2);
        let resources: Vec<_> = switched
            .panels
            .iter()
            .map(|panel| panel.resource_key.clone())
            .collect();
        assert!(resources.contains(&first_resource));
        assert!(resources.contains(&second_resource));

        // Discovery comes from the real session provider projection.
        let host_ui = HostUiSignals::new_headless();
        core.refresh(&host_ui);
        let discovered = core.workspace_resources("session");
        assert_eq!(discovered.len(), 2);
        assert!(discovered.iter().any(|item| item.title == "Build"));
        assert!(discovered.iter().any(|item| item.title == "Review"));

        // The active session panel holds its reading demand; switching tabs
        // through SurfaceCore updates focus/visibility and the demand set.
        let first_panel = switched
            .panels
            .iter()
            .find(|panel| panel.resource_key == first_resource)
            .unwrap()
            .id
            .clone();
        let second_panel = switched
            .panels
            .iter()
            .find(|panel| panel.resource_key == second_resource)
            .unwrap()
            .id
            .clone();
        let first_key = serde_json::to_string(&first).unwrap();
        let second_key = serde_json::to_string(&second).unwrap();
        core.apply_action(
            "activate_panel",
            &serde_json::json!({"panelId": second_panel}),
        );
        let demands = frame.borrow().state().demands().snapshot().get_untracked();
        assert!(demands.iter().any(|demand| {
            demand.namespace == "session_reading" && demand.target == second_key
        }));
        assert!(
            !demands.iter().any(|demand| {
                demand.namespace == "session_reading" && demand.target == first_key
            })
        );
        core.apply_action(
            "activate_panel",
            &serde_json::json!({"panelId": first_panel}),
        );
        let demands = frame.borrow().state().demands().snapshot().get_untracked();
        assert!(
            demands.iter().any(|demand| {
                demand.namespace == "session_reading" && demand.target == first_key
            })
        );

        // Running sessions close with the provider's confirmation prompt.
        assert!(core.request_close_panel(&first_panel));
        let pending = core.snapshot();
        assert!(pending.close.awaiting);
        assert!(!pending.close.needs_decision);
        assert!(!pending.close.title.is_empty());
        assert!(pending.panels.iter().any(|panel| panel.id == first_panel));
        assert!(core.cancel_close());
        let cancelled = core.snapshot();
        assert!(!cancelled.close.awaiting);
        assert!(cancelled.panels.iter().any(|panel| panel.id == first_panel));

        // Authoritative snapshot removes the second session: the provider
        // emits RetirePanel through the shared HostCommand queue.
        plugin.seed_test_sessions(
            scope,
            vec![(first, "Build".to_owned(), RuntimeState::Running)],
            true,
        );
        let commands = frame.borrow_mut().state_mut().drain_host_commands();
        let retire = commands.into_iter().find_map(|command| match command {
            HostCommand::RetirePanel(resource) => Some(resource.to_string()),
            _ => None,
        });
        assert_eq!(retire.as_deref(), Some(second_resource.as_str()));
        assert!(
            core.apply_action(
                "retire_panel",
                &serde_json::json!({"panelId": second_panel}),
            )
            .ok
        );
        let after_retire = core.snapshot();
        assert!(
            after_retire
                .panels
                .iter()
                .all(|panel| panel.id != second_panel)
        );
        assert!(
            after_retire
                .panels
                .iter()
                .any(|panel| panel.id == first_panel)
        );
    });
}

#[test]
fn right_drawer_does_not_leak_into_panels_and_close_disposes_instance() {
    struct TestDrawerProvider;
    impl PanelProvider for TestDrawerProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("morino.files", SurfaceSlot::RightDrawer, MountMode::Inline)
                .with_drawer(morino_ui_surface::plugin::DrawerSpec::new(
                    "morino.files",
                    morino_i18n::message::MessageId::WorkspacePanelOptions,
                    "files",
                    10,
                ))
        }

        fn instantiate(
            &self,
            _resource: ResourceKey,
            _host: morino_ui_surface::plugin::HostBridge,
        ) -> Box<dyn PanelInstance> {
            struct Instance;
            impl PanelInstance for Instance {
                fn mount(&self) -> nsh_core::prelude::AnyElement {
                    nsh_core::prelude::view().into_element()
                }
            }
            Box::new(Instance)
        }
    }

    crate::core::client::with_headless_runtime(|| {
        let locale_cell = Rc::new(RefCell::new(morino_i18n::I18n::new(
            morino_domain::settings::locale::SupportedLocale::EnUs,
        )));
        let locale = nsh_core::prelude::signal_with(
            locale_cell.clone(),
            nsh_core::prelude::SignalEquals::Never,
        )
        .read_only();
        let mut registry = PluginRegistry::new();
        registry
            .register_provider(Rc::new(TestDrawerProvider))
            .expect("register drawer provider");
        let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
            registry,
            morino_ui_surface::plugin::HostSnapshot::new(locale),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        ))));
        let core = SurfaceCore::new(frame.clone(), locale_cell);

        let opened = core.apply_action(
            "set_active_drawer",
            &serde_json::json!({ "drawerId": "files-drawer" }),
        );
        assert_eq!(opened.active_drawer_id, "files-drawer");
        assert!(
            opened
                .panels
                .iter()
                .all(|panel| panel.kind != "morino.files"),
            "RightDrawer instance must not leak into CoreSurfaceSnapshot.panels"
        );
        assert!(
            frame
                .borrow()
                .state()
                .instance_for_resource(&ResourceKey::new("morino.files", "drawer"))
                .is_some(),
            "drawer instance should be instantiated on FrameState"
        );

        // Redundant set_active_drawer keeps the exact same drawer instance active.
        let again = core.apply_action(
            "set_active_drawer",
            &serde_json::json!({ "drawerId": "files-drawer" }),
        );
        assert_eq!(again.active_drawer_id, "files-drawer");
        assert!(again.panels.is_empty());

        // close_drawer disposes the instance while retaining last active drawer id.
        let closed = core.apply_action("close_drawer", &serde_json::json!({}));
        assert_eq!(closed.active_drawer_id, "files-drawer");
        assert!(
            frame
                .borrow()
                .state()
                .instance_for_resource(&ResourceKey::new("morino.files", "drawer"))
                .is_none(),
            "close_drawer must dispose RightDrawer instance"
        );
    });
}

#[test]
fn switching_workspace_layout_bumps_drawer_version_and_restores_active_drawer() {
    use morino_ui_surface::plugin::{
        DrawerSpec, MountMode, PanelDescriptor, PanelInstance, PanelProvider,
    };

    struct Instance;
    impl PanelInstance for Instance {
        fn mount(&self) -> nsh_core::prelude::AnyElement {
            nsh_core::prelude::IntoElement::into_element(nsh_core::prelude::view())
        }
    }

    struct TestDrawerProvider {
        kind: &'static str,
        order: i32,
    }
    impl PanelProvider for TestDrawerProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new(self.kind, SurfaceSlot::RightDrawer, MountMode::Inline)
                .with_drawer(DrawerSpec::new(
                    self.kind,
                    morino_i18n::message::MessageId::WorkspacePanelOptions,
                    "files",
                    self.order,
                ))
        }

        fn instantiate(
            &self,
            _resource: ResourceKey,
            _host: morino_ui_surface::plugin::HostBridge,
        ) -> Box<dyn PanelInstance> {
            Box::new(Instance)
        }
    }

    #[nsh_core::prelude::component]
    fn Probe() -> impl nsh_core::prelude::IntoElement {
        let core = crate::core::client::ClientCore::ensure_surface();
        let mut registry = PluginRegistry::new();
        registry
            .register_provider(Rc::new(TestDrawerProvider {
                kind: "morino.files",
                order: 10,
            }))
            .expect("register files drawer provider");
        registry
            .register_provider(Rc::new(TestDrawerProvider {
                kind: "morino.git",
                order: 20,
            }))
            .expect("register git drawer provider");
        let locale_cell = Rc::new(RefCell::new(morino_i18n::I18n::new(
            morino_domain::settings::locale::SupportedLocale::EnUs,
        )));
        let locale = nsh_core::prelude::signal_with(
            locale_cell.clone(),
            nsh_core::prelude::SignalEquals::Never,
        )
        .read_only();
        let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
            registry,
            morino_ui_surface::plugin::HostSnapshot::new(locale),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        ))));
        let surface = SurfaceCore::new(frame, locale_cell);

        let ws_a = "ws-a".to_owned();
        let ws_b = "ws-b".to_owned();
        let doc_with_drawer = |drawer_id: &str| {
            serde_json::json!({
                "schema_version": morino_ui_surface::frame::SCHEMA_VERSION,
                "tiling": { "Leaf": 0 },
                "panes": [{ "leaf_id": 0, "items": [], "selected": null }],
                "active_leaf": 0,
                "drawer": { "active_id": drawer_id, "visible": true, "width": 320.0 },
                "maximized_leaf": null,
                "stages": [{
                    "stage_id": 0,
                    "tiling": { "Leaf": 0 },
                    "panes": [{ "leaf_id": 0, "items": [], "selected": null }],
                    "active_leaf": 0,
                    "maximized_leaf": null
                }],
                "active_stage": 0
            })
        };
        let doc_a: FrameLayoutDocument =
            serde_json::from_value(doc_with_drawer("morino.files")).expect("doc_a");
        let doc_b: FrameLayoutDocument =
            serde_json::from_value(doc_with_drawer("morino.files")).expect("doc_b");
        let doc_c: FrameLayoutDocument =
            serde_json::from_value(doc_with_drawer("morino.git")).expect("doc_c");
        {
            let layouts = surface.layouts_handle();
            let mut map = layouts.borrow_mut();
            map.insert(ws_a.clone(), doc_a);
            map.insert(ws_b.clone(), doc_b);
            map.insert("ws-c".to_owned(), doc_c);
        }
        surface.layout_loaded.set(true);

        let _ = surface.switch_workspace_layout(Some(ws_a));
        let v1 = core.host_ui.drawer_version.get_untracked();
        // Switching from A (files-drawer open) to B (files-drawer saved) must bump drawer_version.
        let snap_b = surface.switch_workspace_layout(Some(ws_b));
        let v2 = core.host_ui.drawer_version.get_untracked();
        assert!(
            v2 > v1,
            "expected drawer_version bump across workspace switch with restored drawer: v1={v1}, v2={v2}"
        );
        assert_eq!(snap_b.active_drawer_id, "files-drawer");

        // Switching to C (git-drawer saved) must restore active_drawer_id to "git-drawer".
        let snap_c = surface.switch_workspace_layout(Some("ws-c".to_owned()));
        let v3 = core.host_ui.drawer_version.get_untracked();
        assert!(v3 > v2);
        assert_eq!(snap_c.active_drawer_id, "git-drawer");

        // Switching to a workspace with no saved drawer preserves the selected drawer tab.
        let snap_d = surface.switch_workspace_layout(Some("ws-d".to_owned()));
        assert_eq!(snap_d.active_drawer_id, "git-drawer");
        nsh_core::prelude::view()
    }

    let _app =
        crate::harness::Harness::new(&nsh_core::element::Root::new::<Probe>(|| ()), 400.0, 300.0);
}

#[test]
fn startup_restores_saved_layout_scope_offline_without_recreating_panels() {
    use morino_ui_sessions::window::identity;

    with_headless_runtime(|| {
        let workspace = WorkspaceKey {
            backend: BackendId::parse("backend").unwrap(),
            workspace: WorkspaceId::parse("project").unwrap(),
        };
        let workspace_scope = serde_json::to_string(&workspace).unwrap();
        let session_key = SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new("restored-session"),
        };
        let resource = identity::resource(&session_key);

        let plugin = SessionsPlugin::new();
        let mut registry = PluginRegistry::new();
        registry.install(&plugin).unwrap();

        let locale_cell = Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)));
        let locale = signal_with(locale_cell.clone(), SignalEquals::Never).read_only();
        let display_workspace_scope = signal::<Option<String>>(None);
        let display_scope_signal = display_workspace_scope;
        let mut snapshot = HostSnapshot::new(locale);
        snapshot.connected = computed(|| false);
        snapshot.workspace_id = computed(move || display_scope_signal.get());

        let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
            registry,
            snapshot,
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        ))));
        let surface = SurfaceCore::with_display_workspace_scope(
            frame.clone(),
            locale_cell.clone(),
            display_workspace_scope,
        );

        let item = serde_json::json!({
            "kind": "session",
            "key": resource.key,
            "label": "Saved Session",
        });
        let pane = serde_json::json!({
            "leaf_id": 0,
            "items": [item],
            "selected": item,
        });
        let document: FrameLayoutDocument = serde_json::from_value(serde_json::json!({
            "schema_version": morino_ui_surface::frame::SCHEMA_VERSION,
            "workspace_scope": workspace_scope,
            "tiling": { "Leaf": { "leaf_id": 0 } },
            "panes": [pane],
            "active_leaf": 0,
            "drawer": { "active_id": null, "visible": false, "width": null },
            "maximized_leaf": null,
            "stages": [{
                "stage_id": 0,
                "tiling": { "Leaf": { "leaf_id": 0 } },
                "panes": [pane],
                "active_leaf": 0,
                "maximized_leaf": null
            }],
            "active_stage": 0
        }))
        .expect("startup layout document");

        surface
            .layouts_handle()
            .borrow_mut()
            .insert(workspace_scope.clone(), document);
        *surface.saved_active_workspace.borrow_mut() = Some(workspace_scope.clone());
        surface.layout_loaded.set(true);

        assert!(surface.restore_startup_layout());
        let restored = surface.snapshot();
        assert_eq!(
            restored.active_workspace_key.as_deref(),
            Some(workspace_scope.as_str())
        );
        assert_eq!(restored.panels.len(), 1);
        let restored_panel_id = restored.panels[0].id.clone();
        let display_scope = frame
            .borrow()
            .state()
            .snapshot()
            .workspace_id
            .get_untracked();
        assert_eq!(display_scope.as_deref(), Some(workspace_scope.as_str()));
        let instance_scope = frame
            .borrow()
            .state()
            .instances()
            .next()
            .and_then(|instance| instance.key.workspace_scope.clone());
        assert_eq!(instance_scope.as_deref(), Some(workspace_scope.as_str()));

        // The authoritative selection arrives later for the same workspace and
        // must keep the already-mounted panel instance.
        let reselected = surface.switch_workspace_layout(Some(workspace_scope.clone()));
        assert_eq!(reselected.panels.len(), 1);
        assert_eq!(reselected.panels[0].id, restored_panel_id);
        assert!(!surface.provisional_startup.get());

        // Calling clear after promotion is a no-op so authoritative panels stay intact.
        surface.clear_provisional_startup_layout();
        assert_eq!(surface.snapshot().panels.len(), 1);
    });
}

#[test]
fn clear_provisional_startup_layout_clears_restored_panels_on_no_workspaces() {
    use morino_ui_sessions::window::identity;

    with_headless_runtime(|| {
        let workspace = WorkspaceKey {
            backend: BackendId::parse("backend").unwrap(),
            workspace: WorkspaceId::parse("project").unwrap(),
        };
        let workspace_scope = serde_json::to_string(&workspace).unwrap();
        let session_key = SessionKey {
            workspace,
            session: SessionId::new("provisional-session"),
        };
        let resource = identity::resource(&session_key);

        let plugin = SessionsPlugin::new();
        let mut registry = PluginRegistry::new();
        registry.install(&plugin).unwrap();

        let locale_cell = Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)));
        let locale = signal_with(locale_cell.clone(), SignalEquals::Never).read_only();
        let display_workspace_scope = signal::<Option<String>>(None);
        let display_scope_signal = display_workspace_scope;
        let mut snapshot = HostSnapshot::new(locale);
        snapshot.connected = computed(|| false);
        snapshot.workspace_id = computed(move || display_scope_signal.get());

        let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
            registry,
            snapshot,
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        ))));
        let surface = SurfaceCore::with_display_workspace_scope(
            frame,
            locale_cell,
            display_workspace_scope,
        );

        let item = serde_json::json!({
            "kind": "session",
            "key": resource.key,
            "label": "Saved Session",
        });
        let pane = serde_json::json!({
            "leaf_id": 0,
            "items": [item],
            "selected": item,
        });
        let document: FrameLayoutDocument = serde_json::from_value(serde_json::json!({
            "schema_version": morino_ui_surface::frame::SCHEMA_VERSION,
            "workspace_scope": workspace_scope,
            "tiling": { "Leaf": { "leaf_id": 0 } },
            "panes": [pane],
            "active_leaf": 0,
            "drawer": { "active_id": null, "visible": false, "width": null },
            "maximized_leaf": null,
            "stages": [{
                "stage_id": 0,
                "tiling": { "Leaf": { "leaf_id": 0 } },
                "panes": [pane],
                "active_leaf": 0,
                "maximized_leaf": null
            }],
            "active_stage": 0
        }))
        .expect("startup layout document");

        surface
            .layouts_handle()
            .borrow_mut()
            .insert(workspace_scope.clone(), document);
        *surface.saved_active_workspace.borrow_mut() = Some(workspace_scope);
        surface.layout_loaded.set(true);

        assert!(surface.restore_startup_layout());
        assert!(surface.provisional_startup.get());
        assert_eq!(surface.snapshot().panels.len(), 1);

        surface.clear_provisional_startup_layout();
        assert!(!surface.provisional_startup.get());
        assert!(surface.snapshot().active_workspace_key.is_none());
        assert!(surface.snapshot().panels.is_empty());
        assert!(display_workspace_scope.get_untracked().is_none());
    });
}
