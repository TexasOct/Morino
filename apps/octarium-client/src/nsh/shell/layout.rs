//! Surface frame layout restoration, multi-workspace V2 persistence, startup
//! workspace selection, and install-exit checkpoints.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    num::NonZeroU64,
    time::Duration,
};

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_ui_core::store::{FlushOutcome, Patch, Selector, WindowId};
use octarium_ui_surface::{
    frame::FrameLayoutDocument,
    plugin::{PlacementHint, SurfaceSlot},
};

use super::ShellState;
use crate::persistence::layout::{LayoutCheckpoint, SurfaceLayoutStore};

const MAIN_WINDOW: WindowId = WindowId(NonZeroU64::MIN);

pub(super) fn install_effects(
    shell: &ShellState,
    scope: Memo<Option<String>>,
    initial_layouts: HashMap<String, FrameLayoutDocument>,
    empty: FrameLayoutDocument,
    writer: Option<tokio::sync::watch::Sender<Option<LayoutCheckpoint>>>,
) {
    let layouts = shell.layouts.clone();
    *layouts.borrow_mut() = initial_layouts;

    if let Some(connection) = &shell.link.connection {
        connection.prewarm_after_window_layout();
    }

    let previous = layouts.clone();
    let active_scope = shell.active_layout_scope.clone();
    let restored_revision = signal(0_u64);
    let current = shell.clone();
    let restore_writer = writer.clone();
    effect(move || {
        let id = scope.get();
        if *active_scope.borrow() == id {
            return;
        }
        let prev = active_scope.borrow().clone();
        if let Some(prev_id) = prev.as_ref() {
            let mut outgoing_doc = current.frame.borrow().layout_document();
            outgoing_doc.workspace_scope = Some(prev_id.clone());
            if previous.borrow().get(prev_id) != Some(&outgoing_doc) {
                previous.borrow_mut().insert(prev_id.clone(), outgoing_doc);
            }
        }
        let saved = id
            .as_ref()
            .and_then(|id| previous.borrow().get(id).cloned());
        *active_scope.borrow_mut() = None;
        current.overlay.set(false);
        current.mutate(|frame| {
            if frame
                .restore_layout(saved.as_ref().unwrap_or(&empty))
                .is_err()
            {
                let _ = frame.restore_layout(&empty);
            }
        });
        *active_scope.borrow_mut() = id.clone();
        if let Some(id) = id {
            let mut restored_doc = current.frame.borrow().layout_document();
            restored_doc.workspace_scope = Some(id.clone());
            let updated = previous.borrow().get(&id) != Some(&restored_doc);
            if updated {
                previous.borrow_mut().insert(id.clone(), restored_doc);
            }
            if let Some(writer) = &restore_writer {
                writer.send_replace(Some(LayoutCheckpoint {
                    active_workspace: Some(id),
                    layouts: previous.borrow().clone(),
                }));
            }
        }
        restored_revision.update(|n| *n = n.wrapping_add(1));
    });

    let current = shell.clone();
    let active_scope = shell.active_layout_scope.clone();
    let primary = shell
        .frame
        .borrow()
        .state()
        .registry()
        .providers()
        .find(|p| p.descriptor().primary_candidate)
        .cloned();
    let candidate = computed(move || primary.as_ref().and_then(|p| p.primary_resource()));
    effect(move || {
        restored_revision.get();
        let Some(id) = scope.get() else {
            return;
        };
        if active_scope.borrow().as_deref() != Some(id.as_str()) {
            return;
        }
        let Some(resource) = candidate.get() else {
            return;
        };
        untracked(|| {
            if current
                .frame
                .borrow()
                .state()
                .panes()
                .values()
                .all(|pane| pane.items.is_empty())
            {
                current.mutate(|frame| {
                    let _ = frame.state_mut().open_panel(
                        SurfaceSlot::Tiling,
                        resource,
                        PlacementHint::ActivePane,
                    );
                });
            }
        });
    });

    let current = shell.clone();
    let active_scope = shell.active_layout_scope.clone();
    effect(move || {
        current.revision.get();
        let Some(id) = scope.get_untracked() else {
            return;
        };
        if active_scope.borrow().as_deref() != Some(id.as_str()) {
            return;
        }
        let doc = current.frame.borrow().layout_document();
        if doc.workspace_scope.as_deref() != Some(id.as_str()) {
            return;
        }
        if layouts.borrow().get(&id) != Some(&doc) {
            layouts.borrow_mut().insert(id.clone(), doc);
            if let Some(writer) = &writer {
                writer.send_replace(Some(LayoutCheckpoint {
                    active_workspace: Some(id),
                    layouts: layouts.borrow().clone(),
                }));
            }
        }
    });

    install_startup_workspace_navigation(shell);
}

