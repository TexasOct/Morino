use std::{cell::RefCell, rc::Rc, sync::Arc};

use morino_api::{BackendId, ServiceId, SessionKey, WorkspaceKey};
use morino_domain::{
    RuntimeState, SessionId, settings::locale::SupportedLocale, workspace::WorkspaceId,
};
use morino_plugin_sdk::i18n::I18n;
use morino_ui_core::runtime::scope::ScopeStamp;
use morino_ui_surface::{
    frame::close::CloseKind,
    plugin::{
        DemandKey, GuardKind, HostBridge, HostCommand, HostDependencies, HostSnapshot, MountMode,
        PluginRegistry, SurfaceSlot,
    },
};
use nsh_core::{
    element::reactive::Runtime,
    prelude::{ReadSignal, SignalEquals, computed, signal_with},
};
use tokio::sync::Notify;

use super::{SESSION_KIND, SUBAGENTS_DRAWER_KIND, SessionsPlugin};
use crate::{
    plugin::{SessionsPublication, SessionsSlot},
    window::tab::SessionTabSnapshot,
};

fn snapshot() -> HostSnapshot {
    let locale: ReadSignal<Rc<RefCell<I18n>>> = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::default()))),
        SignalEquals::Never,
    )
    .read_only();
    let mut snap = HostSnapshot::new(locale);
    snap.bounds = computed(|| Some([0.0, 0.0, 1200.0, 800.0]));
    snap.clip_scope = computed(|| Some([0.0, 0.0, 1200.0, 800.0]));
    snap.leaf_id = computed(|| Some(0));
    snap.workspace_id = computed(|| Some("workspace".to_owned()));
    snap
}

pub(super) fn host() -> HostBridge {
    HostBridge::new(snapshot(), HostDependencies::new(Rc::new(|_| {})))
}

#[test]
fn sessions_plugin_does_not_register_subagents_right_drawer() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let mut registry = PluginRegistry::new();
    registry.install(&SessionsPlugin::new()).unwrap();
    assert!(registry.provider(SUBAGENTS_DRAWER_KIND).is_none());
    assert!(registry.descriptor(SUBAGENTS_DRAWER_KIND).is_none());
    assert!(
        registry
            .drawers()
            .into_iter()
            .all(|drawer| drawer.id != SUBAGENTS_DRAWER_KIND)
    );
}

pub(super) fn key() -> SessionKey {
    SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("sessions").unwrap(),
            workspace: WorkspaceId::parse("test").unwrap(),
        },
        session: SessionId::new("s1"),
    }
}

fn seeded() -> SessionsPlugin {
    let plugin = SessionsPlugin::new();
    let state = super::shared_state(&plugin.state);
    let key = key();
    state.scope.set(ScopeStamp {
        request: 1,
        service: Some(ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 1,
        }),
        workspace: Some(key.workspace.clone()),
    });
    let mut row = crate::reading::row::SessionRow::from_snapshot(
        &crate::controller::test_snapshot(&key),
        Default::default(),
        0,
    );
    row.incarnation = Some(1);
    row.state = RuntimeState::Running;
    row.title = "Build".into();
    state.window.store.update(|store| store.rows.push(row));
    plugin
}

#[test]
fn a_cold_session_tab_restores_its_saved_label_until_a_row_arrives() {
    use morino_domain::workspace::{SessionTabLabel, TerminalAgentKind};

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let plugin = SessionsPlugin::new();
    let state = super::shared_state(&plugin.state);
    let key = key();
    let saved = SessionTabLabel::new("Restored title", Some(TerminalAgentKind::Codex)).unwrap();
    let saved_json = serde_json::to_string(&saved).unwrap();
    let host = host().with_saved_label(Some(saved_json.clone()));
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let instance = registry
        .provider(SESSION_KIND)
        .unwrap()
        .instantiate(crate::window::identity::resource(&key), host);

    let presentation = instance.tab_presentation().unwrap();
    assert_eq!(presentation.title.get_untracked(), "Restored title");
    assert_eq!(
        instance.persisted_label().as_deref(),
        Some(saved_json.as_str())
    );

    let mut row = crate::reading::row::SessionRow::from_snapshot(
        &crate::controller::test_snapshot(&key),
        Default::default(),
        0,
    );
    row.title = "Live title".into();
    state.window.store.update(|store| store.rows.push(row));

    assert_eq!(presentation.title.get_untracked(), "Live title");
    let live = SessionTabLabel::new("Live title", Some(TerminalAgentKind::Codex)).unwrap();
    assert_eq!(
        instance.persisted_label(),
        Some(serde_json::to_string(&live).unwrap())
    );
}

