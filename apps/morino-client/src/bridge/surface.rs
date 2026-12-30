//! Shared SurfaceCore projection and action bridge exported as `MorinoSurface`.

use nsh_core::prelude::*;

use crate::core::client::{ClientCore, with_headless_runtime};
use crate::core::surface::{CoreSurfaceSnapshot, CoreTabMenuEntry};

/// Shared surface snapshot/action bridge for the TSX shell.
#[module]
pub struct MorinoSurface;

#[module]
impl MorinoSurface {
    /// Subscribes to the live projected surface layout, panels, focus, and drawer state.
    pub fn subscribe(_cx: &mut ModuleCx) -> Signal<CoreSurfaceSnapshot> {
        let state = global::<CoreSurfaceSnapshot>();
        if let Some(core) = ClientCore::current() {
            let snap = core.surface.snapshot();
            core.bridge.last_surface_rev.set(Some(snap.revision));
            state.set(snap);
        }
        state
    }

    /// Flushes queued surface actions, close commands, and snapshots immediately
    /// on the current engine commit.
    pub fn flush(_cx: &mut ModuleCx) {
        if let Some(core) = ClientCore::current()
            && !core.headless
        {
            flush_surface_core(&core);
        }
    }

    /// Returns the current projected layout, panels, focus and drawer state.
    pub fn snapshot() -> CoreSurfaceSnapshot {
        let core = ClientCore::ensure_surface();
        let call = || core.surface.snapshot();
        if core.headless {
            with_headless_runtime(call)
        } else {
            call()
        }
    }

    /// Resets the shared surface to one fresh primary panel for a workspace.
    pub fn reset(workspace_key: Option<String>) -> CoreSurfaceSnapshot {
        let core = ClientCore::ensure_surface();
        if core.headless {
            with_headless_runtime(|| core.surface.reset_surface(workspace_key))
        } else {
            core.surface.enqueue_action(
                "reset",
                serde_json::json!({ "workspaceKey": workspace_key }),
            );
            core.surface.snapshot()
        }
    }

    /// Lists the Rust-owned tab context-menu entries for one panel.
    pub fn tab_menu_entries(panel_id: String) -> Vec<CoreTabMenuEntry> {
        let core = ClientCore::ensure_surface();
        if core.headless {
            with_headless_runtime(|| tab_menu_entries(panel_id))
        } else {
            tab_menu_entries(panel_id)
        }
    }

    /// Runs one Rust-owned tab context-menu entry on the current engine commit.
    pub fn invoke_tab_menu_entry(panel_id: String, entry_id: String, _cx: &mut ModuleCx) {
        let core = ClientCore::ensure_surface();
        if core.headless {
            with_headless_runtime(|| {
                let trigger = FALLBACK_TRIGGER.with(|slot| *slot.borrow());
                invoke_tab_menu_entry_for(&core.surface, &panel_id, &entry_id, trigger);
            });
            return;
        }
        with_pump_owner(|| {
            core.surface.refresh(&core.host_ui);
            let trigger = FALLBACK_TRIGGER.with(|slot| *slot.borrow());
            invoke_tab_menu_entry_for(&core.surface, &panel_id, &entry_id, trigger);
            flush_surface_core(&core);
        });
    }

    /// Invokes one Rust-owned `+` add-menu entry on the current engine commit.
    pub fn invoke_add_menu(kind: String, id: String, placement: String, _cx: &mut ModuleCx) {
        let core = ClientCore::ensure_surface();
        if core.headless {
            with_headless_runtime(|| {
                core.surface
                    .invoke_add_menu(&kind, &id, parse_placement(&placement));
            });
            return;
        }
        with_pump_owner(|| {
            core.surface.refresh(&core.host_ui);
            core.surface
                .invoke_add_menu(&kind, &id, parse_placement(&placement));
            flush_surface_core(&core);
        });
    }

    /// Forwards a panel action (such as `save`) to a Rust panel instance on
    /// the current engine commit.
    pub fn send_to_panel(
        panel_id: String,
        action: String,
        payload_json: String,
        _cx: &mut ModuleCx,
    ) {
        let payload = serde_json::from_str(&payload_json).unwrap_or(serde_json::Value::Null);
        let core = ClientCore::ensure_surface();
        if core.headless {
            with_headless_runtime(|| {
                core.surface.send_to_panel(&panel_id, &action, &payload);
            });
            return;
        }
        with_pump_owner(|| {
            core.surface.refresh(&core.host_ui);
            core.surface.send_to_panel(&panel_id, &action, &payload);
            flush_surface_core(&core);
        });
    }