fn install_startup_workspace_navigation(shell: &ShellState) {
    let Some(store) = shell.presentation().cloned() else {
        return;
    };
    let Some(connection) = shell.link.connection.clone() else {
        return;
    };
    let model = shell.link.model;
    let restored = Cell::new(false);
    let startup_store = store.clone();
    let startup_conn = connection.clone();
    effect(move || {
        if restored.get() {
            return;
        }
        let candidate = model.with(|m| {
            if !m.connected || m.registry_request != Some(m.request) {
                return None;
            }
            if m.selected.is_some() {
                return Some(None);
            }
            let saved = startup_store
                .read(&Selector::navigation(MAIN_WINDOW))
                .value
                .workspace;
            let chosen = saved
                .filter(|key| m.workspace_available(key))
                .or_else(|| m.first_available_workspace());
            Some(chosen)
        });
        if let Some(chosen) = candidate {
            restored.set(true);
            if let Some(key) = chosen {
                let _ = startup_conn.select_with_hints(key, Vec::new());
            }
        }
    });

    let last_persisted = RefCell::new(None::<WorkspaceKey>);
    effect(move || {
        let selected = model.with(|m| {
            (m.connected && m.registry_request == Some(m.request))
                .then(|| m.selected.clone())
                .flatten()
        });
        let Some(key) = selected else {
            return;
        };
        if last_persisted.borrow().as_ref() == Some(&key) {
            return;
        }
        *last_persisted.borrow_mut() = Some(key.clone());
        let expected = store.read(&Selector::navigation(MAIN_WINDOW)).revision;
        let _ = store.submit(Patch::Navigate {
            window: MAIN_WINDOW,
            expected,
            workspace: Some(key),
        });
    });
}