#[test]
fn the_session_plugin_owns_demand_guard_and_close() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let mut registry = PluginRegistry::new();
    registry.install(&SessionsPlugin::new()).unwrap();
    let descriptor = registry.descriptor(SESSION_KIND).unwrap();
    assert_eq!(descriptor.slot, SurfaceSlot::Tiling);
    assert_eq!(descriptor.mount_mode, MountMode::RetainedLayer);
    assert!(descriptor.primary_candidate);
    assert_eq!(descriptor.close_order_weight, 10);

    let plugin = seeded();
    let host = host();
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let resource = crate::window::identity::resource(&key());
    let instance = registry
        .provider(SESSION_KIND)
        .unwrap()
        .instantiate(resource.clone(), host.clone());

    let state = super::shared_state(&plugin.state);
    let session_key = key();
    let store = state.window.store;
    let scope_sig = state.scope;
    let read_published: Rc<dyn Fn() -> crate::window::HostModel> = Rc::new(move || {
        let scope = scope_sig.get();
        store.with(|store| crate::window::HostModel {
            request: scope.request,
            connected: scope.service.is_some(),
            workspace: scope.workspace,
            service: scope.service,
            permission_submission: store.watermarks.permission,
            error: None,
            sessions: store.row(&session_key).cloned().into_iter().collect(),
        })
    });
    state.window.ensure_composer(
        &key(),
        Some(Some(1)),
        || {},
        |_| true,
        || crate::window::ComposerHostContext {
            owner: nsh_core::prelude::Owner::current(),
            read_published,
            project: Rc::new(|model, id, retired| {
                crate::window::HostModel::project(
                    model.request,
                    model.connected,
                    model.workspace.as_ref(),
                    model.service.as_ref(),
                    model.permission_submission,
                    model.error.as_deref(),
                    &model.sessions,
                    id,
                    retired,
                )
            }),
            publish_error: Rc::new(|_| {}),
            composition_ended: Rc::new(|_| {}),
            render: None,
        },
    );
    let composing = state.window.hosts.get_untracked()[0].composer.composing();
    let demand = DemandKey::new("session_reading", resource.key);
    assert_eq!(host.demands().references(&demand), 1);

    assert!(!host.guards().is_active(GuardKind::ImeComposition));
    composing.set(true);
    assert!(host.guards().is_active(GuardKind::ImeComposition));
    composing.set(false);
    assert!(!host.guards().is_active(GuardKind::ImeComposition));

    let presentation = instance.tab_presentation().unwrap();
    assert_eq!(presentation.title.get(), "Build");
    assert!(matches!(instance.close_kind(), CloseKind::Confirm(_)));
    let job = instance.begin_close().unwrap().unwrap();
    job.cancel().unwrap();
    assert!(job.confirm().is_err());
    let stale = instance.begin_close().unwrap().unwrap();
    state
        .window
        .store
        .update(|store| store.rows[0].incarnation = Some(2));
    assert_eq!(
        stale.confirm().unwrap_err(),
        "The session changed before confirmation"
    );
    composing.set(true);
    drop(instance);
    assert!(!host.guards().is_active(GuardKind::ImeComposition));
    assert_eq!(host.demands().references(&demand), 0);
}