    /// Applies one surface action and returns the next projection.
    pub fn apply(action: String, payload_json: String) -> CoreSurfaceSnapshot {
        let payload = serde_json::from_str(&payload_json).unwrap_or(serde_json::Value::Null);
        let core = ClientCore::ensure_surface();
        if core.headless {
            with_headless_runtime(|| core.surface.apply_action(&action, &payload))
        } else {
            core.surface.enqueue_action(&action, payload);
            core.surface.snapshot()
        }
    }
}

/// Projects the panel's Rust-owned tab menu entries for the TSX context menu.
pub fn tab_menu_entries(panel_id: String) -> Vec<CoreTabMenuEntry> {
    let core = ClientCore::ensure_surface();
    let cached = core.surface.cached_tab_menu_entries(&panel_id);
    if !cached.is_empty() || !core.headless {
        return cached;
    }
    tab_menu_entries_for(&core.surface, &panel_id)
}

fn tab_menu_entries_for(
    surface: &crate::core::surface::SurfaceCore,
    panel_id: &str,
) -> Vec<CoreTabMenuEntry> {
    let Some(resource) = surface.resolve_panel(panel_id) else {
        return Vec::new();
    };
    let Ok(frame) = surface.frame.try_borrow() else {
        return Vec::new();
    };
    let state = frame.state();
    let locale = state.snapshot().locale;
    let Some(instance) = state.instance_for_resource(&resource) else {
        return Vec::new();
    };
    // Evaluate plugin `tab_menu_entries()` and `disabled()` inside a temporary
    // untracked root so helpers like `guards().snapshot()` never attach memos
    // to a short-lived TSX `Each` owner or leak cross-runtime subscriptions.
    let (owner, entries) = nsh_core::element::create_root(|| {
        nsh_core::prelude::untracked(|| {
            instance
                .instance
                .tab_menu_entries()
                .into_iter()
                .map(|entry| {
                    let disabled = (entry.disabled)();
                    let label = locale
                        .with_untracked(|i| {
                            i.try_borrow_mut().ok().map(|mut i| i.render(&entry.label))
                        })
                        .unwrap_or_else(|| entry.id.to_owned());
                    CoreTabMenuEntry {
                        id: entry.id.to_owned(),
                        icon: entry.icon.to_owned(),
                        label,
                        disabled,
                    }
                })
                .collect()
        })
    });
    owner.dispose();
    entries
}

thread_local! {
    static FALLBACK_TRIGGER: std::cell::RefCell<Option<nsh_core::element::ElementRef>> =
        const { std::cell::RefCell::new(None) };
    static PUMP_OWNER: std::cell::RefCell<Option<Owner>> = const { std::cell::RefCell::new(None) };
}

fn with_pump_owner<R>(f: impl FnOnce() -> R) -> R {
    let owner = PUMP_OWNER.with(|slot| *slot.borrow());
    if let Some(owner) = owner {
        owner.run(f)
    } else {
        f()
    }
}

fn publish_surface_snapshot(core: &ClientCore) {
    let rev = core.surface.revision();
    if core.bridge.last_surface_rev.get() == Some(rev) {
        return;
    }
    core.bridge.last_surface_rev.set(Some(rev));
    let snap = core.surface.snapshot();
    untracked(|| {
        let _ = global::<CoreSurfaceSnapshot>().try_set(snap);
    });
}

fn ensure_close_job_poller(core: &std::rc::Rc<ClientCore>) {
    if !core.surface.has_pending_close_jobs() {
        return;
    }
    if core.bridge.close_poll_active.replace(true) {
        return;
    }
    let core = core.clone();
    spawn(async move {
        loop {
            nsh_core::element::timer(std::time::Duration::from_millis(16)).await;
            with_pump_owner(|| {
                core.surface.poll_close_jobs();
                core.surface.sync_panel_presentations();
                core.surface.notify_mutation();
                publish_surface_snapshot(&core);
                super::core::flush_host_commands_for_core(Some(&core));
            });
            if !core.surface.has_pending_close_jobs() {
                break;
            }
        }
        core.bridge.close_poll_active.set(false);
    });
}