impl ShellState {
    pub(super) fn checkpoint_before_install(
        &self,
        store: Option<&SurfaceLayoutStore>,
    ) -> Result<(), String> {
        let active = self.link.model.with_untracked(|m| {
            m.selected
                .as_ref()
                .and_then(|key| serde_json::to_string(key).ok())
        });
        if let Some(id) = &active
            && self.active_layout_scope.borrow().as_deref() == Some(id.as_str())
        {
            let doc = self.frame.borrow().layout_document();
            self.layouts.borrow_mut().insert(id.clone(), doc);
        }
        let result = (|| -> Result<(), String> {
            if let Some(store) = store {
                store
                    .save_all(active.as_deref(), &self.layouts.borrow())
                    .map_err(|e| format!("surface layout checkpoint: {e}"))?;
            }
            if let Some(presentation) = self.presentation()
                && !matches!(
                    presentation.flush(Duration::from_secs(2)),
                    FlushOutcome::Durable { .. }
                )
            {
                return Err("presentation store flush did not complete cleanly".into());
            }
            Ok(())
        })();
        #[cfg(target_os = "macos")]
        if result.is_err() {
            crate::nsh::install_exit::record_checkpoint_failure();
        }
        result
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use nsh_core::{element::Root, prelude::*};
    use octarium_api::{BackendId, SessionKey, WorkspaceKey};
    use octarium_domain::{SessionId, settings::locale::SupportedLocale, workspace::WorkspaceId};
    use octarium_ui_surface::{
        frame::{FrameLayoutDocument, PaneSnapshot, SCHEMA_VERSION, TilingSnapshot},
        plugin::{PlacementHint, ResourceKey, SurfaceSlot},
    };
    use octarium_ui_workspace::snapshot::Snapshot;

    use crate::nsh::{
        app::surface_shell,
        app_host::{AppHost, ClientLink},
        harness::Harness,
        shell::ShellState,
    };

    #[test]
    fn switching_workspaces_keeps_per_workspace_layouts_isolated_and_filters_poisoned_entries() {
        #[component]
        fn LayoutHarness() -> impl IntoElement {
            nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
            let backend = BackendId::parse("local").unwrap();
            let ws_a = WorkspaceKey {
                backend: backend.clone(),
                workspace: WorkspaceId::parse("ws-a").unwrap(),
            };
            let ws_b = WorkspaceKey {
                backend,
                workspace: WorkspaceId::parse("ws-b").unwrap(),
            };
            let scope_a = serde_json::to_string(&ws_a).unwrap();
            let scope_b = serde_json::to_string(&ws_b).unwrap();
            let session_a = SessionKey {
                workspace: ws_a.clone(),
                session: SessionId::new("sa"),
            };
            let session_b = SessionKey {
                workspace: ws_b.clone(),
                session: SessionId::new("sb"),
            };
            let res_a = ResourceKey::new(
                octarium_ui_sessions::surface::SESSION_KIND,
                serde_json::to_string(&session_a).unwrap(),
            );
            let res_b = ResourceKey::new(
                octarium_ui_sessions::surface::SESSION_KIND,
                serde_json::to_string(&session_b).unwrap(),
            );

            let copy = signal_with(
                Rc::new(RefCell::new(octarium_i18n::I18n::new(
                    SupportedLocale::EnUs,
                ))),
                SignalEquals::Never,
            )
            .read_only();
            let settings =
                octarium_ui_settings::view::panel::SettingsPanel::new(Err("offline".into()));
            let selected_scope = signal(Some(scope_a.clone()));
            let shell = ShellState::new(
                copy,
                crate::nsh::shell::notifications::WindowNotifications::new(),
                AppHost::new(settings),
                |_, snapshot| {
                    snapshot.workspace_id = computed(move || selected_scope.get());
                    (
                        ClientLink {
                            model: signal(Snapshot::connecting(1)),
                            connection: None,
                        },
                        None,
                    )
                },
            );

            // Pre-seed a poisoned layout for ws-b containing a session from ws-a plus its own session.
            shell.layouts.borrow_mut().insert(
                scope_b.clone(),
                FrameLayoutDocument {
                    schema_version: SCHEMA_VERSION,
                    workspace_scope: Some(scope_b.clone()),
                    tiling: TilingSnapshot::Leaf { leaf_id: 0 },
                    panes: vec![PaneSnapshot {
                        leaf_id: 0,
                        items: vec![(&res_a).into(), (&res_b).into()],
                        selected: Some((&res_a).into()),
                    }],
                    active_leaf: Some(0),
                    drawer: Default::default(),
                    maximized_leaf: None,
                },
            );

            let step_state = signal(String::from("init"));
            let open_shell = shell.clone();
            let open_scope_a = scope_a.clone();
            let open_res_a = res_a.clone();

            let switch_b_shell = shell.clone();
            let switch_b_scope_a = scope_a.clone();
            let switch_b_scope_b = scope_b.clone();
            let switch_b_res_a = res_a.clone();
            let switch_b_res_b = res_b.clone();

            let switch_a_shell = shell.clone();
            let switch_a_scope_a = scope_a;
            let switch_a_res_a = res_a;
            let clear_shell = shell.clone();

            view()
                .flex_col()
                .w_full()
                .h_full()
                .child(surface_shell(shell, copy))
                .child(text(move || step_state.get()))
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Test open ws-a".into()))
                        .on_press(move || {
                            open_shell.mutate(|frame| {
                                frame
                                    .state_mut()
                                    .open_panel(
                                        SurfaceSlot::Tiling,
                                        open_res_a.clone(),
                                        PlacementHint::ActivePane,
                                    )
                                    .unwrap();
                            });
                            let saved: Vec<_> = open_shell
                                .layouts
                                .borrow()
                                .get(&open_scope_a)
                                .unwrap()
                                .panes[0]
                                .items
                                .iter()
                                .map(|r| r.key.clone())
                                .collect();
                            assert_eq!(saved, vec![open_res_a.key.clone()]);
                            step_state.set("opened-a".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Test switch ws-b".into()))
                        .on_press(move || {
                            selected_scope.set(Some(switch_b_scope_b.clone()));
                            assert_eq!(
                                switch_b_shell.read(|s| s.pane(0).unwrap().items.clone()),
                                vec![switch_b_res_b.clone()]
                            );
                            let saved_b: Vec<_> = switch_b_shell
                                .layouts
                                .borrow()
                                .get(&switch_b_scope_b)
                                .unwrap()
                                .panes[0]
                                .items
                                .iter()
                                .map(|r| r.key.clone())
                                .collect();
                            assert_eq!(saved_b, vec![switch_b_res_b.key.clone()]);
                            let saved_a: Vec<_> = switch_b_shell
                                .layouts
                                .borrow()
                                .get(&switch_b_scope_a)
                                .unwrap()
                                .panes[0]
                                .items
                                .iter()
                                .map(|r| r.key.clone())
                                .collect();
                            assert_eq!(saved_a, vec![switch_b_res_a.key.clone()]);
                            step_state.set("switched-b".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Test switch ws-a".into()))
                        .on_press(move || {
                            selected_scope.set(Some(switch_a_scope_a.clone()));
                            assert_eq!(
                                switch_a_shell.read(|s| s.pane(0).unwrap().items.clone()),
                                vec![switch_a_res_a.clone()]
                            );
                            step_state.set("switched-a".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Test clear scope".into()))
                        .on_press(move || {
                            selected_scope.set(None);
                            assert!(clear_shell.read(|s| s.pane(0).unwrap().items.is_empty()));
                            step_state.set("cleared".into());
                        }),
                )
        }

        let mut app = Harness::without_motion(&Root::new::<LayoutHarness>(|| ()), 1180., 780.);
        app.press("Test open ws-a");
        assert!(app.texts.values().any(|t| t == "opened-a"));
        app.press("Test switch ws-b");
        assert!(app.texts.values().any(|t| t == "switched-b"));
        app.press("Test switch ws-a");
        assert!(app.texts.values().any(|t| t == "switched-a"));
        app.press("Test clear scope");
        assert!(app.texts.values().any(|t| t == "cleared"));
    }
}