#[test]
fn session_tab_status_lights_follow_runtime_completion_read_decay_and_workspace_rollup() {
    use morino_ui_kit::style::StatusLight;
    use morino_ui_surface::frame::activity::Outcome;
    use nsh_core::prelude::signal;

    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let plugin = SessionsPlugin::new();
    let state = super::shared_state(&plugin.state);
    let backend = BackendId::parse("local").unwrap();
    let service = ServiceId {
        backend: backend.clone(),
        epoch: 1,
    };
    let ws_a = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::parse("ws-a").unwrap(),
    };
    let ws_b = WorkspaceKey {
        backend,
        workspace: WorkspaceId::parse("ws-b").unwrap(),
    };
    let s1 = SessionKey {
        workspace: ws_a.clone(),
        session: SessionId::new("s1"),
    };
    let s2 = SessionKey {
        workspace: ws_a.clone(),
        session: SessionId::new("s2"),
    };

    state.scope.set(ScopeStamp {
        request: 1,
        service: Some(service),
        workspace: Some(ws_a.clone()),
    });

    let mut row1 = crate::reading::row::SessionRow::from_snapshot(
        &crate::controller::test_snapshot(&s1),
        Default::default(),
        0,
    );
    row1.incarnation = Some(1);
    row1.state = RuntimeState::Running;
    row1.title = "First".into();
    let mut row2 = crate::reading::row::SessionRow::from_snapshot(
        &crate::controller::test_snapshot(&s2),
        Default::default(),
        0,
    );
    row2.incarnation = Some(1);
    row2.state = RuntimeState::Running;
    row2.title = "Second".into();

    state.window.store.update(|store| {
        store.rows = vec![row1, row2];
    });

    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let provider = registry.provider(SESSION_KIND).unwrap();

    let focused_sig = signal(false);
    let foreground_sig = signal(true);
    let mut host_snap = snapshot();
    host_snap.focused = computed(move || focused_sig.get());
    host_snap.window_foreground = computed(move || foreground_sig.get());
    let host_bridge = HostBridge::new(host_snap, HostDependencies::new(Rc::new(|_| {})));
    let inst1 = provider.instantiate(crate::window::identity::resource(&s1), host_bridge);
    let light1 = inst1.tab_status().expect("session tab status");

    assert_eq!(light1.get(), StatusLight::Running);
    assert_eq!(
        provider.workspace_statuses().get(&ws_a),
        Some(&StatusLight::Running)
    );

    // Complete s1 while unfocused -> Done holds until focused + foreground.
    state.window.store.update(|store| {
        store.rows[0].state = RuntimeState::Idle;
        store.session_tabs.insert(
            s1.clone(),
            SessionTabSnapshot {
                completion: Some(("turn-1".into(), Outcome::Success)),
                ..Default::default()
            },
        );
    });
    assert_eq!(light1.get(), StatusLight::Done);

    // If window is NOT foreground, focusing does NOT clear Done.
    foreground_sig.set(false);
    focused_sig.set(true);
    assert_eq!(light1.get(), StatusLight::Done);

    // Restoring window_foreground clears Done to Normal.
    foreground_sig.set(true);
    assert_eq!(light1.get(), StatusLight::Normal);

    // Unfocused Error status holds on Crash.
    focused_sig.set(false);
    state.window.store.update(|store| {
        store.rows[0].state = RuntimeState::Crashed {
            reason: "boom".into(),
        };
    });
    assert_eq!(light1.get(), StatusLight::Error);
    assert_eq!(
        provider.workspace_statuses().get(&ws_a),
        Some(&StatusLight::Error)
    );

    // Acknowledge Error via reading; s2 becomes Done cleanly, and switching workspace
    // preserves unread Done on ws_a while clearing any live Running state.
    focused_sig.set(true);
    assert_eq!(light1.get(), StatusLight::Normal);

    state.window.store.update(|store| {
        store.rows[1].state = RuntimeState::Idle;
        store.session_tabs.insert(
            s2.clone(),
            SessionTabSnapshot {
                completion: Some(("turn-2".into(), Outcome::Success)),
                ..Default::default()
            },
        );
    });
    assert_eq!(
        provider.workspace_statuses().get(&ws_a),
        Some(&StatusLight::Done)
    );

    // Drop inst1 cleanly; verify reading guard stops cleanly.
    drop(inst1);

    // Switch to ws_b: ws_a keeps its unread Done result in workspace_statuses.
    state.scope.set(ScopeStamp {
        request: 2,
        service: Some(ServiceId {
            backend: ws_b.backend.clone(),
            epoch: 1,
        }),
        workspace: Some(ws_b.clone()),
    });
    assert_eq!(
        provider.workspace_statuses().get(&ws_a),
        Some(&StatusLight::Done)
    );

    // accepts_persisted validates matching workspace scope.
    let ws_a_json = serde_json::to_string(&ws_a).unwrap();
    let ws_b_json = serde_json::to_string(&ws_b).unwrap();
    assert!(provider.accepts_persisted(
        &crate::window::identity::resource(&s1),
        Some(&ws_a_json),
        None
    ));
    assert!(!provider.accepts_persisted(
        &crate::window::identity::resource(&s1),
        Some(&ws_b_json),
        None
    ));
}

