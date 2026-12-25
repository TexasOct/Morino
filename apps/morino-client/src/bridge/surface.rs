//! Shared SurfaceCore projection and action bridge exported as `MorinoSurface`.

use nsh_core::prelude::*;

use crate::core::client::{ClientCore, with_headless_runtime};
use crate::core::surface::{CoreSurfaceSnapshot, CoreTabMenuEntry};

/// Shared surface snapshot/action bridge for the TSX shell.
#[module]
pub struct MorinoSurface;

#[module]
impl MorinoSurface {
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

    /// Runs one Rust-owned tab context-menu entry.
    pub fn invoke_tab_menu_entry(panel_id: String, entry_id: String) {
        let core = ClientCore::ensure_surface();
        if core.headless {
            with_headless_runtime(|| invoke_tab_menu_entry(panel_id, entry_id));
        } else {
            invoke_tab_menu_entry(panel_id, entry_id);
        }
    }

    /// Invokes one Rust-owned `+` add-menu entry on the surface pump owner.
    pub fn invoke_add_menu(kind: String, id: String, placement: String) {
        PENDING_ADD_MENU_INVOKES.with(|queue| {
            queue.borrow_mut().push((kind, id, placement));
        });
    }

    /// Forwards a panel action (such as `save`) to a Rust panel instance on
    /// the surface pump owner.
    pub fn send_to_panel(panel_id: String, action: String, payload_json: String) {
        let payload = serde_json::from_str(&payload_json).unwrap_or(serde_json::Value::Null);
        PENDING_PANEL_ACTIONS.with(|queue| {
            queue.borrow_mut().push((panel_id, action, payload));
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
    static PENDING_MENU_INVOKES: std::cell::RefCell<Vec<(String, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static PENDING_ADD_MENU_INVOKES: std::cell::RefCell<Vec<(String, String, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static PENDING_PANEL_ACTIONS: std::cell::RefCell<Vec<(String, String, serde_json::Value)>> =
        const { std::cell::RefCell::new(Vec::new()) };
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

/// Invokes one Rust-owned panel tab menu entry by id on the surface pump
/// owner so `ambient::executor()` is always installed (e.g. for clipboard,
/// async tasks, and inline-rename state updates).
pub fn invoke_tab_menu_entry(panel_id: String, entry_id: String) {
    PENDING_MENU_INVOKES.with(|queue| queue.borrow_mut().push((panel_id, entry_id)));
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
                    id: "new-item",
                    section: morino_ui_surface::plugin::AddMenuSection::Primary,
                    order: 1,
                    icon: morino_ui_surface::plugin::AddMenuIcon::Named("plus"),
                    label: UiText::verbatim("New Item"),
                    disabled: false,
                },
                morino_ui_surface::plugin::AddMenuEntry {
                    id: "brand-item",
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
            id: &'static str,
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
}

/// Hosts the Rust surface pump inside the TSX tree so queued surface actions
/// and core publications are applied while the engine's reactive runtime is active.
#[component]
pub fn CoreSurfacePump() -> impl IntoElement {
    let anchor = nsh_core::element::element_ref();
    FALLBACK_TRIGGER.with(|slot| *slot.borrow_mut() = Some(anchor));
    nsh_core::prelude::cleanup(|| {
        FALLBACK_TRIGGER.with(|slot| {
            *slot.borrow_mut() = None;
        });
    });
    nsh_core::prelude::set_interval(std::time::Duration::from_millis(16), || {
        if let Some(core) = ClientCore::current() {
            core.sync_modal_occlusion();
            // Drain queued surface actions (e.g. FocusPanel dispatched right
            // before a tab-menu `rename`) BEFORE invoking the menu entry so the
            // target panel is already active when rename opens.
            core.surface.refresh(&core.host_ui);
            let pending_menus =
                PENDING_MENU_INVOKES.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
            let pending_adds =
                PENDING_ADD_MENU_INVOKES.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
            let pending_actions =
                PENDING_PANEL_ACTIONS.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
            let ran_any = !pending_menus.is_empty()
                || !pending_adds.is_empty()
                || !pending_actions.is_empty();
            if !pending_menus.is_empty() {
                let trigger = FALLBACK_TRIGGER.with(|slot| *slot.borrow());
                for (panel_id, entry_id) in pending_menus {
                    invoke_tab_menu_entry_for(&core.surface, &panel_id, &entry_id, trigger);
                }
            }
            for (kind, id, placement) in pending_adds {
                core.surface
                    .invoke_add_menu(&kind, &id, parse_placement(&placement));
            }
            for (panel_id, action, payload) in pending_actions {
                core.surface.send_to_panel(&panel_id, &action, &payload);
            }
            if ran_any {
                // Publish resulting state changes (e.g. inline_editor_active)
                // on the same tick.
                core.surface.refresh(&core.host_ui);
            }
            super::runtime::sync_workspace_snapshot_for_core(&core);
        }
    });
    nsh_core::prelude::view()
        .element_ref(&anchor)
        .into_element()
}