fn flush_surface_core(core: &std::rc::Rc<ClientCore>) {
    with_pump_owner(|| {
        core.sync_modal_occlusion();
        core.surface.refresh(&core.host_ui);
        core.surface.notify_mutation();
        publish_surface_snapshot(core);
        super::core::flush_host_commands_for_core(Some(core));
        ensure_close_job_poller(core);
    });
}

fn parse_placement(raw: &str) -> morino_ui_surface::plugin::PlacementHint {
    use morino_ui_surface::plugin::PlacementHint;
    match raw {
        "newStage" => PlacementHint::NewStage,
        "companion" => PlacementHint::Companion,
        "splitRight" => PlacementHint::SplitRight,
        "splitDown" => PlacementHint::SplitDown,
        "appendToStage" => PlacementHint::AppendToStage,
        "reuseOrActive" => PlacementHint::ReuseOrActive,
        _ => PlacementHint::ActivePane,
    }
}

/// Invokes one Rust-owned panel tab menu entry by id when called from Rust.
#[allow(dead_code)]
pub fn invoke_tab_menu_entry(panel_id: String, entry_id: String) {
    let Some(core) = ClientCore::current() else {
        return;
    };
    let trigger = FALLBACK_TRIGGER.with(|slot| *slot.borrow());
    invoke_tab_menu_entry_for(&core.surface, &panel_id, &entry_id, trigger);
    flush_surface_core(&core);
}