#[test]
fn sessions_slot_snapshot_if_rehydrates_matching_scope_after_pending_consumed() {
    let wake = Arc::new(Notify::new());
    let slot = SessionsSlot::new(wake);
    let scope = ScopeStamp {
        request: 7,
        service: Some(ServiceId {
            backend: key().workspace.backend.clone(),
            epoch: 1,
        }),
        workspace: Some(key().workspace),
    };
    let pub_val = SessionsPublication {
        creation_settled: 42,
        ..Default::default()
    };
    slot.publish(scope.clone(), pub_val);

    let first = slot.try_take_if(|s| s.matches(&scope));
    assert!(first.is_some());
    // Pending is now false, so try_take_if returns None.
    assert!(slot.try_take_if(|s| s.matches(&scope)).is_none());
    // snapshot_if still re-hydrates a matching scope.
    let rehydrated = slot.snapshot_if(|s| s.matches(&scope)).expect("rehydrate");
    assert_eq!(rehydrated.value.creation_settled, 42);
    // Non-matching scope returns None.
    assert!(
        slot.snapshot_if(|s| s.matches(&ScopeStamp::default()))
            .is_none()
    );
}

#[test]
fn provider_prioritizes_attention_running_and_recent_sessions_and_caps_initial_hydration() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let plugin = SessionsPlugin::new();
    let state = super::shared_state(&plugin.state);
    let base_key = key();
    let ws = base_key.workspace.clone();
    state.scope.set(ScopeStamp {
        request: 1,
        service: Some(ServiceId {
            backend: ws.backend.clone(),
            epoch: 1,
        }),
        workspace: Some(ws.clone()),
    });

    let make_row = |id: &str, title: &str, runtime_state: RuntimeState, last_activity: u64| {
        let sk = SessionKey {
            workspace: ws.clone(),
            session: SessionId::new(id),
        };
        let mut row = crate::reading::row::SessionRow::from_snapshot(
            &crate::controller::test_snapshot(&sk),
            Default::default(),
            0,
        );
        row.title = title.into();
        row.state = runtime_state;
        let tab = SessionTabSnapshot {
            last_activity: (last_activity != 0).then_some(last_activity),
            ..Default::default()
        };
        (row, tab)
    };

    let entries = [
        make_row("s-dormant-old", "Old dormant", RuntimeState::Dormant, 10),
        make_row("s-idle-new", "New idle", RuntimeState::Idle, 999),
        make_row("s-run-1", "Run 1", RuntimeState::Running, 50),
        make_row("s-run-2", "Run 2", RuntimeState::Running, 100),
        make_row("s-run-3", "Run 3", RuntimeState::Running, 200),
        make_row("s-run-4", "Run 4", RuntimeState::Running, 300),
        make_row(
            "s-waiting",
            "Needs approval",
            RuntimeState::WaitingForInput,
            1,
        ),
    ];
    state.window.store.update(|store| {
        for (row, tab) in entries {
            store.session_tabs.insert(row.key.clone(), tab);
            store.rows.push(row);
        }
    });

    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let provider = registry.provider(SESSION_KIND).unwrap();

    let expected_key = |id: &str| {
        super::identity::resource(&SessionKey {
            workspace: ws.clone(),
            session: SessionId::new(id),
        })
    };

    assert_eq!(provider.primary_resource(), Some(expected_key("s-waiting")));
    assert_eq!(
        provider.initial_workspace_resources(),
        vec![
            expected_key("s-waiting"),
            expected_key("s-run-4"),
            expected_key("s-run-3"),
            expected_key("s-run-2"),
        ],
        "initial hydration puts attention first, fills remaining slots with newest active sessions up to cap of 4"
    );

    let all = provider.workspace_resources();
    let ordered: Vec<&str> = all.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(
        ordered,
        vec![
            "Needs approval",
            "Run 4",
            "Run 3",
            "Run 2",
            "Run 1",
            "New idle",
            "Old dormant",
        ]
    );
    assert!(all[0].attention);
    assert!(!all[1].attention);
}

