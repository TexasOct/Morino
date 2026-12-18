use std::{cell::RefCell, rc::Rc};

use nsh_core::{
    ApproxTextEngine, Core,
    element::{Root, reactive::Runtime},
    prelude::{
        IntoElement, Points, ReadSignal, SignalEquals, component, computed, signal_with,
    },
};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_i18n::I18n;
use octarium_ui_surface::{
    frame::close::CloseKind,
    plugin::{
        DemandKey, GuardKind, HostBridge, HostDependencies, HostSnapshot, MountMode,
        PluginRegistry, ResourceKey, SurfaceSlot,
    },
};

use super::{SESSION_KIND, SUBAGENTS_DRAWER_KIND, SessionsPlugin};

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

pub(super) fn key() -> octarium_api::SessionKey {
    octarium_api::SessionKey {
        workspace: octarium_api::WorkspaceKey {
            backend: octarium_api::BackendId::parse("sessions").unwrap(),
            workspace: octarium_domain::workspace::WorkspaceId::parse("test").unwrap(),
        },
        session: octarium_domain::SessionId::new("s1"),
    }
}

fn seeded() -> SessionsPlugin {
    let plugin = SessionsPlugin::new();
    let state = super::shared_state(&plugin.state);
    let key = key();
    state
        .scope
        .set(octarium_ui_core::runtime::scope::ScopeStamp {
            request: 1,
            service: Some(octarium_api::ServiceId {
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
    row.state = octarium_domain::RuntimeState::Running;
    row.title = "Build".into();
    state.window.store.update(|store| store.rows.push(row));
    plugin
}

#[test]
fn a_cold_session_tab_restores_its_saved_label_until_a_row_arrives() {
    use octarium_domain::workspace::{SessionTabLabel, TerminalAgentKind};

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
    let context = super::conversation::ConversationContext {
        key: key(),
        binding: state.clone(),
        host: host.clone(),
    };
    let composing = context.composers().get_untracked()[0].composer.composing();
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

#[component]
fn SessionHarness() -> impl IntoElement {
    use nsh_core::prelude::*;
    use octarium_ui_surface::frame::{FrameServices, FrameState, WorkspaceFrame};
    let mut registry = PluginRegistry::new();
    let plugin = seeded();
    let second = octarium_api::SessionKey {
        session: octarium_domain::SessionId::new("s2"),
        ..key()
    };
    super::shared_state(&plugin.state)
        .window
        .store
        .update(|store| {
            let mut row = store.rows[0].clone();
            row.key = second.clone();
            row.title = "Review".into();
            store.rows.push(row);
        });
    registry.install(&plugin).unwrap();
    let mut state = FrameState::new(
        registry,
        snapshot(),
        FrameServices::default(),
        [0., 0., 900., 700.],
    );
    let primary = state.ensure_primary(0).unwrap().unwrap();
    assert_eq!(primary.resource, crate::window::identity::resource(&key()));
    let other = state
        .open_panel(
            SurfaceSlot::Tiling,
            crate::window::identity::resource(&second),
            octarium_ui_surface::plugin::PlacementHint::ActivePane,
        )
        .unwrap();
    state.focus_instance(&primary);
    let revision = signal(0_u64);
    let frame = Rc::new(RefCell::new(WorkspaceFrame::new(state)));
    let content = WorkspaceFrame::mount(frame.clone(), revision.read_only());
    view()
        .w_full()
        .h_full()
        .on_layout(move |bounds: &Bounds<Points>| {
            let rect = [0., 0., bounds.size.width.0, bounds.size.height.0];
            if frame.borrow().state().viewport() != rect {
                let mut frame = frame.borrow_mut();
                let narrow = rect[2] < 500.;
                frame.state_mut().set_viewport(rect);
                frame
                    .state_mut()
                    .focus_instance(if narrow { &other } else { &primary });
                assert_eq!(frame.state().instance_facts(&primary).visible, !narrow);
                assert_eq!(frame.state().instance_facts(&other).visible, narrow);
                frame.sync();
                drop(frame);
                revision.update(|value| *value += 1);
            }
        })
        .child(content)
}

#[test]
fn the_frame_retains_each_native_composer_across_tab_switches_and_resizes() {
    use nsh_core::{MountItem, element::JsEvent};
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(900.0), Points(700.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SessionHarness>(|| ()));
    let mut editors = std::collections::HashSet::new();
    for width in [900., 460., 1100.] {
        core.set_viewport(nsh_core::Size::new(Points(width), Points(700.0)));
        for _ in 0..8 {
            let mut events = Vec::new();
            core.take_events(&mut events);
            for event in events {
                if let JsEvent::LayoutListener {
                    host,
                    id,
                    listener,
                    frame,
                } = event
                {
                    core.component_layout(host, id, &listener, frame);
                }
            }
            core.run_component_tasks();
            let Some(batch) = core.commit() else { continue };
            for item in batch.items {
                match item {
                    MountItem::Component { id, name }
                        if name.as_ref() == crate::composer::NATIVE_COMPONENT =>
                    {
                        assert!(editors.insert(id));
                    }
                    MountItem::Delete { id } => {
                        assert!(!editors.contains(&id), "native editor was disposed")
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(editors.len(), 2, "expected one retained editor per session");
    }
}

#[component]
fn EmptyWorkspace() -> impl IntoElement {
    let plugin = seeded();
    let state = super::shared_state(&plugin.state);
    state.window.store.update(|s| s.rows.clear());
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let provider = registry.provider(SESSION_KIND).unwrap();
    assert!(provider.primary_resource().is_none());
    provider.mount_empty(host(), 0).unwrap()
}

#[test]
fn an_empty_workspace_mounts_one_native_draft_without_creating_a_session() {
    use nsh_core::MountItem;
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(900.), Points(700.)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<EmptyWorkspace>(|| ()));
    let mut editors = 0;
    for _ in 0..12 {
        core.run_component_tasks();
        if let Some(batch) = core.commit() {
            for item in batch.items {
                if matches!(item, MountItem::Component { name, .. } if name.as_ref() == crate::composer::NATIVE_COMPONENT)
                {
                    editors += 1;
                }
            }
        }
    }
    assert_eq!(editors, 1);
}

thread_local! {
    static DISCOVERIES: RefCell<Vec<Option<String>>> = const { RefCell::new(Vec::new()) };
    static READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[component]
fn CatalogHarness() -> impl IntoElement {
    use super::{DraftCatalog, DraftOrigin, SettingsQuery};
    use octarium_api::{
        commands::ModelChoice,
        snapshots::{AgentOption, ModelOption, ProjectAgentSettings, Selection, SettingsSnapshot},
    };
    let host = host();
    host.services().register(Rc::new(DraftCatalog {
        branches: Rc::new(|_| panic!("existing workspaces must not fetch draft branches")),
        origin: computed(|| {
            Some(DraftOrigin {
                workspace: Some(key().workspace),
                request: 1,
                registry: octarium_api::ServiceId {
                    backend: key().workspace.backend,
                    epoch: 37,
                },
                project: octarium_domain::workspace::ProjectId::from_persisted_path(
                    std::path::Path::new("/project"),
                )
                .unwrap(),
            })
        }),
        discover: Rc::new(|scope, agent| {
            assert_eq!(scope.workspace, Some(key().workspace));
            assert_eq!(scope.registry.epoch, 37);
            DISCOVERIES.with_borrow_mut(|items| items.push(agent));
            Ok(SettingsQuery {
                poll: Box::new(|| {
                    Some(Ok(ProjectAgentSettings::new(
                        vec![AgentOption::new("local", "Local", true, None)],
                        "local",
                        SettingsSnapshot {
                            models: vec![ModelOption {
                                identity: ModelChoice::new("p", "test"),
                                name: "Test model".into(),
                                reasoning: false,
                                context_window: None,
                                levels: vec![],
                                supports_image_input: true,
                            }],
                            local: Some(Selection {
                                model: Some(ModelChoice::new("p", "test")),
                                selected_model: None,
                                thinking: None,
                            }),
                            ..Default::default()
                        },
                    )))
                }),
            })
        }),
    }));
    let plugin = seeded();
    let state = super::shared_state(&plugin.state);
    let catalog = super::draft::catalog::Controls::new(state.clone(), &host, &key().workspace);
    nsh_core::prelude::effect(move || {
        if let Some(initial) = catalog.initial(true) {
            assert_eq!(initial.agent.as_deref(), Some("local"));
            assert_eq!(initial.model.unwrap().identity.id, "test");
            READY.set(true);
        }
    });
    catalog.picker(crate::composer::view::ComposerPickerKind::Model)
}

#[test]
fn image_send_requires_the_confirmed_project_agent_and_model() {
    READY.set(false);
    DISCOVERIES.with_borrow_mut(Vec::clear);
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(900.), Points(700.)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<CatalogHarness>(|| ()));
    for _ in 0..12 {
        core.run_component_tasks();
        let _ = core.commit();
    }
    DISCOVERIES.with_borrow(|items| assert_eq!(items.as_slice(), [None]));
    assert!(READY.get());
}

#[test]
fn agent_change_triggers_follow_up_discovery_and_confirms_new_agent() {
    use super::{DraftCatalog, DraftOrigin, SettingsQuery};
    use nsh_core::prelude::signal;
    use octarium_api::{
        commands::ModelChoice,
        snapshots::{AgentOption, ModelOption, ProjectAgentSettings, Selection, SettingsSnapshot},
    };

    thread_local! {
        static CALLS: RefCell<Vec<Option<String>>> = RefCell::default();
        static INITIAL_LOG: RefCell<Vec<Option<String>>> = RefCell::default();
    }

    #[component]
    fn AgentFollowupHarness() -> impl IntoElement {
        let host = host();
        host.services().register(Rc::new(DraftCatalog {
            branches: Rc::new(|_| panic!("existing workspaces must not fetch draft branches")),
            origin: computed(|| {
                Some(DraftOrigin {
                    workspace: Some(key().workspace),
                    request: 1,
                    registry: octarium_api::ServiceId {
                        backend: key().workspace.backend,
                        epoch: 37,
                    },
                    project: octarium_domain::workspace::ProjectId::from_persisted_path(
                        std::path::Path::new("/project"),
                    )
                    .unwrap(),
                })
            }),
            discover: Rc::new(|_, agent| {
                CALLS.with_borrow_mut(|items| items.push(agent.clone()));
                let active = agent.unwrap_or_else(|| "local".to_owned());
                let model_id = if active == "pi" { "vision-pi" } else { "test" };
                Ok(SettingsQuery {
                    poll: Box::new(move || {
                        Some(Ok(ProjectAgentSettings::new(
                            vec![
                                AgentOption::new("local", "Local", true, None),
                                AgentOption::new("pi", "Pi", true, None),
                            ],
                            active.clone(),
                            SettingsSnapshot {
                                models: vec![ModelOption {
                                    identity: ModelChoice::new("p", model_id),
                                    name: model_id.into(),
                                    reasoning: false,
                                    context_window: None,
                                    levels: vec![],
                                    supports_image_input: true,
                                }],
                                local: Some(Selection {
                                    model: Some(ModelChoice::new("p", model_id)),
                                    selected_model: None,
                                    thinking: None,
                                }),
                                ..Default::default()
                            },
                        )))
                    }),
                })
            }),
        }));

        let plugin = seeded();
        let state = super::shared_state(&plugin.state);
        let controls = super::draft::catalog::Controls::new(state, &host, &key().workspace);
        let switched = signal(false);
        nsh_core::prelude::effect(move || {
            if let Some(initial) = controls.initial(true) {
                INITIAL_LOG.with_borrow_mut(|log| log.push(initial.model.map(|m| m.identity.id)));
                if !switched.get_untracked() {
                    switched.set(true);
                    controls.switch_agent_for_test("pi");
                }
            }
        });
        controls.picker(crate::composer::view::ComposerPickerKind::Agent)
    }

    CALLS.with_borrow_mut(Vec::clear);
    INITIAL_LOG.with_borrow_mut(Vec::clear);
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(900.), Points(700.)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<AgentFollowupHarness>(|| ()));
    for _ in 0..16 {
        core.run_component_tasks();
        let _ = core.commit();
    }
    CALLS.with_borrow(|items| assert_eq!(items.as_slice(), [None, Some("pi".into())]));
    INITIAL_LOG.with_borrow(|models| {
        assert_eq!(
            models.as_slice(),
            [Some("test".into()), Some("vision-pi".into())]
        );
    });
}

#[cfg(unix)]
mod local_draft {
    use super::*;
    use nsh_core::prelude::effect;
    use octarium_api::workspace::drafts::{
        WorkspaceDraftAgent, WorkspaceDraftAttachment, WorkspaceDraftContent, WorkspaceDraftId,
        WorkspaceDraftPayload, WorkspaceDraftPersistence, WorkspaceDraftProjectSelection,
        WorkspaceDraftTarget, WorkspaceProvisioningId,
    };
    use octarium_ui_core::store::WorkspaceDraftStore;

    thread_local! {
        static LOOKUPS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};
        static ROOT: RefCell<std::path::PathBuf> = RefCell::default();
        static RESTORED: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};
        static ADD_HOST_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[component]
    fn BeforeSelection() -> impl IntoElement {
        let host = host();
        use crate::surface::{
            BranchQuery, DraftBranch, DraftCatalog, DraftHost, DraftOrigin, LocalDraft,
        };
        let hosts = computed(|| {
            let registry = octarium_api::ServiceId {
                backend: key().workspace.backend,
                epoch: 91,
            };
            let origin = DraftOrigin {
                workspace: None,
                request: 44,
                registry: registry.clone(),
                project: octarium_domain::workspace::ProjectId::from_persisted_path(
                    std::path::Path::new("/project"),
                )
                .unwrap(),
            };
            vec![DraftHost {
                registration: None,
                label: "Host".into(),
                registry,
                projects: vec![("Project".into(), origin)],
            }]
        });
        host.services().register(Rc::new(DraftCatalog {
            origin: computed(|| None),
            discover: Rc::new(|_, _| Err("offline settings".into())),
            branches: Rc::new(|source| {
                assert_eq!(source.registry.epoch, 91);
                assert_eq!(source.request, 44);
                assert!(source.workspace.is_none());
                Ok(BranchQuery {
                    poll: Box::new(|| {
                        LOOKUPS.set(LOOKUPS.get() + 1);
                        Some(Ok(vec![DraftBranch {
                            name: "main".into(),
                            oid: "b".repeat(40),
                            current: true,
                        }]))
                    }),
                })
            }),
        }));
        let local = LocalDraft::open(ROOT.with_borrow(Clone::clone), hosts);
        host.services().register(local.clone());
        let plugin = SessionsPlugin::new();
        let mut registry = PluginRegistry::new();
        registry.install(&plugin).unwrap();
        let page = registry
            .provider(SESSION_KIND)
            .unwrap()
            .mount_empty(host, 0)
            .unwrap();
        effect(move || {
            assert!(local.error.get().is_none());
            if local.ready.get() && !RESTORED.replace(true) {
                let (text, entries) = local.initial();
                assert_eq!(text, "recovered");
                assert_eq!(entries.len(), 2);
                assert_ne!(entries[0].occurrence, entries[1].occurrence);
                local.text("first".into());
                local.text("latest".into());
            }
        });
        page
    }

    #[tokio::test]
    async fn restored_editor_coalesces_edits_without_replaying_a_frozen_prompt() {
        let root = tempfile::tempdir().unwrap();
        ROOT.set(root.path().to_path_buf());
        RESTORED.set(false);
        LOOKUPS.set(0);
        let mut displayed_pin = false;
        let store = WorkspaceDraftStore::open(root.path()).unwrap();
        let w = store.primary_window();
        let d = WorkspaceDraftId::generate().unwrap();
        let content = WorkspaceDraftContent {
            project_selection: None,
            target: Some(WorkspaceDraftTarget {
                worktree_base: Some("a".repeat(40)),
                backend: key().workspace.backend,
                project: octarium_domain::workspace::ProjectId::from_persisted_path(
                    std::path::Path::new("/project"),
                )
                .unwrap(),
                agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
                settings: Default::default(),
            }),
            payload: WorkspaceDraftPayload {
                text: "recovered".into(),
                attachments: vec![
                    WorkspaceDraftAttachment::TextFile {
                        name: "x".into(),
                        text: "body".into()
                    };
                    2
                ],
            },
        };
        store
            .save(w.clone(), d.clone(), 0, content.clone())
            .unwrap()
            .await
            .unwrap();
        let frozen = store
            .freeze(
                w.clone(),
                d,
                1,
                WorkspaceProvisioningId::generate().unwrap(),
            )
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(900.), Points(700.)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<BeforeSelection>(|| ()));
        let mut editors = 0;
        for _ in 0..200 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    if let nsh_core::MountItem::Text { text, .. } = &item {
                        displayed_pin |= text.text.contains("aaaaaaaaaa");
                    }
                    if matches!(item,nsh_core::MountItem::Component{name,..} if name.as_ref()==crate::composer::NATIVE_COMPONENT)
                    {
                        editors += 1;
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            if editors == 1 && RESTORED.get() && displayed_pin && LOOKUPS.get() > 0 {
                let Ok(Some(doc)) = store.load(w.clone()).unwrap().await else {
                    continue;
                };
                if doc.content.payload.text == "latest" {
                    assert_eq!(LOOKUPS.get(), 1);
                    assert_eq!(doc.content.target, content.target);
                    assert_eq!(doc.intent, frozen.intent);
                    assert!(doc.provisioning.is_none());
                    assert!(!doc.source_unchanged);
                    assert!(doc.content.payload.attachments == content.payload.attachments);
                    return;
                }
            }
        }
        panic!("local draft did not settle, editors: {editors}");
    }

    #[component]
    fn DraftErrorFixture() -> impl IntoElement {
        use crate::surface::{DraftCatalog, DraftHost, DraftOrigin, LocalDraft};
        use octarium_ui_surface::plugin::HostCommand;
        let commands: Rc<RefCell<Vec<HostCommand>>> = Rc::new(RefCell::new(Vec::new()));
        let recorded = commands.clone();
        let host = HostBridge::new(
            snapshot(),
            HostDependencies::new(Rc::new(move |command| {
                recorded.borrow_mut().push(command);
            })),
        );
        let hosts = computed(|| {
            let registry = octarium_api::ServiceId {
                backend: key().workspace.backend,
                epoch: 91,
            };
            let origin = DraftOrigin {
                workspace: None,
                request: 44,
                registry: registry.clone(),
                project: octarium_domain::workspace::ProjectId::from_persisted_path(
                    std::path::Path::new("/project"),
                )
                .unwrap(),
            };
            vec![DraftHost {
                registration: None,
                label: "Host".into(),
                registry,
                projects: vec![("Project".into(), origin)],
            }]
        });
        host.services().register(Rc::new(DraftCatalog {
            origin: computed(|| None),
            discover: Rc::new(|_, _| Err("offline settings".into())),
            branches: Rc::new(|_| Err("no branches".into())),
        }));
        let local = LocalDraft::open(ROOT.with_borrow(Clone::clone), hosts);
        host.services().register(local.clone());
        DRAFT_ERRORS_COMMANDS.with(|slot| *slot.borrow_mut() = Some(commands));
        let trigger = local.clone();
        effect(move || {
            if trigger.ready.get() && trigger.feedback.get().is_none() {
                trigger
                    .feedback
                    .set(Some("daemon refused the worktree".into()));
            }
        });
        let plugin = SessionsPlugin::new();
        let mut registry = PluginRegistry::new();
        registry.install(&plugin).unwrap();
        registry
            .provider(SESSION_KIND)
            .unwrap()
            .mount_empty(host, 0)
            .unwrap()
    }

    thread_local! {
        static DRAFT_ERRORS_COMMANDS: RefCell<Option<Rc<RefCell<Vec<octarium_ui_surface::plugin::HostCommand>>>>> = const { RefCell::new(None) };
    }

    #[tokio::test]
    async fn draft_operation_errors_use_window_toast_without_inline_notice() {
        use nsh_core::MountItem;
        let root = tempfile::tempdir().unwrap();
        ROOT.set(root.path().to_path_buf());
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(900.), Points(700.)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<DraftErrorFixture>(|| ()));
        let mut texts = Vec::new();
        for _ in 0..200 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    if let MountItem::Text { text, .. } = item {
                        texts.push(text.text.to_string());
                    }
                }
            }
            let has_toast = DRAFT_ERRORS_COMMANDS.with(|slot| {
                slot.borrow().as_ref().is_some_and(|commands| {
                    commands.borrow().iter().any(|command| {
                        matches!(
                            command,
                            octarium_ui_surface::plugin::HostCommand::ShowToast { message, .. }
                                if message
                                    == &octarium_i18n::message::UiText::verbatim(
                                        "daemon refused the worktree"
                                    )
                        )
                    })
                })
            });
            if has_toast {
                assert!(
                    !texts
                        .iter()
                        .any(|text| text.contains("daemon refused the worktree")),
                    "draft failures must not render an inline error notice"
                );
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("draft error toast did not publish");
    }

    #[component]
    fn HostManageFixture() -> impl IntoElement {
        use crate::surface::{
            DraftCatalog, DraftHost, DraftHostChoice, DraftHostManage, DraftOrigin, LocalDraft,
        };
        let host = host();
        let hosts = computed(|| {
            let registry = octarium_api::ServiceId {
                backend: key().workspace.backend,
                epoch: 91,
            };
            let origin = DraftOrigin {
                workspace: None,
                request: 44,
                registry: registry.clone(),
                project: octarium_domain::workspace::ProjectId::from_persisted_path(
                    std::path::Path::new("/project"),
                )
                .unwrap(),
            };
            vec![DraftHost {
                registration: None,
                label: "Local".into(),
                registry,
                projects: vec![("Project".into(), origin)],
            }]
        });
        host.services().register(Rc::new(DraftCatalog {
            origin: computed(|| None),
            discover: Rc::new(|_, _| Err("offline settings".into())),
            branches: Rc::new(|_| Err("no branches".into())),
        }));
        host.services().register(Rc::new(DraftHostManage {
            add: Rc::new(|| ADD_HOST_CALLS.set(ADD_HOST_CALLS.get() + 1)),
            offline: computed(|| {
                vec![
                    DraftHostChoice {
                        key: "live-dup".into(),
                        label: "Duplicate Live".into(),
                        description: Some("Online".into()),
                        backend: Some(key().workspace.backend),
                    },
                    DraftHostChoice {
                        key: "offline-remote".into(),
                        label: "Remote Offline".into(),
                        description: Some("Offline · 10.0.0.5:7000".into()),
                        backend: None,
                    },
                ]
            }),
        }));
        let local = LocalDraft::open(ROOT.with_borrow(Clone::clone), hosts);
        let controls = local.settings(&host);
        local.host_picker(&host, controls).into_element()
    }

    #[tokio::test]
    async fn draft_host_picker_shows_offline_hosts_disabled_and_triggers_add_host() {
        use nsh_core::{EventKind, EventPayload, MountItem, NodeId};
        use std::collections::HashMap;
        #[derive(Default)]
        struct PumpState {
            labels: HashMap<String, NodeId>,
            disabled: HashMap<NodeId, bool>,
            texts: HashMap<NodeId, String>,
        }
        let root = tempfile::tempdir().unwrap();
        ROOT.set(root.path().to_path_buf());
        ADD_HOST_CALLS.set(0);
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(900.), Points(700.)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<HostManageFixture>(|| ()));
        let mut state = PumpState::default();
        fn pump(core: &mut Core<ApproxTextEngine>, state: &mut PumpState) {
            for _ in 0..24 {
                let mut events = Vec::new();
                core.take_events(&mut events);
                for event in events {
                    match event {
                        nsh_core::element::JsEvent::LayoutListener {
                            host,
                            id,
                            listener,
                            frame,
                        } => {
                            core.component_layout(host, id, &listener, frame);
                        }
                        nsh_core::element::JsEvent::Event(id, kind, payload) => {
                            core.component_event(id, kind, &payload);
                        }
                        _ => {}
                    }
                }
                core.run_component_tasks();
                if let Some(batch) = core.commit() {
                    for item in batch.items {
                        match item {
                            MountItem::ViewProps { id, props } => {
                                state.labels.retain(|_, node| *node != id);
                                if let Some(label) = &props.accessibility.label {
                                    state.labels.insert(label.to_string(), id);
                                }
                                state
                                    .disabled
                                    .insert(id, props.accessibility.state.disabled);
                            }
                            MountItem::AccessibilityLabel { id, label } => {
                                state.labels.retain(|_, node| *node != id);
                                if let Some(label) = label {
                                    state.labels.insert(label.to_string(), id);
                                }
                            }
                            MountItem::Text { id, text, .. } => {
                                state.texts.insert(id, text.text.to_string());
                            }
                            MountItem::Delete { id } => {
                                state.labels.retain(|_, node| *node != id);
                                state.disabled.remove(&id);
                                state.texts.remove(&id);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        pump(&mut core, &mut state);
        let trigger = state.labels["Host"];
        assert!(core.component_event(trigger, EventKind::Press, &EventPayload::None));
        pump(&mut core, &mut state);
        assert!(state.labels.contains_key("Remote Offline"));
        assert!(!state.labels.contains_key("Duplicate Live"));
        assert!(state.disabled[&state.labels["Remote Offline"]]);
        assert!(state.texts.values().any(|t| t == "Offline · 10.0.0.5:7000"));
        assert!(core.component_event(
            state.labels["Add host"],
            EventKind::Press,
            &EventPayload::None
        ));
        pump(&mut core, &mut state);
        assert_eq!(ADD_HOST_CALLS.get(), 1);
    }

    #[tokio::test]
    async fn local_draft_select_project_succeeds_idle_and_refuses_when_pending_intent_exists() {
        thread_local! {
            static IDLE_OK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
            static PENDING_REFUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
            static IDLE_ROOT: RefCell<std::path::PathBuf> = RefCell::default();
            static PENDING_ROOT: RefCell<std::path::PathBuf> = RefCell::default();
        }
        #[component]
        fn SelectProjectFixture() -> impl IntoElement {
            let hosts = computed(Vec::new);
            let idle = crate::surface::LocalDraft::open(IDLE_ROOT.with_borrow(Clone::clone), hosts);
            let pending =
                crate::surface::LocalDraft::open(PENDING_ROOT.with_borrow(Clone::clone), hosts);
            let selection = WorkspaceDraftProjectSelection {
                backend: key().workspace.backend,
                project: octarium_domain::workspace::ProjectId::from_persisted_path(
                    std::path::Path::new("/project-a"),
                )
                .unwrap(),
            };
            let other = WorkspaceDraftProjectSelection {
                backend: key().workspace.backend,
                project: octarium_domain::workspace::ProjectId::from_persisted_path(
                    std::path::Path::new("/project-b"),
                )
                .unwrap(),
            };
            let idle_selection = selection.clone();
            effect(move || {
                if idle.ready.get() && !IDLE_OK.get() {
                    assert!(idle.select_project(idle_selection.clone()));
                    assert_eq!(idle.selection.get_untracked(), Some(idle_selection.clone()));
                    IDLE_OK.set(true);
                }
            });
            effect(move || {
                if pending.ready.get() && !PENDING_REFUSED.get() {
                    assert!(!pending.select_project(other.clone()));
                    assert_eq!(pending.selection.get_untracked(), Some(selection.clone()));
                    PENDING_REFUSED.set(true);
                }
            });
            nsh_core::prelude::view()
        }

        let root = tempfile::tempdir().unwrap();
        let root_pending = tempfile::tempdir().unwrap();
        IDLE_ROOT.set(root.path().to_path_buf());
        PENDING_ROOT.set(root_pending.path().to_path_buf());
        IDLE_OK.set(false);
        PENDING_REFUSED.set(false);

        let store_pending = WorkspaceDraftStore::open(root_pending.path()).unwrap();
        let w = store_pending.primary_window();
        let d = WorkspaceDraftId::generate().unwrap();
        let selection = WorkspaceDraftProjectSelection {
            backend: key().workspace.backend,
            project: octarium_domain::workspace::ProjectId::from_persisted_path(
                std::path::Path::new("/project-a"),
            )
            .unwrap(),
        };
        let content = WorkspaceDraftContent {
            project_selection: None,
            target: Some(WorkspaceDraftTarget {
                worktree_base: None,
                backend: selection.backend.clone(),
                project: selection.project.clone(),
                agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
                settings: Default::default(),
            }),
            payload: WorkspaceDraftPayload {
                text: "pending".into(),
                attachments: vec![],
            },
        };
        store_pending
            .save(w.clone(), d.clone(), 0, content)
            .unwrap()
            .await
            .unwrap();
        store_pending
            .freeze(w, d, 1, WorkspaceProvisioningId::generate().unwrap())
            .unwrap()
            .await
            .unwrap()
            .unwrap();

        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(900.), Points(700.)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<SelectProjectFixture>(|| ()));
        for _ in 0..100 {
            core.run_component_tasks();
            let _ = core.commit();
            if IDLE_OK.get() && PENDING_REFUSED.get() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!(
            "local draft select_project fixture did not settle: idle={}, pending={}",
            IDLE_OK.get(),
            PENDING_REFUSED.get()
        );
    }
}

#[test]
fn local_draft_page_temporarily_covers_the_selected_session_without_changing_its_layout() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(900.), Points(700.)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<LocalDraftNavigation>(|| ()));
    core.run_component_tasks();
    let _ = core.commit();
}

#[component]
fn LocalDraftNavigation() -> impl IntoElement {
    use octarium_ui_surface::{
        frame::{FrameServices, FrameState, WorkspaceFrame},
        plugin::PlacementHint,
    };
    let mut registry = PluginRegistry::new();
    registry.install(&seeded()).unwrap();
    let mut state = FrameState::new(
        registry,
        snapshot(),
        FrameServices::default(),
        [0., 0., 900., 700.],
    );
    let session = state.ensure_primary(0).unwrap().unwrap();
    let mut frame = WorkspaceFrame::new(state);
    let before = frame.layout_document().to_json();
    let page = frame
        .state_mut()
        .open_panel(
            SurfaceSlot::MainPage,
            ResourceKey::new(super::LOCAL_DRAFT_KIND, "main"),
            PlacementHint::ReuseOrActive,
        )
        .unwrap();
    frame.sync();
    assert_eq!(frame.state().main_page(), Some(&page));
    assert!(!frame.state().instance_facts(&session).visible);
    assert_eq!(frame.layout_document().to_json(), before);
    frame.state_mut().request_close(&page).unwrap();
    frame.state_mut().poll_close();
    frame.sync();
    assert!(frame.state().main_page().is_none());
    assert!(frame.state().instance_facts(&session).visible);
    assert_eq!(frame.layout_document().to_json(), before);
    frame.render()
}

#[tokio::test]
async fn restored_pending_draft_without_content_target_recovers_project_and_inspect() {
    use crate::surface::{DraftCatalog, DraftHost, DraftOrigin, LocalDraft, SettingsQuery};
    use octarium_api::workspace::drafts::{
        WorkspaceDraftAgent, WorkspaceDraftContent, WorkspaceDraftId, WorkspaceDraftPayload,
        WorkspaceDraftPersistence, WorkspaceDraftProjectSelection, WorkspaceDraftTarget,
        WorkspaceProvisioningId,
    };
    use octarium_ui_core::store::WorkspaceDraftStore;

    let root = tempfile::tempdir().unwrap();
    let store = WorkspaceDraftStore::open(root.path()).unwrap();
    let window = store.primary_window();
    let draft_id = WorkspaceDraftId::generate().unwrap();
    let project = octarium_domain::workspace::ProjectId::from_persisted_path(std::path::Path::new(
        "/project-pending",
    ))
    .unwrap();
    let selection = WorkspaceDraftProjectSelection {
        backend: key().workspace.backend,
        project: project.clone(),
    };
    let initial_content = WorkspaceDraftContent {
        project_selection: None,
        target: Some(WorkspaceDraftTarget {
            worktree_base: None,
            backend: selection.backend.clone(),
            project: project.clone(),
            agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
            settings: Default::default(),
        }),
        payload: WorkspaceDraftPayload {
            text: "pending payload".into(),
            attachments: vec![],
        },
    };
    store
        .save(window.clone(), draft_id.clone(), 0, initial_content)
        .unwrap()
        .await
        .unwrap();
    store
        .freeze(
            window.clone(),
            draft_id.clone(),
            1,
            WorkspaceProvisioningId::generate().unwrap(),
        )
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    // Overwrite draft content with cleared selection/target while preserving frozen intent.
    store
        .save(
            window,
            draft_id,
            2,
            WorkspaceDraftContent {
                project_selection: None,
                target: None,
                payload: WorkspaceDraftPayload {
                    text: "edited after freeze".into(),
                    attachments: vec![],
                },
            },
        )
        .unwrap()
        .await
        .unwrap();

    let host_sig: std::rc::Rc<std::cell::Cell<bool>> = Default::default();
    let ready_flag = host_sig.clone();

    thread_local! {
        static TEST_ROOT: RefCell<std::path::PathBuf> = RefCell::default();
        static RESULT_FLAG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    TEST_ROOT.set(root.path().to_path_buf());
    RESULT_FLAG.set(false);
    let _ = ready_flag;

    #[component]
    fn RestoredPendingHarness() -> impl IntoElement {
        let h = host();
        let hosts = computed(|| {
            let registry = octarium_api::ServiceId {
                backend: key().workspace.backend,
                epoch: 5,
            };
            let proj = octarium_domain::workspace::ProjectId::from_persisted_path(
                std::path::Path::new("/project-pending"),
            )
            .unwrap();
            vec![DraftHost {
                registration: None,
                label: "Host".into(),
                registry: registry.clone(),
                projects: vec![(
                    "PendingProject".into(),
                    DraftOrigin {
                        workspace: None,
                        request: 1,
                        registry,
                        project: proj,
                    },
                )],
            }]
        });
        let local = LocalDraft::open(TEST_ROOT.with_borrow(Clone::clone), hosts);
        local.install_delivery(|_| Box::pin(async { Ok(()) }));
        h.services().register(Rc::new(DraftCatalog {
            origin: computed(|| None),
            discover: Rc::new(|_, _| {
                Ok(SettingsQuery {
                    poll: Box::new(|| None),
                })
            }),
            branches: Rc::new(|_| unreachable!()),
        }));
        let check = local.clone();
        nsh_core::prelude::effect(move || {
            if check.ready.get() {
                assert!(check.inspecting());
                assert!(check.can_submit());
                assert_eq!(
                    check.selection.get_untracked().map(|s| s.project),
                    Some(
                        octarium_domain::workspace::ProjectId::from_persisted_path(
                            std::path::Path::new("/project-pending"),
                        )
                        .unwrap()
                    )
                );
                RESULT_FLAG.set(true);
            }
        });
        nsh_core::prelude::view()
    }

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(900.), Points(700.)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<RestoredPendingHarness>(|| ()));
    for _ in 0..80 {
        core.run_component_tasks();
        let _ = core.commit();
        if RESULT_FLAG.get() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("restored pending draft did not populate selection and inspect state");
}

#[test]
fn conversation_forwards_link_media_hosts_and_wires_composer_focus() {
    use nsh_core::prelude::{SharedString, use_context};
    use octarium_ui_kit::file_links::FileOpenHost;
    use octarium_ui_text::{
        image::ImageRequest,
        markdown::{ImageLoadFuture, ImageSourceHost},
    };

    thread_local! {
        static CONTEXTS_OK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    CONTEXTS_OK.set(false);

    #[component]
    fn ConversationContextHarness() -> impl IntoElement {
        let host = host();
        let load_sink: octarium_ui_text::markdown::ImageLoadSink = Rc::new(|_, _| {
            Box::pin(async {
                Ok(ImageRequest::new(
                    std::sync::Arc::from(Vec::new()),
                    "image/png",
                    "probe",
                ))
            }) as ImageLoadFuture
        });
        host.services()
            .register(Rc::new(ImageSourceHost::new("test-scope", load_sink)));
        host.services().register(Rc::new(FileOpenHost {
            label: SharedString::from("test-files"),
            anchor: None,
            open: Rc::new(|_| true),
        }));
        let plugin = seeded();
        let state = super::shared_state(&plugin.state);
        let el = super::conversation::conversation(super::conversation::ConversationContext {
            key: key(),
            binding: state,
            host,
        });
        assert!(use_context::<ImageSourceHost>().is_some());
        assert!(use_context::<FileOpenHost>().is_some());
        CONTEXTS_OK.set(true);
        el
    }

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(800.), Points(600.)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<ConversationContextHarness>(|| ()));
    core.run_component_tasks();
    let _ = core.commit();
    assert!(CONTEXTS_OK.get());
}

#[tokio::test]
async fn local_draft_workspace_send_clears_payload_on_success_and_keeps_draft_on_error() {
    use crate::composer::view::DraftAttachment;
    use crate::surface::{DraftHost, DraftOrigin, DraftWorkspaceCreator, LocalDraft};
    use nsh_core::prelude::untracked;
    use octarium_api::workspace::drafts::WorkspaceDraftAttachment;

    let root = tempfile::tempdir().unwrap();
    thread_local! {
        static TEST_ROOT: RefCell<std::path::PathBuf> = RefCell::default();
        static CREATED: RefCell<Option<(octarium_api::WorkspaceKey, u64)>> = RefCell::default();
        static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    TEST_ROOT.set(root.path().to_path_buf());
    CREATED.set(None);
    DONE.set(false);

    #[component]
    fn SendHarness() -> impl IntoElement {
        let hosts = computed(|| {
            let registry = octarium_api::ServiceId {
                backend: key().workspace.backend,
                epoch: 5,
            };
            let proj = octarium_domain::workspace::ProjectId::from_persisted_path(
                std::path::Path::new("/project-direct-send"),
            )
            .unwrap();
            vec![DraftHost {
                registration: None,
                label: "Host".into(),
                registry: registry.clone(),
                projects: vec![(
                    "DirectProject".into(),
                    DraftOrigin {
                        workspace: None,
                        request: 1,
                        registry,
                        project: proj,
                    },
                )],
            }]
        });
        let local = LocalDraft::open(TEST_ROOT.with_borrow(Clone::clone), hosts);
        let phase = nsh_core::prelude::signal(0_u8);
        let expected_ws = key().workspace;
        nsh_core::prelude::effect(move || {
            let ready = local.ready.get();
            let sending = local.sending.get();
            match phase.get() {
                0 if ready && !sending => {
                    untracked(|| {
                        let proj = octarium_domain::workspace::ProjectId::from_persisted_path(
                            std::path::Path::new("/project-direct-send"),
                        )
                        .unwrap();
                        assert!(local.select_project(
                            octarium_api::workspace::drafts::WorkspaceDraftProjectSelection {
                                backend: key().workspace.backend,
                                project: proj,
                            }
                        ));
                        local.text("create workspace prompt".into());
                        local.attachments(&[DraftAttachment {
                            occurrence: 1,
                            attachment: WorkspaceDraftAttachment::TextFile {
                                name: "notes.txt".into(),
                                text: "contents".into(),
                            },
                        }]);
                        let origin = local.origin().expect("origin ready");
                        let failing = Rc::new(DraftWorkspaceCreator(Rc::new(|_| {
                            Box::pin(async { Err("daemon offline".to_owned()) })
                        })));
                        local.start_workspace_send(
                            failing,
                            super::DraftWorkspaceCreation {
                                origin,
                                title: "create workspace prompt".into(),
                                worktree_base: None,
                            },
                            |ws, req| CREATED.set(Some((ws, req))),
                        );
                        phase.set(1);
                    });
                }
                1 if !sending => {
                    untracked(|| {
                        assert!(CREATED.with_borrow(Option::is_none));
                        assert_eq!(
                            local.feedback.get_untracked().as_deref(),
                            Some("daemon offline")
                        );
                        let (kept_text, kept_entries) = local.initial();
                        assert_eq!(kept_text, "create workspace prompt");
                        assert_eq!(kept_entries.len(), 1);

                        let origin = local.origin().expect("origin ready");
                        let ws_reply = expected_ws.clone();
                        let succeeding = Rc::new(DraftWorkspaceCreator(Rc::new(move |_| {
                            let ws = ws_reply.clone();
                            Box::pin(async move { Ok((ws, 42)) })
                        })));
                        local.start_workspace_send(
                            succeeding,
                            super::DraftWorkspaceCreation {
                                origin,
                                title: "create workspace prompt".into(),
                                worktree_base: None,
                            },
                            |ws, req| CREATED.set(Some((ws, req))),
                        );
                        phase.set(2);
                    });
                }
                2 if !sending => {
                    untracked(|| {
                        assert_eq!(
                            CREATED.with_borrow(Clone::clone),
                            Some((expected_ws.clone(), 42))
                        );
                        assert_eq!(local.feedback.get_untracked(), None);
                        let (cleared_text, cleared_entries) = local.initial();
                        assert!(cleared_text.is_empty());
                        assert!(cleared_entries.is_empty());
                        phase.set(3);
                        DONE.set(true);
                    });
                }
                _ => {}
            }
        });
        nsh_core::prelude::view()
    }

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(900.), Points(700.)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SendHarness>(|| ()));
    for _ in 0..100 {
        core.run_component_tasks();
        let _ = core.commit();
        if DONE.get() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("workspace direct send test did not settle");
}

#[test]
fn session_tab_status_lights_follow_runtime_completion_read_decay_and_workspace_rollup() {
    use nsh_core::prelude::signal;
    use octarium_api::{BackendId, ServiceId, SessionKey, WorkspaceKey};
    use octarium_domain::{RuntimeState, SessionId, workspace::WorkspaceId};
    use octarium_ui_kit::style::StatusLight;
    use octarium_ui_surface::frame::activity::Outcome;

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

    state
        .scope
        .set(octarium_ui_core::runtime::scope::ScopeStamp {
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
            crate::window::tab::SessionTabSnapshot {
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
            crate::window::tab::SessionTabSnapshot {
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
    state
        .scope
        .set(octarium_ui_core::runtime::scope::ScopeStamp {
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
    use octarium_ui_core::runtime::scope::ScopeStamp;
    use tokio::sync::Notify;

    let wake = std::sync::Arc::new(Notify::new());
    let slot = crate::plugin::SessionsSlot::new(wake);
    let scope = ScopeStamp {
        request: 7,
        service: Some(octarium_api::ServiceId {
            backend: key().workspace.backend.clone(),
            epoch: 1,
        }),
        workspace: Some(key().workspace),
    };
    let pub_val = crate::plugin::SessionsPublication {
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
fn session_tab_menu_rename_validates_acquires_guards_and_submits_title() {
    use nsh_core::{
        EventKind, EventPayload, MountItem, NodeId, PayloadValue, Size,
        element::JsEvent,
        prelude::{Element, ParentElement, Signal, Styled, element_ref, signal, view},
    };
    use octarium_api::{Backend, Command, CommandResult, ServiceId};
    use octarium_domain::{RuntimeState, SessionId, SessionSummary};
    use octarium_transport::TransportError;
    use octarium_ui_core::{
        ipc::{control_lane::ControlLane, outbound::Outbound, request::Requests},
        runtime::{
            scope::{ScopeAttachment, ScopeStamp},
            tasks::TaskRunner,
            worker::{RuntimeEnv, WorkerEvent, WorkerHost, WorkerPlugin},
        },
    };
    use std::{
        any::Any,
        collections::HashMap,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64},
        },
        time::{Duration, Instant},
    };
    use tokio::sync::Notify;

    struct DummyTransport;
    impl octarium_transport::Transport for DummyTransport {
        fn send(&mut self, _frame: &[u8]) -> Result<(), TransportError> {
            Ok(())
        }
        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            Err(TransportError::Closed)
        }
    }

    struct MockOwner {
        key: octarium_api::WorkspaceKey,
        service: ServiceId,
        backend: octarium_api::BackendHandle,
        requests: Arc<Requests>,
    }
    impl crate::runtime::SessionsWorkspaceOwner for MockOwner {
        fn key(&self) -> &octarium_api::WorkspaceKey {
            &self.key
        }
        fn backend(&self) -> octarium_api::BackendHandle {
            self.backend.clone()
        }
        fn detail_workspace(&self) -> crate::controller::details::DetailWorkspace<'_> {
            crate::controller::details::DetailWorkspace {
                requests: &self.requests,
                key: &self.key,
                service: &self.service,
                retired: false,
            }
        }
        fn is_invalidated(&self) -> bool {
            false
        }
    }

    #[derive(Default)]
    struct DummyWorkerHost {
        request: u64,
        tasks: TaskRunner,
    }
    impl WorkerHost for DummyWorkerHost {
        fn request(&self) -> u64 {
            self.request
        }
        fn stopping(&self) -> bool {
            false
        }
        fn tasks(&mut self) -> &mut dyn octarium_ui_core::runtime::tasks::FeatureTasks {
            &mut self.tasks
        }
        fn wake_ui(&self) {}
        fn advance(
            &mut self,
            next: u64,
            commit: &mut dyn FnMut() -> Result<(), String>,
        ) -> Result<(), String> {
            commit()?;
            self.request = next;
            Ok(())
        }
    }
    fn noop_err(_: octarium_ui_core::ipc::request::RequestError) -> octarium_api::BackendError {
        octarium_api::BackendError::new(octarium_api::ErrorCode::Closed, "dummy")
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let _rt_guard = rt.enter();
    let temp = tempfile::tempdir().unwrap();
    let backend = crate::controller::workspace::client::tests::CommandBackend::new(16);
    let session = backend.session("session-rename-1");
    let service = backend.identity();
    backend.publish_session(
        SessionSummary {
            id: SessionId::new("session-rename-1"),
            session_file: None,
            workspace_root: std::path::PathBuf::from("/workspace"),
            name: Some("Initial Title".into()),
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Idle,
            unread_activity: false,
        },
        false,
        None,
    );

    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(1)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: temp.path().to_path_buf(),
    };
    let (handle, mut feature) = crate::plugin::build::<MockOwner>(&env, rt.handle().clone(), None);
    let lane = Arc::new(ControlLane::new(Box::new(DummyTransport), |_| Vec::new()));
    let outbound = Arc::new(Outbound::new(
        Box::new(DummyTransport),
        octarium_protocol::Limits::default(),
        lane,
    ));
    let requests = Arc::new(Requests::new(
        outbound,
        octarium_protocol::ServerIdentity {
            backend_id: "sessions-surface".into(),
            epoch: octarium_protocol::Epoch(1),
            hostname: None,
        },
    ));
    let owner: Arc<dyn Any + Send + Sync> = Arc::new(MockOwner {
        key: backend.workspace.clone(),
        service: service.clone(),
        backend: backend.clone(),
        requests: requests.clone(),
    });
    let root = std::path::PathBuf::from("/workspace");
    let scope = ScopeAttachment {
        request: 1,
        incarnation: 1,
        service: &service,
        daemon_service: &service,
        workspace: &backend.workspace,
        root: &root,
        requests: &requests,
        owner: &owner,
        store: None,
        reconnecting: false,
        hints: &(),
        map_request_error: noop_err,
    };
    let mut worker_host = DummyWorkerHost {
        request: 1,
        ..Default::default()
    };
    feature.event(WorkerEvent::Connected, &mut worker_host);
    feature.event(
        WorkerEvent::ScopeAttached { scope: &scope },
        &mut worker_host,
    );
    feature.poll(&mut worker_host);
    let pub_scope = ScopeStamp {
        request: 1,
        service: Some(service.clone()),
        workspace: Some(backend.workspace.clone()),
    };
    let pub_val = handle
        .take_for_scope(&pub_scope)
        .expect("initial publication");

    type SeedState = (
        crate::plugin::SessionsHandle,
        octarium_api::SessionKey,
        ScopeStamp,
        crate::plugin::SessionsPublication,
    );
    type MountedState = (
        HostBridge,
        Rc<super::worker::SessionBinding>,
        Signal<bool>,
        Rc<RefCell<Vec<octarium_ui_surface::plugin::HostCommand>>>,
    );
    thread_local! {
        static SEED: RefCell<Option<SeedState>> = const { RefCell::new(None) };
        static HARNESS: RefCell<Option<MountedState>> = const { RefCell::new(None) };
    }
    SEED.with(|slot| *slot.borrow_mut() = Some((handle, session.clone(), pub_scope, pub_val)));
    HARNESS.with(|slot| *slot.borrow_mut() = None);

    #[component]
    fn SessionRenameHarness() -> impl IntoElement {
        nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
        let (handle, session, pub_scope, pub_val) =
            SEED.with(|slot| slot.borrow_mut().take().unwrap());
        let connected = signal(true);
        let mut snap = snapshot();
        snap.connected = computed(move || connected.get());
        snap.connection_epoch = computed(|| 1);
        let dispatched: Rc<RefCell<Vec<octarium_ui_surface::plugin::HostCommand>>> =
            Rc::new(RefCell::new(Vec::new()));
        let command_log = dispatched.clone();
        let host = HostBridge::new(
            snap,
            HostDependencies::new(Rc::new(move |cmd| {
                command_log.borrow_mut().push(cmd);
            })),
        );
        let binding = super::worker::SessionBinding::new(Some(handle));
        binding.scope.set(pub_scope);
        binding
            .window
            .store
            .update(|store| store.apply(pub_val, false));

        let plugin = SessionsPlugin::new();
        let _ = plugin.state.set(binding.clone());
        let mut registry = PluginRegistry::new();
        registry.install(&plugin).unwrap();

        let provider = registry.provider(SESSION_KIND).unwrap();
        let instance =
            provider.instantiate(crate::window::identity::resource(&session), host.clone());
        let overlay = provider
            .mount_shell_overlay(host.clone())
            .expect("session rename overlay");
        let inline_editor = instance
            .tab_inline_editor()
            .expect("session inline tab editor");
        HARNESS.with(|slot| *slot.borrow_mut() = Some((host, binding, connected, dispatched)));
        let entries = Rc::new(instance.tab_menu_entries());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "rename");
        let open_entries = entries.clone();
        let disabled_entries = entries;
        let btn_ref = element_ref();
        view()
            .w_full()
            .h_full()
            .child(
                nsh_base::button()
                    .element_ref(&btn_ref)
                    .accessibility_label(|| Some("Open session rename".into()))
                    .disabled(move || (disabled_entries[0].disabled)())
                    .on_press(move || (open_entries[0].on_select)(btn_ref)),
            )
            .child(
                nsh_base::button()
                    .accessibility_label(|| Some("Toggle session connection".into()))
                    .on_press(move || connected.update(|c| *c = !*c)),
            )
            .child(nsh_core::prelude::each(
                move || inline_editor.active.get().into_iter().collect::<Vec<_>>(),
                Rc::as_ptr,
                move |_, _| (inline_editor.mount)(),
            ))
            .child(overlay)
    }

    let size = Size::new(Points(1000.0), Points(700.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_environment(nsh_core::element::Environment {
        window: size,
        os: nsh_core::platform::Os::MacOs,
        idiom: nsh_core::platform::Idiom::Desktop,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SessionRenameHarness>(|| ()));

    #[derive(Default)]
    struct Capture {
        labels: HashMap<NodeId, String>,
        ids: HashMap<String, NodeId>,
        input_values: HashMap<NodeId, String>,
        disabled_state: HashMap<NodeId, bool>,
        visible_text: HashMap<NodeId, String>,
    }
    impl Capture {
        fn drain(&mut self, core: &mut Core<ApproxTextEngine>) {
            for _ in 0..24 {
                let mut events = Vec::new();
                core.take_events(&mut events);
                for event in events {
                    match event {
                        JsEvent::LayoutListener {
                            host,
                            id,
                            listener,
                            frame,
                        } => {
                            core.component_layout(host, id, &listener, frame);
                        }
                        JsEvent::Event(id, kind, payload) => {
                            core.component_event(id, kind, &payload);
                        }
                        _ => {}
                    }
                }
                core.run_component_tasks();
                let Some(batch) = core.commit() else {
                    continue;
                };
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            self.ids.retain(|_, node| *node != id);
                            if let Some(test_id) = props.test_id {
                                self.ids.insert(test_id.to_string(), id);
                            }
                            if let Some(label) = props.accessibility.label {
                                self.labels.insert(id, label.to_string());
                            }
                            self.disabled_state
                                .insert(id, props.accessibility.state.disabled);
                        }
                        MountItem::AccessibilityLabel { id, label } => {
                            if let Some(label) = label {
                                self.labels.insert(id, label.to_string());
                            } else {
                                self.labels.remove(&id);
                            }
                        }
                        MountItem::InputValue { id, text, .. } => {
                            self.input_values.insert(id, text);
                        }
                        MountItem::Text { id, text, .. } => {
                            self.visible_text.insert(id, text.text.to_string());
                        }
                        MountItem::Delete { id } => {
                            self.labels.remove(&id);
                            self.ids.retain(|_, node| *node != id);
                            self.input_values.remove(&id);
                            self.disabled_state.remove(&id);
                            self.visible_text.remove(&id);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    let mut cap = Capture::default();
    cap.drain(&mut core);

    let (host, binding, connected, dispatched) =
        HARNESS.with(|slot| slot.borrow_mut().take().unwrap());

    let open_id = cap
        .labels
        .iter()
        .find_map(|(id, label)| (label == "Open session rename").then_some(*id))
        .expect("open button");
    let toggle_conn_id = cap
        .labels
        .iter()
        .find_map(|(id, label)| (label == "Toggle session connection").then_some(*id))
        .expect("toggle connection button");

    assert!(!cap.disabled_state[&open_id]);
    assert!(core.component_event(toggle_conn_id, EventKind::Press, &EventPayload::None));
    cap.drain(&mut core);
    assert!(cap.disabled_state[&open_id]);
    assert!(core.component_event(toggle_conn_id, EventKind::Press, &EventPayload::None));
    cap.drain(&mut core);
    assert!(!cap.disabled_state[&open_id]);

    assert!(core.component_event(open_id, EventKind::Press, &EventPayload::None));
    cap.drain(&mut core);

    // Inline tab editor opens without blocking navigation or mounting a modal dialog.
    assert!(!host.guards().is_active(GuardKind::ModalConfirm));
    assert!(!cap.ids.contains_key("shared-naming-dialog"));
    assert!(cap.ids.contains_key("tab-inline-rename"));
    assert!(cap.disabled_state[&open_id]);
    let input_id = *cap.ids.get("shared-name-input").unwrap_or_else(|| {
        panic!(
            "missing rename input field; ids={:?} labels={:?}",
            cap.ids, cap.labels
        )
    });
    assert_eq!(
        cap.input_values.get(&input_id).map(String::as_str),
        Some("Initial Title")
    );

    // Composition acquires GuardKind::ImeComposition.
    assert!(core.component_event(
        input_id,
        EventKind::CompositionChange,
        &EventPayload::Map(vec![
            ("composing", PayloadValue::Bool(true)),
            ("text", PayloadValue::Str("x".into())),
        ]),
    ));
    cap.drain(&mut core);
    assert!(host.guards().is_active(GuardKind::ImeComposition));
    assert!(core.component_event(
        input_id,
        EventKind::CompositionChange,
        &EventPayload::Map(vec![
            ("composing", PayloadValue::Bool(false)),
            ("text", PayloadValue::Str(String::new())),
        ]),
    ));
    cap.drain(&mut core);
    assert!(!host.guards().is_active(GuardKind::ImeComposition));

    // Empty name -> Save disabled and submitting emits validation toast.
    core.input_changed(input_id, "   ", 1);
    assert!(core.component_event(
        input_id,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "   ".into(),
            count: 1,
        },
    ));
    cap.drain(&mut core);
    let save_id = cap
        .labels
        .iter()
        .find_map(|(id, label)| (label == "Save").then_some(*id))
        .expect("save button");
    assert!(cap.disabled_state[&save_id]);
    dispatched.borrow_mut().clear();
    assert!(core.component_event(
        input_id,
        EventKind::SubmitEditing,
        &EventPayload::Text {
            text: "   ".into(),
            count: 1,
        },
    ));
    cap.drain(&mut core);
    assert!(
        dispatched.borrow().iter().any(|cmd| matches!(
            cmd,
            octarium_ui_surface::plugin::HostCommand::ShowToast {
                level: octarium_ui_kit::design::FeedbackLevel::Error,
                ..
            }
        )),
        "expected error validation toast, got {:?}",
        *dispatched.borrow()
    );

    // Valid name -> Save enabled and submits SetSessionTitle.
    core.input_changed(input_id, "Renamed Session", 1);
    assert!(core.component_event(
        input_id,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "Renamed Session".into(),
            count: 1,
        },
    ));
    cap.drain(&mut core);
    assert!(!cap.disabled_state[&save_id]);
    assert!(core.component_event(save_id, EventKind::Press, &EventPayload::None));
    cap.drain(&mut core);
    feature.poll(&mut worker_host);

    let admitted = rt.block_on(async {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(admitted) = backend.try_next() {
                return admitted;
            }
            assert!(Instant::now() < deadline, "rename command was not admitted");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    assert!(matches!(
        &admitted.payload,
        Command::SetSessionTitle { session: target, name }
            if target == &session && name.as_deref() == Some("Renamed Session")
    ));
    admitted
        .completion
        .complete(Ok(CommandResult::Applied { revision: 12 }))
        .unwrap();

    // Poll until the spawned 30ms task / ticket settles and exits inline tab editing.
    let deadline = Instant::now() + Duration::from_secs(2);
    while cap.ids.contains_key("tab-inline-rename") {
        assert!(
            Instant::now() < deadline,
            "session inline tab rename did not close"
        );
        rt.block_on(tokio::time::sleep(Duration::from_millis(10)));
        cap.drain(&mut core);
    }
    assert!(!cap.ids.contains_key("shared-name-input"));
    assert!(!cap.disabled_state[&open_id]);
    drop((binding, connected));
    feature.event(WorkerEvent::Shutdown, &mut worker_host);
    feature.finished();
}

#[test]
fn sidebar_sessions_section_projects_open_tucked_draft_and_runtime_states_independently_of_history() {
    use nsh_core::{EventKind, EventPayload, MountItem, Points, Size};
    use octarium_api::{SessionKey, ServiceId};
    use octarium_domain::{RuntimeState, SessionId};
    use octarium_i18n::message::MessageId;
    use octarium_ui_surface::frame::{FrameServices, FrameState};

    #[derive(Default)]
    struct Capture {
        ids: std::collections::HashMap<String, nsh_core::NodeId>,
        texts: std::collections::HashMap<nsh_core::NodeId, String>,
        labels: std::collections::HashMap<nsh_core::NodeId, String>,
    }

    impl Capture {
        fn drain(&mut self, core: &mut Core<ApproxTextEngine>) {
            for _ in 0..8 {
                core.run_component_tasks();
                if let Some(batch) = core.commit() {
                    for item in batch.items {
                        match item {
                            MountItem::ViewProps { id, props } => {
                                self.ids.retain(|_, node| *node != id);
                                if let Some(tid) = props.test_id {
                                    self.ids.insert(tid.to_string(), id);
                                }
                                if let Some(lbl) = props.accessibility.label {
                                    self.labels.insert(id, lbl.to_string());
                                }
                            }
                            MountItem::Text { id, text, .. } => {
                                self.texts.insert(id, text.text.to_string());
                            }
                            MountItem::Delete { id } => {
                                self.ids.retain(|_, node| *node != id);
                                self.texts.remove(&id);
                                self.labels.remove(&id);
                            }
                            _ => {}
                        }
                    }
                }
                let mut events = Vec::new();
                core.take_events(&mut events);
                if events.is_empty() {
                    break;
                }
            }
        }
    }

    let dispatched: Rc<RefCell<Vec<octarium_ui_surface::plugin::HostCommand>>> =
        Rc::new(RefCell::new(Vec::new()));
    thread_local! {
        static SIDEBAR_DISPATCHED: RefCell<
            Option<Rc<RefCell<Vec<octarium_ui_surface::plugin::HostCommand>>>>,
        > = const { RefCell::new(None) };
    }
    SIDEBAR_DISPATCHED.with(|slot| *slot.borrow_mut() = Some(dispatched.clone()));

    #[component]
    fn SidebarHarness() -> impl IntoElement {
        let dispatched = SIDEBAR_DISPATCHED.with(|slot| slot.borrow().clone().unwrap());
        nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
        let plugin = seeded();
        let state = super::shared_state(&plugin.state);
        let ws = key().workspace;
        let service = ServiceId {
            backend: ws.backend.clone(),
            epoch: 1,
        };
        let sk_active = SessionKey {
            workspace: ws.clone(),
            session: SessionId::new("s-active"),
        };
        let sk_tucked = SessionKey {
            workspace: ws.clone(),
            session: SessionId::new("s-tucked"),
        };
        let sk_perm = SessionKey {
            workspace: ws.clone(),
            session: SessionId::new("s-perm"),
        };
        let sk_hist = SessionKey {
            workspace: ws.clone(),
            session: SessionId::new("s-hist"),
        };

        let mut rows = Vec::new();
        for (sk, title, runtime, has_perm, has_draft) in [
            (&sk_active, "Active Session", RuntimeState::Idle, false, false),
            (&sk_tucked, "Tucked Session", RuntimeState::Running, false, false),
            (
                &sk_perm,
                "Permission Session",
                RuntimeState::WaitingForInput,
                true,
                false,
            ),
            (&sk_hist, "History Draft Session", RuntimeState::Idle, false, true),
        ] {
            let mut row = crate::reading::row::SessionRow::from_snapshot(
                &crate::controller::test_snapshot(sk),
                Default::default(),
                0,
            );
            row.title = title.into();
            row.state = runtime;
            if has_perm {
                row.permissions.push(crate::controller::PermissionView {
                    target: crate::controller::PermissionTarget {
                        service: service.clone(),
                        session: (*sk).clone(),
                        generation: 1,
                        incarnation: Some(1),
                        request: "req-1".into(),
                    },
                    request: octarium_domain::session::permission::PermissionRequest::new(
                        "req-1".into(),
                        "bash".into(),
                        "Run tool".into(),
                        Vec::new(),
                    ),
                    enabled: true,
                    status: "waiting".into(),
                });
            }
            if has_draft {
                row.composer.text = "unsent prompt".into();
            }
            rows.push(row);
        }
        state.scope.set(octarium_ui_core::runtime::scope::ScopeStamp {
            request: 1,
            service: Some(service),
            workspace: Some(ws),
        });
        state.window.store.update(|store| store.rows = rows);

        let mut registry = PluginRegistry::new();
        registry.install(&plugin).unwrap();
        let snap = snapshot();
        let sink = dispatched.clone();
        let services = FrameServices::default();
        let mut frame = FrameState::new(
            registry,
            snap,
            services,
            [0.0, 0.0, 1280.0, 800.0],
        );
        let res_active = crate::window::identity::resource(&sk_active);
        let res_tucked = crate::window::identity::resource(&sk_tucked);
        frame
            .open_panel(
                SurfaceSlot::Tiling,
                res_active.clone(),
                octarium_ui_surface::plugin::PlacementHint::ActivePane,
            )
            .unwrap();
        frame
            .open_panel(
                SurfaceSlot::Tiling,
                res_tucked.clone(),
                octarium_ui_surface::plugin::PlacementHint::Companion,
            )
            .unwrap();
        let tucked_leaf = frame.active_leaf();
        frame.tuck_leaf(tucked_leaf);

        let _sections = frame.sidebar_sections();

        // Wire section click commands into our test spy by mounting directly from
        // SessionProvider with the frame's live snapshot memos.
        let bridge = frame.host_bridge();
        let spy_bridge = HostBridge::new(
            bridge.snapshot.clone(),
            HostDependencies::new(Rc::new(move |cmd| sink.borrow_mut().push(cmd))),
        );
        let spy_section = frame
            .registry()
            .provider(SESSION_KIND)
            .unwrap()
            .mount_sidebar_section(spy_bridge)
            .unwrap();
        use nsh_core::element::{ParentElement, Styled};
        nsh_core::prelude::view()
            .w(nsh_core::prelude::px(280.0))
            .flex_col()
            .child(spy_section)
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(300.0), Points(700.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SidebarHarness>(|| ()));
    let mut cap = Capture::default();
    cap.drain(&mut core);

    assert!(cap.ids.contains_key("sidebar-workspace-sessions"));
    assert!(cap.ids.contains_key("sidebar-create-session"));
    assert!(cap.ids.contains_key("sidebar-open-sessions"));
    assert!(cap.ids.contains_key("sidebar-history-sessions"));

    let en = |id| I18n::new(SupportedLocale::EnUs).tr(id, &[]);
    assert!(cap.texts.values().any(|t| t == "Active Session"));
    assert!(cap.texts.values().any(|t| t == "Tucked Session"));
    assert!(cap.texts.values().any(|t| t == "Permission Session"));
    assert!(cap.texts.values().any(|t| t == "History Draft Session"));
    for state in [
        MessageId::NavigatorSessionStateActive,
        MessageId::NavigatorSessionStateOpen,
        MessageId::NavigatorSessionStateTucked,
        MessageId::NavigatorSessionStateAwaitingPermission,
        MessageId::NavigatorSessionStateDraft,
    ] {
        let label = en(state);
        assert!(
            !cap.texts.values().any(|t| t == &label),
            "session rows must not render a trailing status label: {label}"
        );
    }

    let history_btn = cap
        .labels
        .iter()
        .find_map(|(id, l)| l.contains("History Draft Session").then_some(*id))
        .expect("history session button");
    assert!(core.component_event(history_btn, EventKind::Press, &EventPayload::None));
    cap.drain(&mut core);
    assert!(dispatched.borrow().iter().any(|cmd| matches!(
        cmd,
        octarium_ui_surface::plugin::HostCommand::OpenPanel {
            placement: octarium_ui_surface::plugin::PlacementHint::NewStage,
            ..
        }
    )));

    dispatched.borrow_mut().clear();
    let tucked_btn = cap
        .labels
        .iter()
        .find_map(|(id, l)| l.contains("Tucked Session").then_some(*id))
        .expect("tucked session button");
    assert!(core.component_event(tucked_btn, EventKind::Press, &EventPayload::None));
    cap.drain(&mut core);
    assert!(dispatched.borrow().iter().any(|cmd| matches!(
        cmd,
        octarium_ui_surface::plugin::HostCommand::RestoreTucked(_)
    )));
}

#[test]
fn native_composer_retains_instance_draft_and_generation_scoped_receipts_across_drawer_toggle_resize_and_pane_switches() {
    use nsh_core::{MountItem, element::JsEvent, prelude::*};
    use octarium_i18n::message::MessageId;
    use octarium_ui_surface::{
        frame::{FrameServices, FrameState, WorkspaceFrame},
        plugin::{DrawerSpec, HostCommand, PanelInstance},
    };

    struct StubDrawerProvider;
    struct StubDrawerInstance;
    impl PanelInstance for StubDrawerInstance {
        fn mount(&self) -> AnyElement {
            view().test_id("stub-right-drawer").into_element()
        }
    }
    impl octarium_ui_surface::plugin::PanelProvider for StubDrawerProvider {
        fn descriptor(&self) -> octarium_ui_surface::plugin::PanelDescriptor {
            octarium_ui_surface::plugin::PanelDescriptor::new(
                "mock.tools.drawer",
                SurfaceSlot::RightDrawer,
                MountMode::Inline,
            )
            .with_drawer(DrawerSpec::new(
                "mock.tools.drawer",
                MessageId::ShellInspectorGit,
                "git",
                10,
            ))
        }
        fn instantiate(&self, _: ResourceKey, _: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(StubDrawerInstance)
        }
    }

    thread_local! {
        static CAPTURED_ROWS: RefCell<Option<Vec<crate::reading::row::SessionRow>>> =
            const { RefCell::new(None) };
    }

    #[component]
    fn SplitDrawerComposerHarness() -> impl IntoElement {
        let mut registry = PluginRegistry::new();
        let plugin = seeded();
        let second = octarium_api::SessionKey {
            session: octarium_domain::SessionId::new("s2"),
            ..key()
        };
        let state_binding = super::shared_state(&plugin.state);
        state_binding.window.store.update(|store| {
            let mut row = store.rows[0].clone();
            row.key = second.clone();
            row.title = "Review".into();
            row.incarnation = Some(1);
            store.rows.push(row);
        });
        registry.install(&plugin).unwrap();
        registry
            .register_provider(Rc::new(StubDrawerProvider))
            .unwrap();

        let mut state = FrameState::new(
            registry,
            snapshot(),
            FrameServices::default(),
            [0., 0., 1280., 800.],
        );
        let first = state.ensure_primary(0).unwrap().unwrap();
        let companion = state
            .open_panel(
                SurfaceSlot::Tiling,
                crate::window::identity::resource(&second),
                octarium_ui_surface::plugin::PlacementHint::Companion,
            )
            .unwrap();
        state.focus_instance(&first);
        let revision = signal(0_u64);
        let frame = Rc::new(RefCell::new(WorkspaceFrame::new(state)));
        let content = WorkspaceFrame::mount(frame.clone(), revision.read_only());
        let resize_frame = frame.clone();
        let toggle_drawer = frame.clone();
        let close_drawer = frame.clone();
        let switch_first = frame.clone();
        let switch_second = frame;
        view()
            .flex_col()
            .w_full()
            .h_full()
            .on_layout(move |bounds: &Bounds<Points>| {
                let rect = [0., 0., bounds.size.width.0, bounds.size.height.0];
                if resize_frame.borrow().state().viewport() != rect {
                    {
                        let mut f = resize_frame.borrow_mut();
                        f.state_mut().set_viewport(rect);
                        f.sync();
                    }
                    revision.update(|n| *n += 1);
                }
            })
            .child(
                nsh_base::button()
                    .accessibility_label("Toggle Drawer Open")
                    .on_press(move || {
                        {
                            let mut f = toggle_drawer.borrow_mut();
                            f.state_mut()
                                .apply_command(None, HostCommand::ShowDrawer("mock.tools.drawer"))
                                .unwrap();
                            f.sync();
                        }
                        revision.update(|n| *n += 1);
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Close Drawer Now")
                    .on_press(move || {
                        {
                            let mut f = close_drawer.borrow_mut();
                            f.state_mut().close_drawer();
                            f.sync();
                        }
                        revision.update(|n| *n += 1);
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Focus Second")
                    .on_press(move || {
                        {
                            let mut f = switch_second.borrow_mut();
                            f.state_mut().focus_instance(&companion);
                            f.sync();
                        }
                        revision.update(|n| *n += 1);
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Focus First")
                    .on_press(move || {
                        {
                            let mut f = switch_first.borrow_mut();
                            f.state_mut().focus_instance(&first);
                            f.sync();
                        }
                        revision.update(|n| *n += 1);
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Capture Rows")
                    .on_press(move || {
                        CAPTURED_ROWS.with(|slot| {
                            *slot.borrow_mut() = Some(crate::store::rows(state_binding.window.store));
                        });
                    }),
            )
            .child(content)
    }

    let mut core = Core::new(ApproxTextEngine, nsh_core::Size::new(Points(1280.0), Points(800.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SplitDrawerComposerHarness>(|| ()));

    let mut editors = std::collections::HashSet::new();
    let mut labels = std::collections::HashMap::new();
    let drain = |core: &mut Core<ApproxTextEngine>,
                 editors: &mut std::collections::HashSet<nsh_core::NodeId>,
                 labels: &mut std::collections::HashMap<String, nsh_core::NodeId>| {
        for _ in 0..8 {
            let mut events = Vec::new();
            core.take_events(&mut events);
            for event in events {
                if let JsEvent::LayoutListener {
                    host,
                    id,
                    listener,
                    frame,
                } = event
                {
                    core.component_layout(host, id, &listener, frame);
                }
            }
            core.run_component_tasks();
            let Some(batch) = core.commit() else { continue };
            for item in batch.items {
                match item {
                    MountItem::Component { id, name }
                        if name.as_ref() == crate::composer::NATIVE_COMPONENT =>
                    {
                        assert!(editors.insert(id), "native composer remounted unexpectedly");
                    }
                    MountItem::ViewProps { id, props } => {
                        if let Some(lbl) = props.accessibility.label {
                            labels.insert(lbl.to_string(), id);
                        }
                    }
                    MountItem::Delete { id } => {
                        assert!(!editors.contains(&id), "native composer was disposed");
                    }
                    _ => {}
                }
            }
        }
    };

    drain(&mut core, &mut editors, &mut labels);
    assert_eq!(editors.len(), 2);

    // Toggle drawer open -> resize -> rapid focus switch s2 -> s1 -> close drawer -> resize back.
    core.component_event(labels["Toggle Drawer Open"], nsh_core::EventKind::Press, &nsh_core::EventPayload::None);
    drain(&mut core, &mut editors, &mut labels);
    core.set_viewport(nsh_core::Size::new(Points(820.0), Points(800.0)));
    drain(&mut core, &mut editors, &mut labels);
    core.component_event(labels["Focus Second"], nsh_core::EventKind::Press, &nsh_core::EventPayload::None);
    core.component_event(labels["Focus First"], nsh_core::EventKind::Press, &nsh_core::EventPayload::None);
    drain(&mut core, &mut editors, &mut labels);
    core.component_event(labels["Close Drawer Now"], nsh_core::EventKind::Press, &nsh_core::EventPayload::None);
    core.set_viewport(nsh_core::Size::new(Points(1280.0), Points(800.0)));
    drain(&mut core, &mut editors, &mut labels);
    assert_eq!(editors.len(), 2);

    // Verify generation/incarnation receipt isolation on HostModel::project across sessions:
    core.component_event(
        labels["Capture Rows"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    );
    drain(&mut core, &mut editors, &mut labels);
    let rows = CAPTURED_ROWS.with(|slot| slot.borrow_mut().take().unwrap());
    let s1 = key();
    let s2 = octarium_api::SessionKey {
        session: octarium_domain::SessionId::new("s2"),
        ..s1.clone()
    };
    let projected_s1 = crate::window::HostModel::project(
        1,
        true,
        Some(&s1.workspace.clone()),
        None,
        5,
        None,
        &rows,
        &crate::window::HostId {
            key: s1.clone(),
            incarnation: rows.iter().find(|r| r.key == s1).and_then(|r| r.incarnation),
        },
        false,
    );
    let projected_stale_incarnation = crate::window::HostModel::project(
        1,
        true,
        Some(&s1.workspace.clone()),
        None,
        5,
        None,
        &rows,
        &crate::window::HostId {
            key: s1,
            incarnation: Some(999),
        },
        false,
    );
    assert_eq!(projected_s1.sessions.len(), 1);
    assert_ne!(projected_s1.sessions[0].key, s2);
    assert!(
        projected_stale_incarnation.sessions.is_empty(),
        "stale incarnation must fence late receipts"
    );
}

#[test]
fn sidebar_groups_multi_pane_split_stages_and_displays_spatial_slots() {
    use nsh_core::{
        Core, MountItem, NodeId, Points, Size,
        element::{ParentElement, Styled},
    };
    use octarium_api::{ServiceId, SessionKey};
    use octarium_domain::{SessionId, settings::locale::SupportedLocale};
    use octarium_i18n::{I18n, message::MessageId};
    use octarium_ui_surface::{
        frame::{FrameServices, FrameState},
        plugin::{PlacementHint, PluginRegistry, SurfaceSlot},
    };
    use std::collections::HashMap;

    #[component]
    fn MultiSplitSidebarHarness() -> impl IntoElement {
        nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
        let plugin = seeded();
        let state = super::shared_state(&plugin.state);
        let ws = key().workspace;
        let service = ServiceId {
            backend: ws.backend.clone(),
            epoch: 1,
        };
        let s_left = SessionKey {
            workspace: ws.clone(),
            session: SessionId::new("split-left"),
        };
        let s_right = SessionKey {
            workspace: ws.clone(),
            session: SessionId::new("split-right"),
        };
        let s_solo = SessionKey {
            workspace: ws.clone(),
            session: SessionId::new("solo-stage"),
        };
        let mut rows = Vec::new();
        for (sk, title) in [
            (&s_left, "Left Split Session"),
            (&s_right, "Right Split Session"),
            (&s_solo, "Solo Stage Session"),
        ] {
            let mut row = crate::reading::row::SessionRow::from_snapshot(
                &crate::controller::test_snapshot(sk),
                Default::default(),
                0,
            );
            row.title = title.into();
            rows.push(row);
        }
        state.scope.set(octarium_ui_core::runtime::scope::ScopeStamp {
            request: 1,
            service: Some(service),
            workspace: Some(ws),
        });
        state.window.store.update(|store| store.rows = rows);

        let mut registry = PluginRegistry::new();
        registry.install(&plugin).unwrap();
        let mut frame = FrameState::new(
            registry,
            snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1280.0, 800.0],
        );
        frame
            .open_panel(
                SurfaceSlot::Tiling,
                crate::window::identity::resource(&s_left),
                PlacementHint::ActivePane,
            )
            .unwrap();
        frame
            .open_panel(
                SurfaceSlot::Tiling,
                crate::window::identity::resource(&s_right),
                PlacementHint::SplitRight,
            )
            .unwrap();
        frame
            .open_panel(
                SurfaceSlot::Tiling,
                crate::window::identity::resource(&s_solo),
                PlacementHint::NewStage,
            )
            .unwrap();

        let section = frame.sidebar_sections().into_iter().next().unwrap();
        nsh_core::prelude::view()
            .w(nsh_core::prelude::px(280.0))
            .flex_col()
            .child(section)
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(300.0), Points(700.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<MultiSplitSidebarHarness>(|| ()));
    let mut split_groups = Vec::<NodeId>::new();
    let mut texts = HashMap::<NodeId, String>::new();
    for _ in 0..8 {
        core.run_component_tasks();
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        if props.test_id.as_deref() == Some("sidebar-split-group") {
                            split_groups.push(id);
                        }
                    }
                    MountItem::Text { id, text, .. } => {
                        texts.insert(id, text.text.to_string());
                    }
                    _ => {}
                }
            }
        }
        let mut events = Vec::new();
        core.take_events(&mut events);
        if events.is_empty() {
            break;
        }
    }

    let en = |id| I18n::new(SupportedLocale::EnUs).tr(id, &[]);
    assert_eq!(split_groups.len(), 1);
    assert!(!texts.values().any(|t| t == &en(MessageId::WorkspacePositionLeft)));
    assert!(!texts.values().any(|t| t == &en(MessageId::WorkspacePositionRight)));
    assert!(!texts.values().any(|t| t == &en(MessageId::NavigatorSessionStateActive)));
}

#[test]
fn sidebar_lists_open_listed_panels_alongside_sessions_including_split_groups() {
    use nsh_core::{
        Core, EventKind, EventPayload, MountItem, NodeId, Points, Size,
        element::{ParentElement, Styled},
    };
    use octarium_api::{ServiceId, SessionKey};
    use octarium_domain::{SessionId, settings::locale::SupportedLocale};
    use octarium_i18n::{I18n, message::MessageId};
    use octarium_ui_surface::{
        frame::{FrameServices, FrameState},
        plugin::{
            OctariumPlugin, PanelDescriptor, PanelInstance, PanelProvider, PlacementHint,
            PluginRegistry, ResourceKey, SurfaceSlot, TabPresentation,
        },
    };
    use std::collections::HashMap;

    const MOCK_TERMINAL_KIND: &str = "mock.sidebar.terminal";

    struct MockTerminalInstance {
        title: nsh_core::prelude::Memo<String>,
        a11y: nsh_core::prelude::Memo<String>,
    }

    impl PanelInstance for MockTerminalInstance {
        fn mount(&self) -> nsh_core::prelude::AnyElement {
            nsh_core::prelude::view().into_element()
        }

        fn tab_presentation(&self) -> Option<TabPresentation> {
            Some(TabPresentation {
                title: self.title,
                close_title: self.title,
                accessibility: self.a11y,
                dirty: nsh_core::prelude::computed(|| false),
                decoration: Rc::new(|| nsh_core::prelude::view().into_element()),
            })
        }

        fn tab_renders_status(&self) -> bool {
            true
        }
    }

    struct MockTerminalProvider;

    impl PanelProvider for MockTerminalProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new(MOCK_TERMINAL_KIND, SurfaceSlot::Tiling, MountMode::Inline)
                .listed_in_sidebar(true)
        }

        fn instantiate(&self, resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            let label = format!("Build Terminal ({})", resource.key);
            let title = nsh_core::prelude::computed(move || label.clone());
            Box::new(MockTerminalInstance { title, a11y: title })
        }
    }

    struct MockTerminalPlugin;

    impl OctariumPlugin for MockTerminalPlugin {
        fn id(&self) -> &'static str {
            MOCK_TERMINAL_KIND
        }

        fn register(&self, registry: &mut PluginRegistry) {
            registry
                .register_provider(Rc::new(MockTerminalPluginProvider))
                .unwrap();
        }
    }

    struct MockTerminalPluginProvider;

    impl PanelProvider for MockTerminalPluginProvider {
        fn descriptor(&self) -> PanelDescriptor {
            MockTerminalProvider.descriptor()
        }

        fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
            MockTerminalProvider.instantiate(resource, host)
        }
    }

    thread_local! {
        static SHARED_FRAME: RefCell<Option<Rc<RefCell<octarium_ui_surface::frame::WorkspaceFrame>>>> =
            const { RefCell::new(None) };
    }

    #[component]
    fn MixedSidebarHarness() -> impl IntoElement {
        nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
        let plugin = seeded();
        let state = super::shared_state(&plugin.state);
        let ws = key().workspace;
        let service = ServiceId {
            backend: ws.backend.clone(),
            epoch: 1,
        };
        let s1 = SessionKey {
            workspace: ws.clone(),
            session: SessionId::new("s-session"),
        };
        let mut row = crate::reading::row::SessionRow::from_snapshot(
            &crate::controller::test_snapshot(&s1),
            Default::default(),
            0,
        );
        row.title = "Primary Session".into();
        state.scope.set(octarium_ui_core::runtime::scope::ScopeStamp {
            request: 1,
            service: Some(service),
            workspace: Some(ws),
        });
        state.window.store.update(|store| store.rows = vec![row]);

        let mut registry = PluginRegistry::new();
        registry.install(&plugin).unwrap();
        registry.install(&MockTerminalPlugin).unwrap();
        let mut state_frame = FrameState::new(
            registry,
            snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        state_frame
            .open_panel(
                SurfaceSlot::Tiling,
                crate::window::identity::resource(&s1),
                PlacementHint::ActivePane,
            )
            .unwrap();
        state_frame
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new(MOCK_TERMINAL_KIND, "split-term"),
                PlacementHint::SplitRight,
            )
            .unwrap();
        state_frame
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new(MOCK_TERMINAL_KIND, "solo-term"),
                PlacementHint::NewStage,
            )
            .unwrap();

        let frame = Rc::new(RefCell::new(octarium_ui_surface::frame::WorkspaceFrame::new(
            state_frame,
        )));
        SHARED_FRAME.with(|slot| *slot.borrow_mut() = Some(frame.clone()));
        let section = frame.borrow().state().sidebar_sections().into_iter().next().unwrap();
        let drain_frame = frame.clone();
        let ime_frame = frame.clone();
        let ime_lease: Rc<RefCell<Option<octarium_ui_surface::plugin::GuardLease>>> =
            Rc::new(RefCell::new(None));
        nsh_core::prelude::view()
            .w(nsh_core::prelude::px(280.0))
            .flex_col()
            .child(section)
            .child(
                nsh_base::button()
                    .accessibility_label("Sync mixed sidebar")
                    .on_press(move || {
                        drain_frame.borrow_mut().drain_commands();
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Toggle mixed sidebar IME")
                    .on_press(move || {
                        let mut slot = ime_lease.borrow_mut();
                        if slot.is_some() {
                            slot.take();
                        } else {
                            *slot = Some(ime_frame.borrow().state().guards().acquire(
                                octarium_ui_surface::plugin::GuardKind::ImeComposition,
                            ));
                        }
                    }),
            )
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(300.0), Points(700.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<MixedSidebarHarness>(|| ()));
    let mut ids: HashMap<String, Vec<NodeId>> = HashMap::new();
    let mut parents: HashMap<NodeId, NodeId> = HashMap::new();
    let mut labels: HashMap<String, NodeId> = HashMap::new();
    let mut texts: HashMap<NodeId, String> = HashMap::new();
    let mut opacities: HashMap<NodeId, f32> = HashMap::new();
    let mut disabled_flags: HashMap<NodeId, bool> = HashMap::new();
    let drain = |core: &mut Core<ApproxTextEngine>,
                 ids: &mut HashMap<String, Vec<NodeId>>,
                 parents: &mut HashMap<NodeId, NodeId>,
                 labels: &mut HashMap<String, NodeId>,
                 texts: &mut HashMap<NodeId, String>,
                 opacities: &mut HashMap<NodeId, f32>,
                 disabled_flags: &mut HashMap<NodeId, bool>| {
        for _ in 0..8 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            if let Some(tid) = props.test_id {
                                let list = ids.entry(tid.to_string()).or_default();
                                if !list.contains(&id) {
                                    list.push(id);
                                }
                            }
                            if let Some(lbl) = props.accessibility.label {
                                labels.insert(lbl.to_string(), id);
                            }
                            disabled_flags.insert(id, props.accessibility.state.disabled);
                        }
                        MountItem::ViewStyle { id, style } => {
                            opacities.insert(id, style.opacity);
                        }
                        MountItem::Insert { parent, child, .. } => {
                            parents.insert(child, parent);
                        }
                        MountItem::Text { id, text, .. } => {
                            texts.insert(id, text.text.to_string());
                        }
                        _ => {}
                    }
                }
            }
            let mut events = Vec::new();
            core.take_events(&mut events);
            if events.is_empty() {
                break;
            }
        }
    };
    drain(
        &mut core,
        &mut ids,
        &mut parents,
        &mut labels,
        &mut texts,
        &mut opacities,
        &mut disabled_flags,
    );

    let frame = SHARED_FRAME.with(|slot| slot.borrow_mut().take()).unwrap();
    let open_sessions_id = ids["sidebar-open-sessions"][0];
    let split_group = ids["sidebar-split-group"][0];
    let session_row_id = ids["sidebar-session-row"][0];
    let panel_rows = ids["sidebar-panel-row"].clone();
    assert_eq!(panel_rows.len(), 2);
    let in_split_group = |mut node: NodeId| {
        while let Some(parent) = parents.get(&node).copied() {
            if parent == split_group {
                return true;
            }
            node = parent;
        }
        false
    };
    assert!(in_split_group(session_row_id));
    assert_eq!(panel_rows.iter().filter(|&&id| in_split_group(id)).count(), 1);
    let solo_panel_row = *panel_rows
        .iter()
        .find(|&&id| !in_split_group(id))
        .expect("solo panel row outside split group");
    assert_eq!(
        parents.get(&solo_panel_row).copied(),
        Some(open_sessions_id),
        "standalone sidebar rows must mount directly in sidebar-open-sessions without a group frame wrapper"
    );
    assert!(texts.values().any(|t| t == "Build Terminal (split-term)"));
    assert!(texts.values().any(|t| t == "Build Terminal (solo-term)"));

    let en = |id| I18n::new(SupportedLocale::EnUs).tr(id, &[]);
    assert!(!texts.values().any(|t| t == &en(MessageId::WorkspacePositionLeft)));
    assert!(!texts.values().any(|t| t == &en(MessageId::WorkspacePositionRight)));

    // Clicking the split terminal row focuses that terminal resource in the frame.
    let split_term_btn = labels
        .iter()
        .find(|(lbl, _)| lbl.contains("Build Terminal (split-term)"))
        .map(|(_, &id)| id)
        .expect("split terminal button");
    assert!(core.component_event(split_term_btn, EventKind::Press, &EventPayload::None));
    assert!(core.component_event(
        labels["Sync mixed sidebar"],
        EventKind::Press,
        &EventPayload::None,
    ));
    drain(
        &mut core,
        &mut ids,
        &mut parents,
        &mut labels,
        &mut texts,
        &mut opacities,
        &mut disabled_flags,
    );
    assert_eq!(
        frame
            .borrow()
            .state()
            .pane(frame.borrow().state().active_leaf())
            .and_then(|p| p.selected.as_ref()),
        Some(&ResourceKey::new(MOCK_TERMINAL_KIND, "split-term"))
    );

    // Acquiring GuardKind::ImeComposition must gate clicks without dimming any
    // sidebar session/terminal rows.
    assert!(core.component_event(
        labels["Toggle mixed sidebar IME"],
        EventKind::Press,
        &EventPayload::None,
    ));
    drain(
        &mut core,
        &mut ids,
        &mut parents,
        &mut labels,
        &mut texts,
        &mut opacities,
        &mut disabled_flags,
    );
    for &row_id in std::iter::once(&session_row_id).chain(panel_rows.iter()) {
        assert_eq!(
            disabled_flags.get(&row_id).copied(),
            Some(true),
            "sidebar row should gate clicks during IME composition"
        );
        assert_eq!(
            opacities.get(&row_id).copied(),
            Some(1.0),
            "sidebar row must never dim during IME composition"
        );
    }
    assert!(core.component_event(
        labels["Toggle mixed sidebar IME"],
        EventKind::Press,
        &EventPayload::None,
    ));
}

#[test]
fn session_pane_omits_header_divider_without_affecting_other_plugins_and_fades_transcript() {
    use std::{collections::HashSet, sync::Arc};

    use nsh_core::{MountItem, NodeId, Size, prelude::*};
    use octarium_api::{BackendId, ServiceId, SessionKey, WorkspaceKey};
    use octarium_domain::{
        SessionId,
        workspace::WorkspaceId,
    };
    use octarium_ui_message::{
        rows::TranscriptRow,
        transcripts::{CapturedProse, CapturedRow, CapturedViewport, ProseLocation, ProseSpeaker},
    };
    use octarium_ui_surface::{
        frame::{FrameServices, FrameState, WorkspaceFrame},
        plugin::{OctariumPlugin, PanelDescriptor, PanelInstance, PanelProvider, PlacementHint},
    };

    struct DefaultDividerInstance;

    impl PanelInstance for DefaultDividerInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }
    }

    struct DefaultDividerProvider;

    impl PanelProvider for DefaultDividerProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("mock.default_pane", SurfaceSlot::Tiling, MountMode::Inline)
        }

        fn instantiate(&self, _resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(DefaultDividerInstance)
        }
    }

    struct DefaultDividerPlugin;

    impl OctariumPlugin for DefaultDividerPlugin {
        fn id(&self) -> &'static str {
            "mock.default_pane"
        }

        fn register(&self, registry: &mut PluginRegistry) {
            registry
                .register_provider(Rc::new(DefaultDividerProvider))
                .unwrap();
        }
    }

    #[component]
    fn SplitSessionAndTerminalHarness() -> impl IntoElement {
        let plugin = SessionsPlugin::new();
        let state = super::shared_state(&plugin.state);
        let ws = WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::parse("ws-fade").unwrap(),
        };
        let service = ServiceId {
            backend: ws.backend.clone(),
            epoch: 1,
        };
        let s1 = SessionKey {
            workspace: ws.clone(),
            session: SessionId::new("s-fade"),
        };
        let mut row = crate::reading::row::SessionRow::from_snapshot(
            &crate::controller::test_snapshot(&s1),
            Default::default(),
            0,
        );
        row.title = "Fade Session".into();
        state.scope.set(octarium_ui_core::runtime::scope::ScopeStamp {
            request: 1,
            service: Some(service),
            workspace: Some(ws),
        });
        state.window.store.update(|store| store.rows = vec![row]);

        let mut registry = PluginRegistry::new();
        registry.install(&plugin).unwrap();
        registry.install(&DefaultDividerPlugin).unwrap();
        let mut frame_state = FrameState::new(
            registry,
            snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        frame_state
            .open_panel(
                SurfaceSlot::Tiling,
                crate::window::identity::resource(&s1),
                PlacementHint::ActivePane,
            )
            .unwrap();
        frame_state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.default_pane", "pane-right"),
                PlacementHint::SplitRight,
            )
            .unwrap();
        WorkspaceFrame::new(frame_state).render()
    }

    let mut frame_core = Core::new(ApproxTextEngine, Size::new(Points(1200.0), Points(800.0)));
    frame_core.set_components(nsh_base::registry());
    frame_core.mount_root(&Root::new::<SplitSessionAndTerminalHarness>(|| ()));

    let mut headers = HashSet::<NodeId>::new();
    let mut dividers = HashSet::<NodeId>::new();
    let mut parents = std::collections::HashMap::<NodeId, NodeId>::new();
    for _ in 0..8 {
        frame_core.run_component_tasks();
        if let Some(batch) = frame_core.commit() {
            for item in batch.items {
                match item {
                    MountItem::Insert { parent, child, .. } => {
                        parents.insert(child, parent);
                    }
                    MountItem::ViewProps { id, props } => match props.test_id.as_deref() {
                        Some("pane-header") => {
                            headers.insert(id);
                        }
                        Some("pane-header-divider") => {
                            dividers.insert(id);
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
        }
    }
    assert_eq!(headers.len(), 2, "both session and terminal panes mount headers");
    assert_eq!(
        dividers.len(),
        1,
        "only the non-session (terminal) pane should keep pane-header-divider"
    );
    let divider_id = *dividers.iter().next().unwrap();
    assert!(headers.contains(&parents[&divider_id]));

    #[component]
    fn ReadingFadingEdgeHarness() -> impl IntoElement {
        let session_key = key();
        let captured = (session_key.clone(), None, Some(1));
        let source = computed({
            let captured = captured.clone();
            move || Some(captured.clone())
        });
        let rows = computed(|| Arc::new(Vec::<TranscriptRow>::new()));
        let reading = crate::reading::transcript::ReadingState::new(element_ref());
        let inset = computed(|| 16.0_f32);
        let copy = snapshot().locale;
        let excerpt = Arc::new(CapturedViewport {
            following: Some(true),
            bookmark: None,
            rows: vec![CapturedRow {
                speaker: ProseSpeaker::User,
                blocks: vec![CapturedProse {
                    location: ProseLocation {
                        entry_id: Arc::from("e1"),
                        block_index: 0,
                    },
                    text: Arc::from("Preview prompt"),
                }],
            }],
            anchor: ProseLocation {
                entry_id: Arc::from("e1"),
                block_index: 0,
            },
            intra: 0.0,
        });

        view()
            .flex_col()
            .w(px(600.0))
            .h(px(600.0))
            .child(crate::reading::transcript::transcript_with_handoff_autofill(
                captured,
                crate::reading::transcript::TranscriptContext {
                    source,
                    rows,
                    reading,
                    active: Some(computed(|| true)),
                    paging: None,
                    message_navigation: None,
                    inset,
                    copy,
                },
                None,
                |_| view(),
            ))
            .child(crate::reading::transcript::captured_reading(
                excerpt,
                inset,
                || {},
                || {},
            ))
    }

    let mut reading_core = Core::new(ApproxTextEngine, Size::new(Points(600.0), Points(600.0)));
    reading_core.set_components(nsh_base::registry());
    reading_core.mount_root(&Root::new::<ReadingFadingEdgeHarness>(|| ()));
    let mut scroll_behaviors = 0_usize;
    let mut props_by_id: std::collections::HashMap<NodeId, nsh_core::ViewProps> =
        std::collections::HashMap::new();
    let mut styles: std::collections::HashMap<NodeId, nsh_core::ViewStyle> =
        std::collections::HashMap::new();
    let mut frames: std::collections::HashMap<NodeId, nsh_core::Bounds<Points>> =
        std::collections::HashMap::new();
    let mut top_fades = HashSet::<NodeId>::new();
    let mut bottom_fades = HashSet::<NodeId>::new();
    for _ in 0..8 {
        reading_core.run_component_tasks();
        if let Some(batch) = reading_core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ScrollBehavior { behavior, .. } => {
                        scroll_behaviors += 1;
                        assert!(
                            behavior.fading_edge.is_none(),
                            "scroll containers must not set NSH fading_edge_length (macOS sublayerTransform mask bug)"
                        );
                    }
                    MountItem::ViewProps { id, props } => {
                        match props.test_id.as_deref() {
                            Some("reading-fade-top") => {
                                top_fades.insert(id);
                            }
                            Some("reading-fade-bottom") => {
                                bottom_fades.insert(id);
                            }
                            _ => {}
                        }
                        props_by_id.insert(id, *props);
                    }
                    MountItem::ViewStyle { id, style } => {
                        styles.insert(id, *style);
                    }
                    MountItem::Frame { id, frame } => {
                        frames.insert(id, frame);
                    }
                    _ => {}
                }
            }
        }
    }
    // `transcript` sets `.bounces(false)` (emitting 1 `ScrollBehavior`);
    // `captured_reading` uses `ScrollBehavior::default()` so NSH omits its item,
    // and any `ScrollBehavior` emitted must leave `fading_edge` unset.
    assert_eq!(
        scroll_behaviors, 1,
        "transcript list emits non-default ScrollBehavior (.bounces(false))"
    );
    assert_eq!(
        top_fades.len(),
        2,
        "both transcript and captured preview mount reading-fade-top"
    );
    assert_eq!(
        bottom_fades.len(),
        2,
        "both transcript and captured preview mount reading-fade-bottom"
    );
    for (ids, expected_height, label) in [
        (
            &top_fades,
            octarium_ui_kit::style::dimension::READING_FADE_TOP,
            "reading-fade-top",
        ),
        (
            &bottom_fades,
            octarium_ui_kit::style::dimension::READING_FADE_BOTTOM,
            "reading-fade-bottom",
        ),
    ] {
        for id in ids {
            assert_eq!(
                props_by_id[id].pointer_events,
                nsh_core::PointerEvents::None,
                "{label} must use PointerEvents::None"
            );
            assert_eq!(frames[id].size.height.0, expected_height);
            let gradients = &styles[id]
                .effects
                .as_ref()
                .expect("fade gradient")
                .background_images;
            assert_eq!(gradients.len(), 1);
            assert_eq!(gradients[0].stops.len(), 2);
            assert_eq!(gradients[0].stops[0].color.0 & 0xff, 0xff);
            assert_eq!(gradients[0].stops[1].color.0 & 0xff, 0x00);
        }
    }
}