fn invoke_tab_menu_entry_for(
    surface: &crate::core::surface::SurfaceCore,
    panel_id: &str,
    entry_id: &str,
    trigger: Option<nsh_core::element::ElementRef>,
) {
    let Some(trigger) = trigger else {
        return;
    };
    let Some(resource) = surface.resolve_panel(panel_id) else {
        return;
    };
    let on_select = {
        let Ok(frame) = surface.frame.try_borrow() else {
            return;
        };
        let Some(instance) = frame.state().instance_for_resource(&resource) else {
            return;
        };
        let (owner, found) = nsh_core::element::create_root(|| {
            nsh_core::prelude::untracked(|| {
                instance
                    .instance
                    .tab_menu_entries()
                    .into_iter()
                    .find(|entry| entry.id == entry_id)
                    .filter(|entry| !(entry.disabled)())
                    .map(|entry| entry.on_select)
            })
        });
        owner.dispose();
        found
    };
    if let Some(on_select) = on_select {
        nsh_core::prelude::untracked(|| {
            on_select(trigger);
        });
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use morino_domain::settings::locale::SupportedLocale;
    use morino_i18n::{
        I18n,
        message::{MessageId, UiText},
    };
    use morino_ui_surface::{
        frame::{FrameServices, FrameState, WorkspaceFrame},
        plugin::{
            GuardKind, HostBridge, HostSnapshot, MountMode, PanelDescriptor, PanelInstance,
            PanelProvider, PluginRegistry, ResourceKey, SurfaceSlot, TabMenuEntry,
        },
    };
    use nsh_core::prelude::{AnyElement, IntoElement, SignalEquals, signal_with, view};

    use super::*;
    use crate::core::surface::SurfaceCore;

    struct MenuTestInstance {
        host: HostBridge,
        selected: Rc<Cell<u32>>,
    }

    impl PanelInstance for MenuTestInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }

        fn handle_action(&self, action: &str, _payload: &serde_json::Value) {
            if action == "save" {
                self.selected.set(self.selected.get() + 10);
            }
        }

        fn tab_menu_entries(&self) -> Vec<TabMenuEntry> {
            // Mirrors sessions/files plugins allocating a Memo via guards().snapshot().
            let guards = self.host.guards().snapshot();
            let selected = Rc::clone(&self.selected);
            vec![TabMenuEntry {
                id: "rename",
                icon: "pencil",
                label: UiText::message(MessageId::NavigatorRenameOpen),
                disabled: Rc::new(move || guards.get().is_active(GuardKind::ModalConfirm)),
                on_select: Rc::new(move |_| {
                    selected.set(selected.get() + 1);
                }),
            }]
        }
    }

    struct MenuTestProvider {
        selected: Rc<Cell<u32>>,
    }

    impl PanelProvider for MenuTestProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("menu-test", SurfaceSlot::Tiling, MountMode::Inline)
        }

        fn add_menu_entries(
            &self,
            _host: &HostBridge,
        ) -> Vec<morino_ui_surface::plugin::AddMenuEntry> {
            vec![
                morino_ui_surface::plugin::AddMenuEntry {
                    id: "new-item".into(),
                    section: morino_ui_surface::plugin::AddMenuSection::Primary,
                    order: 1,
                    icon: morino_ui_surface::plugin::AddMenuIcon::Named("plus"),
                    label: UiText::verbatim("New Item"),
                    disabled: false,
                },
                morino_ui_surface::plugin::AddMenuEntry {
                    id: "brand-item".into(),
                    section: morino_ui_surface::plugin::AddMenuSection::Agent,
                    order: 2,
                    icon: morino_ui_surface::plugin::AddMenuIcon::Element(Box::new(
                        view().into_element(),
                    )),
                    label: UiText::verbatim("Brand Item"),
                    disabled: false,
                },
            ]
        }

        fn invoke_add_menu(
            &self,
            id: &str,
            _placement: morino_ui_surface::plugin::PlacementHint,
            _host: HostBridge,
        ) {
            if id == "new-item" {
                self.selected.set(self.selected.get() + 100);
            }
        }

        fn instantiate(&self, _resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(MenuTestInstance {
                host,
                selected: Rc::clone(&self.selected),
            })
        }
    }

    #[test]
    fn tab_menu_entries_and_invoke_work_without_leaking_reactive_owners() {
        let _app = crate::harness::Harness::new(
            &nsh_core::element::Root::new::<CoreSurfacePump>(|| ()),
            400.0,
            300.0,
        );
        let trigger = FALLBACK_TRIGGER.with(|slot| *slot.borrow());
        assert!(
            trigger.is_some(),
            "CoreSurfacePump installs a fallback ElementRef"
        );

        with_headless_runtime(|| {
            let selected = Rc::new(Cell::new(0));
            let locale_cell = Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)));
            let locale = signal_with(locale_cell.clone(), SignalEquals::Never).read_only();
            let mut registry = PluginRegistry::new();
            registry
                .register_provider(Rc::new(MenuTestProvider {
                    selected: Rc::clone(&selected),
                }))
                .unwrap();
            let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
                registry,
                HostSnapshot::new(locale),
                FrameServices::default(),
                [0.0, 0.0, 1200.0, 800.0],
            ))));
            let surface = SurfaceCore::new(frame, locale_cell);
            let snap = surface.apply_action(
                "open_panel",
                &serde_json::json!({ "kind": "menu-test", "resourceKey": "one" }),
            );
            let panel_id = snap.last_panel_id.expect("opened panel id");

            let entries = tab_menu_entries_for(&surface, &panel_id);
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].id, "rename");
            assert_eq!(entries[0].icon, "pencil");
            assert!(!entries[0].disabled);
            assert_eq!(entries[0].label, "Rename…");

            // `SurfaceCore::refresh` projects `tab_menu_entries` straight onto
            // `CoreSurfacePanel` so TSX menus never need JS->Rust `create_root`.
            let host_ui = crate::core::client::HostUiSignals::new_headless();
            surface.refresh(&host_ui);
            let cached = surface.cached_tab_menu_entries(&panel_id);
            assert_eq!(cached, entries);
            let projected = surface
                .snapshot()
                .panels
                .into_iter()
                .find(|panel| panel.id == panel_id)
                .expect("projected panel");
            assert_eq!(projected.tab_menu_entries, entries);

            let add_entries = surface.snapshot().add_menu_entries;
            assert_eq!(add_entries.len(), 2);
            assert_eq!(add_entries[0].id, "new-item");
            assert_eq!(add_entries[0].panel_kind, "menu-test");
            assert_eq!(add_entries[0].icon_kind, "named");
            assert_eq!(add_entries[0].icon, "plus");
            assert_eq!(add_entries[1].id, "brand-item");
            assert_eq!(add_entries[1].icon_kind, "element");
            surface.invoke_add_menu(
                "menu-test",
                "new-item",
                morino_ui_surface::plugin::PlacementHint::AppendToStage,
            );
            assert_eq!(selected.get(), 100);

            surface.send_to_panel(&panel_id, "save", &serde_json::json!({}));
            assert_eq!(selected.get(), 110);

            // Calling repeatedly must never panic even without an active caller owner.
            assert_eq!(tab_menu_entries_for(&surface, &panel_id).len(), 1);
            // Without a trigger ref, invoke is a safe no-op instead of panicking on missing executor.
            invoke_tab_menu_entry_for(&surface, &panel_id, "rename", None);
            assert_eq!(selected.get(), 110);
            invoke_tab_menu_entry_for(&surface, &panel_id, "rename", trigger);
            assert_eq!(selected.get(), 111);

            // When a guard disables the entry, invoke becomes a no-op.
            let lease = {
                let frame = surface.frame.borrow();
                frame
                    .state()
                    .host_bridge()
                    .guards()
                    .acquire(GuardKind::ModalConfirm)
            };
            assert!(tab_menu_entries_for(&surface, &panel_id)[0].disabled);
            invoke_tab_menu_entry_for(&surface, &panel_id, "rename", trigger);
            assert_eq!(selected.get(), 111);
            drop(lease);
        });
    }

    struct AgentsMenuTestProvider;

    impl PanelProvider for AgentsMenuTestProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("agents-test", SurfaceSlot::Tiling, MountMode::Inline)
        }

        fn add_menu_entries(
            &self,
            host: &HostBridge,
        ) -> Vec<morino_ui_surface::plugin::AddMenuEntry> {
            let cache = host.service::<morino_ui_surface::plugin::HostAgentsCache>();
            let cached = cache.and_then(|c| c.get("local"));
            let names: Vec<String> = match cached {
                Some(value) => value
                    .get("terminal_agents")
                    .and_then(|v| v.as_array())
                    .map(|items| {
                        items
                            .iter()
                            .filter(|item| {
                                item.get("enabled")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false)
                            })
                            .filter_map(|item| {
                                item.get("id").and_then(|v| v.as_str()).map(str::to_owned)
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                None => vec!["default-a".to_owned(), "default-b".to_owned()],
            };
            names
                .into_iter()
                .enumerate()
                .map(|(order, id)| morino_ui_surface::plugin::AddMenuEntry {
                    id: id.clone().into(),
                    section: morino_ui_surface::plugin::AddMenuSection::Agent,
                    order: order as u16,
                    icon: morino_ui_surface::plugin::AddMenuIcon::Named("terminal"),
                    label: UiText::verbatim(id),
                    disabled: false,
                })
                .collect()
        }

        fn instantiate(&self, _resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            struct Empty;
            impl PanelInstance for Empty {
                fn mount(&self) -> AnyElement {
                    view().into_element()
                }
            }
            Box::new(Empty)
        }
    }

    #[test]
    fn update_host_agents_updates_core_surface_pump_without_refcell_borrow_panic() {
        struct CoreResetGuard;
        impl Drop for CoreResetGuard {
            fn drop(&mut self) {
                ClientCore::set_current_for_test(None);
            }
        }

        #[component]
        fn PumpHost() -> impl IntoElement {
            let locale_cell = Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)));
            let locale = signal_with(locale_cell.clone(), SignalEquals::Never).read_only();
            let host_ui = crate::core::client::HostUiSignals::new_headless();
            let mut registry = PluginRegistry::new();
            registry
                .register_provider(Rc::new(AgentsMenuTestProvider))
                .expect("unique provider");
            let mut snapshot = HostSnapshot::new(locale);
            snapshot.compact = host_ui.compact;
            snapshot.single_pane = host_ui.single_pane;
            snapshot.keyboard_visible = host_ui.keyboard_visible;
            snapshot.window_foreground = computed(move || host_ui.window_foreground.get());
            let services = FrameServices::default();
            services
                .services
                .register(Rc::new(morino_ui_surface::plugin::HostAgentsCache::new()));
            let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
                registry,
                snapshot,
                services,
                [0.0, 0.0, 800.0, 600.0],
            ))));
            let initial = morino_ui_workspace::snapshot::Snapshot::connecting(1);
            let core = Rc::new(ClientCore {
                link: crate::core::client::ClientLink::new(
                    signal(initial.clone()),
                    initial,
                    None,
                ),
                surface: Rc::new(SurfaceCore::new(frame, locale_cell.clone())),
                updates: Rc::new(morino_ui_core::runtime::scope::SurfaceUpdates::default()),
                locale_cell,
                settings: None,
                updates_service: None,
                presentation: None,
                syntax: None,
                rust_plugins: morino_plugin_sdk::RustPluginRegistry::default(),
                host_ui,
                drag: crate::platform::host::Drag::headless(),
                activity_mode: signal("foregroundActive".to_owned()),
                occlusion: RefCell::new(None),
                modal_lease: RefCell::new(None),
                startup_effects_installed: std::cell::Cell::new(false),
                _power_guard: RefCell::new(None),
                bridge: crate::core::client::BridgeState::default(),
                headless: false,
            });
            ClientCore::set_current_for_test(Some(core));
            let snap = global::<CoreSurfaceSnapshot>();
            view()
                .child(<CoreSurfacePump as nsh_core::element::Component>::element(
                    (),
                ))
                .child(nsh_core::prelude::text(move || {
                    let ids: Vec<String> = snap
                        .with(|s| s.add_menu_entries.iter().map(|e| e.id.clone()).collect());
                    format!("agents:{}", ids.join(","))
                }))
                .child(
                    morino_ui_kit::style::action()
                        .label("update-agents")
                        .on_press(|| {
                            if let Some(core) = ClientCore::current() {
                                core.update_host_agents(
                                    "local",
                                    serde_json::json!({
                                        "terminal_agents": [
                                            { "id": "Pi", "enabled": true },
                                            { "id": "Codex", "enabled": true },
                                            { "id": "Kilo Code", "enabled": false }
                                        ]
                                    }),
                                );
                            }
                        }),
                )
        }

        let _reset = CoreResetGuard;
        let mut app = crate::harness::Harness::new(
            &nsh_core::element::Root::new::<PumpHost>(|| ()),
            400.0,
            300.0,
        );
        app.settle();
        assert!(
            app.texts
                .values()
                .any(|t| t == "agents:default-a,default-b"),
            "initial projection should show default entries before cache hydration; got {:?}",
            app.texts.values().collect::<Vec<_>>()
        );

        app.press("update-agents");
        app.settle();
        assert!(
            app.texts.values().any(|t| t == "agents:Pi,Codex"),
            "CoreSurfacePump must update add_menu_entries without RefCell borrow panic; got {:?}",
            app.texts.values().collect::<Vec<_>>()
        );
        // Verify the global snapshot directly inside the live runtime as well
        // by asserting the projected text matches (already confirmed above).
    }
}