#[test]
fn session_tab_retires_non_destructively_only_after_authoritative_snapshot() {
    use nsh_core::prelude::signal;

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let plugin = SessionsPlugin::new();
    let state = super::shared_state(&plugin.state);
    let session_key = key();
    let resource = crate::window::identity::resource(&session_key);
    let service = ServiceId {
        backend: session_key.workspace.backend.clone(),
        epoch: 1,
    };
    state.scope.set(ScopeStamp {
        request: 1,
        service: Some(service),
        workspace: Some(session_key.workspace.clone()),
    });

    let commands: Rc<RefCell<Vec<HostCommand>>> = Rc::new(RefCell::new(Vec::new()));
    let sink_commands = commands.clone();
    let mut snap = snapshot();
    let connected = signal(true);
    snap.connected = computed(move || connected.get());
    let host = HostBridge::new(
        snap,
        HostDependencies::new(Rc::new(move |cmd| sink_commands.borrow_mut().push(cmd))),
    );
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let _instance = registry
        .provider(SESSION_KIND)
        .unwrap()
        .instantiate(resource.clone(), host);

    // Pre-snapshot / reconnecting: missing row must NOT retire the tab.
    assert!(commands.borrow().is_empty());

    // Authoritative snapshot arrives with the session present.
    let row = crate::reading::row::SessionRow::from_snapshot(
        &crate::controller::test_snapshot(&session_key),
        Default::default(),
        0,
    );
    state.window.store.update(|store| {
        store.snapshot_ready = true;
        store.rows.push(row);
    });
    assert!(commands.borrow().is_empty());

    // Peer closes session -> removed from authoritative rows -> RetirePanel dispatched once.
    state.window.store.update(|store| store.rows.clear());
    assert_eq!(*commands.borrow(), vec![HostCommand::RetirePanel(resource)]);

    // Subsequent updates do not emit duplicate RetirePanel or ClosePanel commands.
    state
        .window
        .store
        .update(|store| store.creation_settled = 1);
    assert_eq!(commands.borrow().len(), 1);
}

#[test]
fn restored_stale_tab_retires_when_authoritative_snapshot_omits_it() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let plugin = SessionsPlugin::new();
    let state = super::shared_state(&plugin.state);
    let session_key = key();
    let resource = crate::window::identity::resource(&session_key);
    let service = ServiceId {
        backend: session_key.workspace.backend.clone(),
        epoch: 1,
    };
    state.scope.set(ScopeStamp {
        request: 1,
        service: Some(service),
        workspace: Some(session_key.workspace.clone()),
    });

    let commands: Rc<RefCell<Vec<HostCommand>>> = Rc::new(RefCell::new(Vec::new()));
    let sink_commands = commands.clone();
    let mut snap = snapshot();
    snap.connected = computed(|| true);
    let host = HostBridge::new(
        snap,
        HostDependencies::new(Rc::new(move |cmd| sink_commands.borrow_mut().push(cmd))),
    )
    .with_restored(true)
    .with_saved_label(None);
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let _instance = registry
        .provider(SESSION_KIND)
        .unwrap()
        .instantiate(resource.clone(), host);

    assert!(commands.borrow().is_empty());

    state.window.store.update(|store| {
        store.snapshot_ready = true;
    });
    assert_eq!(*commands.borrow(), vec![HostCommand::RetirePanel(resource)]);
}

