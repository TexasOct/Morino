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
            let pending_focus =
                current
                    .pending_resource_focus
                    .borrow_mut()
                    .take()
                    .filter(|entry| {
                        serde_json::to_string(&entry.workspace).ok().as_deref() == Some(id.as_str())
                    });
            if let Some(pending) = pending_focus {
                current.mutate(|frame| {
                    let _ = frame.state_mut().open_panel(
                        SurfaceSlot::Tiling,
                        pending.resource,
                        PlacementHint::NewStage,
                    );
                });
            }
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
        } else {
            current.pending_resource_focus.borrow_mut().take();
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
    let candidate = computed(move || {
        primary
            .as_ref()
            .map(|p| p.initial_workspace_resources())
            .unwrap_or_default()
    });
    effect(move || {
        restored_revision.get();
        let Some(id) = scope.get() else {
            return;
        };
        if active_scope.borrow().as_deref() != Some(id.as_str()) {
            return;
        }
        let resources = candidate.get();
        if resources.is_empty() {
            return;
        }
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
                        resources[0].clone(),
                        PlacementHint::ActivePane,
                    );
                    for resource in &resources[1..] {
                        let _ = frame.state_mut().open_panel(
                            SurfaceSlot::Tiling,
                            resource.clone(),
                            PlacementHint::NewStage,
                        );
                    }
                    if resources.len() > 1 {
                        let _ = frame.state_mut().focus_resource(&resources[0]);
                    }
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
            if m.selected.is_some() {
                return Some(None);
            }
            let ready = (m.connected && m.registry_request == Some(m.request))
                || m.daemons
                    .iter()
                    .any(|d| d.connected && !d.workspaces.is_empty());
            if !ready {
                return None;
            }
            let saved = startup_store
                .read(&Selector::navigation(MAIN_WINDOW))
                .value
                .workspace;
            let chosen = saved
                .filter(|key| m.workspace_available(key))
                .or_else(|| m.preferred_available_workspace());
            chosen.map(Some)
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
                    stages: Vec::new(),
                    active_stage: None,
                },
            );

            let step_state = signal(String::from("init"));
            let verdict = signal(String::from("ok:init"));
            let open_shell = shell.clone();
            let open_res_a = res_a.clone();
            let switch_b_scope_b = scope_b.clone();
            let switch_a_scope_a = scope_a.clone();

            let check_shell = shell.clone();
            let check_scope_a = scope_a.clone();
            let check_scope_b = scope_b.clone();
            let check_res_a = res_a.clone();
            let check_res_b = res_b.clone();
            effect(move || {
                let step = step_state.get();
                let pane = check_shell.read(|s| s.pane(0).unwrap().items.clone());
                let keys = |scope: &str| -> Vec<String> {
                    check_shell
                        .layouts
                        .borrow()
                        .get(scope)
                        .map(|doc| doc.panes[0].items.iter().map(|r| r.key.clone()).collect())
                        .unwrap_or_default()
                };
                let ok = match step.as_str() {
                    "opened-a" => {
                        pane == vec![check_res_a.clone()]
                            && keys(&check_scope_a) == vec![check_res_a.key.clone()]
                    }
                    "switched-b" => {
                        pane == vec![check_res_b.clone()]
                            && keys(&check_scope_b) == vec![check_res_b.key.clone()]
                            && keys(&check_scope_a) == vec![check_res_a.key.clone()]
                    }
                    "switched-a" => pane == vec![check_res_a.clone()],
                    "cleared" => pane.is_empty(),
                    _ => false,
                };
                verdict.set(if ok {
                    format!("ok:{step}")
                } else {
                    format!("bad:{step}:{pane:?}")
                });
            });
            let verdict_text = verdict.clone();

            view()
                .flex_col()
                .w_full()
                .h_full()
                .child(surface_shell(shell, copy))
                .child(text(move || verdict_text.get()))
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
                            step_state.set("cleared".into());
                        }),
                )
        }

        let mut app = Harness::without_motion(&Root::new::<LayoutHarness>(|| ()), 1180., 780.);
        app.press("Test open ws-a");
        assert!(app.texts.values().any(|t| t == "ok:opened-a"));
        app.press("Test switch ws-b");
        assert!(app.texts.values().any(|t| t == "ok:switched-b"));
        app.press("Test switch ws-a");
        assert!(app.texts.values().any(|t| t == "ok:switched-a"));
        app.press("Test clear scope");
        assert!(app.texts.values().any(|t| t == "ok:cleared"));
    }

    #[test]
    fn rapid_workspace_switches_disconnect_settings_return_and_cross_workspace_search_focus_stay_isolated()
     {
        #[component]
        fn LayoutFlowHarness() -> impl IntoElement {
            nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
            let backend = BackendId::parse("local").unwrap();
            let ws_a = WorkspaceKey {
                backend: backend.clone(),
                workspace: WorkspaceId::parse("ws-a").unwrap(),
            };
            let ws_b = WorkspaceKey {
                backend: backend.clone(),
                workspace: WorkspaceId::parse("ws-b").unwrap(),
            };
            let ws_c = WorkspaceKey {
                backend,
                workspace: WorkspaceId::parse("ws-c").unwrap(),
            };
            let scope_a = serde_json::to_string(&ws_a).unwrap();
            let scope_b = serde_json::to_string(&ws_b).unwrap();
            let scope_c = serde_json::to_string(&ws_c).unwrap();
            let res_a = ResourceKey::new(
                octarium_ui_sessions::surface::SESSION_KIND,
                serde_json::to_string(&SessionKey {
                    workspace: ws_a.clone(),
                    session: SessionId::new("sa"),
                })
                .unwrap(),
            );
            let res_a2 = ResourceKey::new(
                octarium_ui_sessions::surface::SESSION_KIND,
                serde_json::to_string(&SessionKey {
                    workspace: ws_a.clone(),
                    session: SessionId::new("sa-2"),
                })
                .unwrap(),
            );
            let res_b = ResourceKey::new(
                octarium_ui_sessions::surface::SESSION_KIND,
                serde_json::to_string(&SessionKey {
                    workspace: ws_b.clone(),
                    session: SessionId::new("sb"),
                })
                .unwrap(),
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

            let step_state = signal(String::from("init"));
            let verdict = signal(String::from("ok:init"));
            let check_shell = shell.clone();
            let check_res_a = res_a.clone();
            let check_res_b = res_b.clone();
            effect(move || {
                let step = step_state.get();
                let items: Vec<ResourceKey> = check_shell.read(|s| {
                    s.panes()
                        .values()
                        .flat_map(|pane| pane.items.iter().cloned())
                        .collect()
                });
                let drawer_visible = check_shell.read(|s| s.drawer_stage().visible);
                let ok = match step.as_str() {
                    "rapid-a" | "reconnected-a" | "cancelled-stale" => {
                        items == vec![check_res_a.clone()]
                    }
                    "rapid-b" => items.is_empty(),
                    "drawer-open" | "settings-closed" => {
                        items == vec![check_res_a.clone()] && drawer_visible
                    }
                    "settings-open" => check_shell.read(|s| s.main_page().is_some()),
                    "disconnected" => items.is_empty(),
                    "search-b" => items.contains(&check_res_b),
                    _ => false,
                };
                verdict.set(if ok {
                    format!("ok:{step}")
                } else {
                    format!("bad:{step}:{items:?}:drawer={drawer_visible}")
                });
            });
            let verdict_text = verdict.clone();

            let s1 = shell.clone();
            let s1_res = res_a.clone();
            let s2 = shell.clone();
            let s2_a = scope_a.clone();
            let s2_b = scope_b.clone();
            let s3 = shell.clone();
            let s4 = shell.clone();
            let s5 = shell.clone();
            let s6 = shell.clone();
            let s7 = shell.clone();
            let s7_a = scope_a.clone();
            let s8 = shell.clone();
            let s8_ws_b = ws_b;
            let s8_res_b = res_b;
            let s8_b = scope_b;
            let s9 = shell;
            let s9_ws_a = ws_a;
            let s9_res_a2 = res_a2;
            let s9_c = scope_c;
            let s9_a = scope_a;

            view()
                .flex_col()
                .w_full()
                .h_full()
                .child(surface_shell(s1.clone(), copy))
                .child(text(move || verdict_text.get()))
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Step open a".into()))
                        .on_press(move || {
                            s1.mutate(|frame| {
                                frame
                                    .state_mut()
                                    .open_panel(
                                        SurfaceSlot::Tiling,
                                        s1_res.clone(),
                                        PlacementHint::ActivePane,
                                    )
                                    .unwrap();
                            });
                            step_state.set("rapid-a".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Step rapid b".into()))
                        .on_press(move || {
                            let _ = &s2;
                            selected_scope.set(Some(s2_b.clone()));
                            step_state.set("rapid-b".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Step rapid a".into()))
                        .on_press(move || {
                            selected_scope.set(Some(s2_a.clone()));
                            step_state.set("rapid-a".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Step open drawer".into()))
                        .on_press(move || {
                            s3.toggle_drawer();
                            step_state.set("drawer-open".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Step settings open".into()))
                        .on_press(move || {
                            s4.settings();
                            step_state.set("settings-open".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Step settings close".into()))
                        .on_press(move || {
                            s5.close_page();
                            step_state.set("settings-closed".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Step disconnect".into()))
                        .on_press(move || {
                            let _ = &s6;
                            selected_scope.set(None);
                            step_state.set("disconnected".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Step reconnect".into()))
                        .on_press(move || {
                            let _ = &s7;
                            selected_scope.set(Some(s7_a.clone()));
                            step_state.set("reconnected-a".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Step search b".into()))
                        .on_press(move || {
                            s8.open_search_resource(s8_ws_b.clone(), s8_res_b.clone());
                            selected_scope.set(Some(s8_b.clone()));
                            step_state.set("search-b".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Step deliver stale ws-c".into()))
                        .on_press(move || {
                            s9.open_search_resource(s9_ws_a.clone(), s9_res_a2.clone());
                            selected_scope.set(Some(s9_c.clone()));
                            step_state.set("rapid-b".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Step deliver ws-a after stale".into()))
                        .on_press(move || {
                            selected_scope.set(Some(s9_a.clone()));
                            step_state.set("cancelled-stale".into());
                        }),
                )
        }

        let mut app = Harness::without_motion(&Root::new::<LayoutFlowHarness>(|| ()), 1180., 780.);
        app.press("Step open a");
        assert!(app.texts.values().any(|t| t == "ok:rapid-a"));
        app.press("Step rapid b");
        assert!(app.texts.values().any(|t| t == "ok:rapid-b"));
        app.press("Step rapid a");
        assert!(app.texts.values().any(|t| t == "ok:rapid-a"));
        app.press("Step open drawer");
        assert!(app.texts.values().any(|t| t == "ok:drawer-open"));
        app.press("Step settings open");
        assert!(app.texts.values().any(|t| t == "ok:settings-open"));
        app.press("Step settings close");
        assert!(app.texts.values().any(|t| t == "ok:settings-closed"));
        app.press("Step disconnect");
        assert!(app.texts.values().any(|t| t == "ok:disconnected"));
        app.press("Step reconnect");
        assert!(app.texts.values().any(|t| t == "ok:reconnected-a"));
        app.press("Step search b");
        assert!(app.texts.values().any(|t| t == "ok:search-b"));
        app.press("Step deliver stale ws-c");
        assert!(app.texts.values().any(|t| t == "ok:rapid-b"));
        app.press("Step deliver ws-a after stale");
        assert!(app.texts.values().any(|t| t == "ok:cancelled-stale"));
    }
}