/// Hosts the Rust surface pump inside the TSX tree, reactively publishing
/// surface snapshots, workspace status rollups, and host commands without
/// standing polling intervals.
#[component]
pub fn CoreSurfacePump() -> impl IntoElement {
    let anchor = nsh_core::element::element_ref();
    FALLBACK_TRIGGER.with(|slot| *slot.borrow_mut() = Some(anchor));
    PUMP_OWNER.with(|slot| *slot.borrow_mut() = Some(Owner::current()));
    let installed_core = ClientCore::current().filter(|core| !core.headless);
    if let Some(core) = &installed_core {
        core.bridge.last_surface_rev.set(None);
    }
    let cleanup_core = installed_core.clone();
    nsh_core::prelude::cleanup(move || {
        FALLBACK_TRIGGER.with(|slot| {
            *slot.borrow_mut() = None;
        });
        PUMP_OWNER.with(|slot| {
            *slot.borrow_mut() = None;
        });
        if let Some(core) = &cleanup_core {
            core.bridge.last_surface_rev.set(None);
            core.bridge.close_poll_active.set(false);
            core.surface.install_mutation_signal(None);
        }
    });
    if let Some(core) = installed_core {
        let mutation_sig = signal(0u64);
        core.surface.install_mutation_signal(Some(mutation_sig));

        let core_surface = core.clone();
        effect(move || {
            let _ = mutation_sig.get();
            core_surface.link.model.with(|_| {});
            with_pump_owner(|| {
                untracked(|| {
                    core_surface.sync_modal_occlusion();
                    core_surface.surface.refresh_reactive(&core_surface.host_ui);
                    publish_surface_snapshot(&core_surface);
                    super::core::flush_host_commands_for_core(Some(&core_surface));
                    ensure_close_job_poller(&core_surface);
                });
            });
            core_surface.surface.track_reactive_surface();
        });

        let core_status = core.clone();
        effect(move || {
            let _ = mutation_sig.get();
            core_status.link.model.with(|_| {});
            let statuses = core_status.surface.workspace_statuses_tracked();
            untracked(|| {
                super::runtime::sync_workspace_snapshot_for_statuses(&core_status, statuses)
            });
        });

        let core_cmds = core.clone();
        let wake = core.host_ui.wake;
        effect(move || {
            let _ = wake.get();
            untracked(|| super::core::flush_host_commands_for_core(Some(&core_cmds)));
        });
    }
    nsh_core::prelude::view()
        .element_ref(&anchor)
        .into_element()
}