#[test]
fn newly_synced_live_tab_waits_for_worker_snapshot_before_retiring() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let plugin = SessionsPlugin::new();
    let state = super::shared_state(&plugin.state);
    let session_key = key();
    let resource = crate::window::identity::resource(&session_key);
    let service = ServiceId {
        backend: session_key.workspace.backend.clone(),
        epoch: 1,
    };
    state.scope.set(ScopeStamp {
        request: 1,
        service: Some(service),
        workspace: Some(session_key.workspace.clone()),
    });
    // Worker already had a ready snapshot from before the peer created the session.
    state.window.store.update(|store| {
        store.snapshot_ready = true;
    });

    let commands: Rc<RefCell<Vec<HostCommand>>> = Rc::new(RefCell::new(Vec::new()));
    let sink_commands = commands.clone();
    let mut snap = snapshot();
    snap.connected = computed(|| true);
    let host = HostBridge::new(
        snap,
        HostDependencies::new(Rc::new(move |cmd| sink_commands.borrow_mut().push(cmd))),
    );
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let _instance = registry
        .provider(SESSION_KIND)
        .unwrap()
        .instantiate(resource.clone(), host);

    // Non-restored live tab opened via surface sync must NOT retire before first appearing.
    assert!(commands.borrow().is_empty());

    // Worker snapshot catches up with the new peer session.
    let row = crate::reading::row::SessionRow::from_snapshot(
        &crate::controller::test_snapshot(&session_key),
        Default::default(),
        0,
    );
    state.window.store.update(|store| {
        store.rows.push(row);
    });
    assert!(commands.borrow().is_empty());

    // Once seen and subsequently removed, it retires normally.
    state.window.store.update(|store| {
        store.rows.clear();
    });
    assert_eq!(*commands.borrow(), vec![HostCommand::RetirePanel(resource)]);
}

#[test]
fn add_menu_entries_react_to_host_agents_cache_presets_and_disable_when_offline() {
    use morino_ui_surface::plugin::{AddMenuSection, HostAgentsCache};
    use morino_wire::{
        WIRE_SCHEMA_VERSION,
        host_agents::{
            WireAgentPreset, WireAgentProbe, WireAgentProbeStatus, WireHostAgentsSnapshot,
            WireSessionAgentConfig, WireSessionAgentKind,
        },
    };
    use nsh_core::prelude::signal;

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let plugin = SessionsPlugin::new();
    let state = super::shared_state(&plugin.state);
    let session_key = key();
    let service = ServiceId {
        backend: session_key.workspace.backend.clone(),
        epoch: 1,
    };
    state.scope.set(ScopeStamp {
        request: 1,
        service: Some(service),
        workspace: Some(session_key.workspace.clone()),
    });

    let cache = Rc::new(HostAgentsCache::new());
    let connected = signal(true);
    let ws_json = serde_json::to_string(&session_key.workspace).unwrap();
    let mut snap = snapshot();
    snap.connected = computed(move || connected.get());
    snap.workspace_id = computed(move || Some(ws_json.clone()));
    let host = HostBridge::new(snap, HostDependencies::new(Rc::new(|_| {})));
    host.services().register(cache.clone());

    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let provider = registry.provider(SESSION_KIND).unwrap();

    // No cached host agents snapshot -> only primary "create-session".
    let initial = provider.add_menu_entries(&host);
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].id.as_ref(), "create-session");

    // Cached snapshot with presets exposes them in AddMenuSection::Profile
    // and marks presets for disabled agents as disabled.
    let agents_snapshot = WireHostAgentsSnapshot {
        schema: WIRE_SCHEMA_VERSION,
        session_agents: vec![
            WireSessionAgentConfig {
                id: "claude".into(),
                label: "Claude Code".into(),
                kind: WireSessionAgentKind::Builtin,
                protocol: "custom".into(),
                enabled: true,
                executable: String::new(),
                args: Vec::new(),
                env: Vec::new(),
                supports_system_prompt: true,
                default_bin: "claude".into(),
                env_var: None,
                probe: WireAgentProbe {
                    status: WireAgentProbeStatus::Ready,
                    ..WireAgentProbe::default()
                },
            },
            WireSessionAgentConfig {
                id: "codex".into(),
                label: "Codex".into(),
                kind: WireSessionAgentKind::Builtin,
                protocol: "custom".into(),
                enabled: false,
                executable: String::new(),
                args: Vec::new(),
                env: Vec::new(),
                supports_system_prompt: true,
                default_bin: "codex".into(),
                env_var: None,
                probe: WireAgentProbe {
                    status: WireAgentProbeStatus::Ready,
                    ..WireAgentProbe::default()
                },
            },
        ],
        presets: vec![
            WireAgentPreset {
                id: "p1".into(),
                name: "Fast Claude".into(),
                agent: "claude".into(),
                model: String::new(),
                thinking: String::new(),
                mode: String::new(),
                system_prompt: String::new(),
                when_to_use: String::new(),
                is_default: false,
            },
            WireAgentPreset {
                id: "p2".into(),
                name: "Disabled Codex".into(),
                agent: "codex".into(),
                model: String::new(),
                thinking: String::new(),
                mode: String::new(),
                system_prompt: String::new(),
                when_to_use: String::new(),
                is_default: false,
            },
        ],
        terminal_agents: Vec::new(),
        naming: Default::default(),
    };
    assert!(super::session_agent_usable(&agents_snapshot, "claude"));
    assert!(!super::session_agent_usable(&agents_snapshot, "codex"));
    cache.set(
        session_key.workspace.backend.as_str(),
        serde_json::to_value(agents_snapshot).unwrap(),
    );

    let entries = provider.add_menu_entries(&host);
    let profiles: Vec<_> = entries
        .iter()
        .filter(|entry| entry.section == AddMenuSection::Profile)
        .collect();
    assert_eq!(profiles.len(), 2);
    assert_eq!(profiles[0].id.as_ref(), "preset:p1");
    assert_eq!(profiles[1].id.as_ref(), "preset:p2");
    // Without a live SessionsHandle, presets inherit the disabled flag.
    assert!(entries[0].disabled);
    assert!(profiles[0].disabled);
    assert!(profiles[1].disabled);

    // When disconnected, presets remain disabled.
    connected.set(false);
    let offline = provider.add_menu_entries(&host);
    let offline_p1 = offline
        .iter()
        .find(|entry| entry.id.as_ref() == "preset:p1")
        .unwrap();
    assert!(offline_p1.disabled);
}

#[test]
fn subagent_panel_descriptor_demand_status_and_parent_retirement() {
    use morino_domain::session::subagents::{
        SubagentState,
        observation::{
            ObservationCoverage, ObservationFreshness, ObservationIdentity, ObservationNode,
            ObservationNodeKind, ObservationOmitted, ObservationSnapshot,
        },
    };
    use nsh_core::prelude::signal;

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let plugin = SessionsPlugin::new();
    let state = super::shared_state(&plugin.state);
    let parent_key = key();
    let service = ServiceId {
        backend: parent_key.workspace.backend.clone(),
        epoch: 1,
    };
    state.scope.set(ScopeStamp {
        request: 1,
        service: Some(service),
        workspace: Some(parent_key.workspace.clone()),
    });

    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let desc = registry.descriptor(super::SUBAGENT_KIND).unwrap();
    assert_eq!(desc.slot, SurfaceSlot::Tiling);
    assert_eq!(desc.mount_mode, MountMode::RetainedLayer);
    assert!(!desc.persisted);
    assert!(desc.requires_backend);
    assert!(!desc.primary_candidate);
    assert!(!desc.listed_in_sidebar);
    assert_eq!(desc.close_order_weight, 15);
    assert_eq!(desc.icon, Some("bot"));

    let panel_key = crate::window::identity::SubagentPanelKey {
        session: parent_key.clone(),
        selector: crate::window::identity::SubagentSelector::Child {
            owner_session_uuid: "owner".into(),
            provider_id: "claude".into(),
            run_id: "run-1".into(),
        },
    };
    let resource = crate::window::identity::subagent_resource(&panel_key);
    let provider = registry.provider(super::SUBAGENT_KIND).unwrap();
    assert!(!provider.accepts_persisted(&resource, None, None));

    let commands: Rc<RefCell<Vec<HostCommand>>> = Rc::new(RefCell::new(Vec::new()));
    let sink = commands.clone();
    let mut snap = snapshot();
    let connected = signal(true);
    snap.connected = computed(move || connected.get());
    let host = HostBridge::new(
        snap,
        HostDependencies::new(Rc::new(move |cmd| sink.borrow_mut().push(cmd))),
    );
    let instance = provider.instantiate(resource.clone(), host.clone());
    assert!(matches!(instance.close_kind(), CloseKind::Direct));

    let parent_demand = DemandKey::new(
        "session_reading",
        crate::window::identity::key_text(&parent_key),
    );
    assert_eq!(host.demands().references(&parent_demand), 1);

    let make_parent_row = |child_state: SubagentState| {
        let mut row = crate::reading::row::SessionRow::from_snapshot(
            &crate::controller::test_snapshot(&parent_key),
            Default::default(),
            0,
        );
        row.subagents.connected = true;
        row.subagents.observed = Some(Arc::new(ObservationSnapshot {
            kind: "morino.subagents.snapshot".into(),
            inventory_mode: None,
            version: 1,
            owner_session_uuid: "owner".into(),
            epoch: "ep-1".into(),
            revision: 1,
            coverage: ObservationCoverage {
                complete: true,
                modes: Vec::new(),
                limitations: Vec::new(),
            },
            roots: vec![ObservationNode {
                identity: ObservationIdentity {
                    owner_session_uuid: "owner".into(),
                    provider_id: "claude".into(),
                    run_id: "run-1".into(),
                    node_id: "node-1".into(),
                },
                parent: None,
                kind: ObservationNodeKind::Agent,
                label: "Audit auth".into(),
                state: child_state,
                mode: None,
                execution: None,
                detached: false,
                workflow_key: None,
                predecessor: None,
                context: None,
                runner: None,
                freshness: Some(ObservationFreshness::Live),
                controls: None,
                started_at: None,
                updated_at: None,
                ended_at: None,
                activity: None,
                host_step: None,
                children: Vec::new(),
            }],
            active_executions: 1,
            omitted: ObservationOmitted {
                roots: 0,
                nodes: 0,
                history: 0,
            },
            history_error: None,
        }));
        row
    };

    state.window.store.update(|store| {
        store.snapshot_ready = true;
        store.rows.push(make_parent_row(SubagentState::Running));
    });
    assert_eq!(
        instance.tab_presentation().unwrap().title.get_untracked(),
        "Audit auth"
    );
    assert_eq!(
        instance.tab_status().unwrap().get_untracked(),
        morino_ui_kit::style::StatusLight::Running
    );
    assert!(commands.borrow().is_empty());

    // Completing child keeps the panel open and updates status to Done.
    state.window.store.update(|store| {
        store.rows = vec![make_parent_row(SubagentState::Complete)];
    });
    assert_eq!(
        instance.tab_status().unwrap().get_untracked(),
        morino_ui_kit::style::StatusLight::Done
    );
    assert!(commands.borrow().is_empty());

    // Removing the parent session retires the child panel cleanly.
    state.window.store.update(|store| store.rows.clear());
    assert_eq!(*commands.borrow(), vec![HostCommand::RetirePanel(resource)]);

    drop(instance);
    assert_eq!(host.demands().references(&parent_demand), 0);
}
