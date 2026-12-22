//! Surface frame layout restoration, multi-workspace V2 persistence, startup
//! workspace selection, and install-exit checkpoints.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    num::NonZeroU64,
    time::Duration,
};

use nsh_core::prelude::*;
use octarium_api::{ErrorCode, WorkspaceKey};
use octarium_ui_core::store::{FlushOutcome, Patch, Selector, WindowId};
use octarium_ui_surface::{
    frame::FrameLayoutDocument,
    plugin::{PlacementHint, SurfaceSlot},
};
use octarium_ui_workspace::snapshot::Snapshot;

use super::ShellState;
use crate::persistence::layout::{LayoutCheckpoint, SurfaceLayoutStore};

const MAIN_WINDOW: WindowId = WindowId(NonZeroU64::MIN);
const SAVED_WORKSPACE_WAIT: Duration = Duration::from_millis(2500);

#[derive(Clone, Debug, PartialEq, Eq)]
enum StartupNavigationDecision {
    AlreadySelected,
    Wait,
    Select(WorkspaceKey),
    NoWorkspaces,
}

fn daemon_may_still_supply_workspace(model: &Snapshot, saved: &WorkspaceKey) -> bool {
    let secondary_connecting = model.daemons.iter().any(|d| {
        d.connecting
            && d.verified_backend
                .as_ref()
                .is_none_or(|b| b == &saved.backend)
            && d.service
                .as_ref()
                .is_none_or(|s| &s.backend == &saved.backend)
    });
    if secondary_connecting {
        return true;
    }
    let primary_row = model.daemons.iter().find(|d| d.primary);
    let primary_failed =
        primary_row.is_some_and(|d| !d.connected && !d.connecting && d.error.is_some());
    !model.connected && model.error.is_none() && !primary_failed
}

fn startup_workspace_decision(
    model: &Snapshot,
    saved: Option<&WorkspaceKey>,
    wait_expired: bool,
) -> StartupNavigationDecision {
    if model.selected.is_some() {
        return StartupNavigationDecision::AlreadySelected;
    }
    let any_ready = (model.connected && model.registry_request == Some(model.request))
        || model
            .daemons
            .iter()
            .any(|d| d.connected && !d.workspaces.is_empty());
    if !any_ready {
        return StartupNavigationDecision::Wait;
    }
    if let Some(saved_key) = saved {
        if model.workspace_available(saved_key) {
            return StartupNavigationDecision::Select(saved_key.clone());
        }
        if !wait_expired && daemon_may_still_supply_workspace(model, saved_key) {
            return StartupNavigationDecision::Wait;
        }
    }
    match model.preferred_available_workspace() {
        Some(key) => StartupNavigationDecision::Select(key),
        None if !wait_expired && model.daemons.iter().any(|d| d.connecting) => {
            StartupNavigationDecision::Wait
        }
        None => StartupNavigationDecision::NoWorkspaces,
    }
}

pub(super) fn install_effects(
    shell: &ShellState,
    scope: Memo<Option<String>>,
    initial_active_workspace: Option<String>,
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
        if let Ok(ws) = serde_json::from_str::<WorkspaceKey>(&id)
            && current.link.model.with_untracked(|m| {
                m.surface_sync_backends.contains(&ws.backend)
                    && m.surface_snapshots.contains_key(&ws.backend)
            })
        {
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
                .stages()
                .iter()
                .all(|stage| stage.panes.values().all(|pane| pane.items.is_empty()))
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
    let prune_layouts = layouts.clone();
    let prune_writer = writer.clone();
    let prune_model = shell.link.model;
    effect(move || {
        let to_prune = prune_model.with(|m| {
            let mut stale = std::collections::HashSet::new();
            if let Some(deselected) = &m.archive.deselected
                && let Ok(key) = serde_json::to_string(deselected)
            {
                stale.insert(key);
            }
            let mut authoritative_backends = std::collections::HashSet::new();
            if m.connected
                && m.registry_request == Some(m.request)
                && let Some(service) = &m.registry_service
            {
                authoritative_backends.insert(service.backend.clone());
            }
            for daemon in &m.daemons {
                if daemon.connected
                    && !daemon.connecting
                    && daemon.registry_version.is_some()
                    && let Some(service) = &daemon.service
                {
                    authoritative_backends.insert(service.backend.clone());
                }
            }
            (stale, authoritative_backends, m.clone())
        });
        let (deselected_keys, authoritative_backends, model_snapshot) = to_prune;
        let active = active_scope.borrow().clone();
        let removed = {
            let mut map = prune_layouts.borrow_mut();
            let before = map.len();
            map.retain(|raw, _| {
                if active.as_deref() == Some(raw.as_str()) {
                    return true;
                }
                if deselected_keys.contains(raw) {
                    return false;
                }
                let Ok(parsed) = serde_json::from_str::<WorkspaceKey>(raw) else {
                    return true;
                };
                if !authoritative_backends.contains(&parsed.backend) {
                    return true;
                }
                model_snapshot.workspace_available(&parsed)
            });
            map.len() != before
        };
        if removed && let Some(writer) = &prune_writer {
            writer.send_replace(Some(LayoutCheckpoint {
                active_workspace: active.or_else(|| {
                    current.link.model.with_untracked(|m| {
                        m.selected
                            .as_ref()
                            .and_then(|key| serde_json::to_string(key).ok())
                    })
                }),
                layouts: prune_layouts.borrow().clone(),
            }));
        }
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

    install_startup_workspace_navigation(shell, initial_active_workspace);
    super::surface_sync::install_surface_sync(shell, scope, restored_revision.read_only());
}

fn install_startup_workspace_navigation(
    shell: &ShellState,
    initial_active_workspace: Option<String>,
) {
    let Some(connection) = shell.link.connection.clone() else {
        return;
    };
    let store = shell.presentation().cloned();
    let fallback_saved = initial_active_workspace
        .as_deref()
        .and_then(|raw| serde_json::from_str::<WorkspaceKey>(raw).ok());
    let model = shell.link.model;
    let restored = Cell::new(false);
    let wait_expired = signal(false);
    let wait_task: std::rc::Rc<RefCell<Option<Spawned<()>>>> = std::rc::Rc::default();
    let cleanup_task = wait_task.clone();
    cleanup(move || {
        if let Some(task) = cleanup_task.borrow_mut().take() {
            task.cancel();
        }
    });
    let startup_store = store.clone();
    let startup_conn = connection.clone();
    effect(move || {
        if restored.get() {
            return;
        }
        let expired = wait_expired.get();
        let saved = startup_store
            .as_ref()
            .and_then(|store| {
                store
                    .read(&Selector::navigation(MAIN_WINDOW))
                    .value
                    .workspace
            })
            .or_else(|| fallback_saved.clone());
        let (decision, any_ready) = model.with(|m| {
            let ready = (m.connected && m.registry_request == Some(m.request))
                || m.daemons
                    .iter()
                    .any(|d| d.connected && !d.workspaces.is_empty());
            (
                startup_workspace_decision(m, saved.as_ref(), expired),
                ready,
            )
        });
        match decision {
            StartupNavigationDecision::Wait => {
                if any_ready && !expired && wait_task.borrow().is_none() {
                    let wait_expired = wait_expired;
                    let wait_task_done = wait_task.clone();
                    *wait_task.borrow_mut() = Some(set_timeout(SAVED_WORKSPACE_WAIT, move || {
                        wait_task_done.borrow_mut().take();
                        wait_expired.set(true);
                    }));
                }
            }
            StartupNavigationDecision::AlreadySelected
            | StartupNavigationDecision::NoWorkspaces => {
                restored.set(true);
                if let Some(task) = wait_task.borrow_mut().take() {
                    task.cancel();
                }
            }
            StartupNavigationDecision::Select(key) => {
                restored.set(true);
                if let Some(task) = wait_task.borrow_mut().take() {
                    task.cancel();
                }
                let _ = startup_conn.select_with_hints(key, Vec::new());
            }
        }
    });

    let Some(store) = store else {
        return;
    };
    let last_persisted = RefCell::new(None::<WorkspaceKey>);
    effect(move || {
        let selected = model.with(|m| {
            let ready = m.selected.as_ref().is_some_and(|key| {
                (m.connected && m.registry_request == Some(m.request)) || m.workspace_available(key)
            });
            ready.then(|| m.selected.clone()).flatten()
        });
        let Some(key) = selected else {
            return;
        };
        if last_persisted.borrow().as_ref() == Some(&key) {
            return;
        }
        let expected = store.read(&Selector::navigation(MAIN_WINDOW)).revision;
        let first = store.submit(Patch::Navigate {
            window: MAIN_WINDOW,
            expected,
            workspace: Some(key.clone()),
        });
        let result = match first {
            Err(error) if error.code == ErrorCode::Conflict => {
                let retry_expected = store.read(&Selector::navigation(MAIN_WINDOW)).revision;
                store.submit(Patch::Navigate {
                    window: MAIN_WINDOW,
                    expected: retry_expected,
                    workspace: Some(key.clone()),
                })
            }
            other => other,
        };
        if result.is_ok() {
            *last_persisted.borrow_mut() = Some(key);
        }
    });
}

impl ShellState {
    pub(in crate::nsh) fn flush_persistence(&self) {
        let active = self.link.model.with_untracked(|m| {
            m.selected
                .as_ref()
                .and_then(|key| serde_json::to_string(key).ok())
        });
        if let Some(id) = &active
            && self.active_layout_scope.borrow().as_deref() == Some(id.as_str())
        {
            let mut doc = self.frame.borrow().layout_document();
            doc.workspace_scope = Some(id.clone());
            self.layouts.borrow_mut().insert(id.clone(), doc);
        }
        if let Some(store) = &self.layout_store {
            let _ = store.save_all(active.as_deref(), &self.layouts.borrow());
        }
        if let Some(presentation) = self.presentation() {
            let _ = presentation.flush(Duration::from_millis(500));
        }
        crate::nsh::process::flush_preferences(Duration::from_millis(500));
    }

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
            let poisoned_tiling = TilingSnapshot::Leaf { leaf_id: 0 };
            let poisoned_panes = vec![PaneSnapshot {
                leaf_id: 0,
                items: vec![(&res_a).into(), (&res_b).into()],
                selected: Some((&res_a).into()),
            }];
            shell.layouts.borrow_mut().insert(
                scope_b.clone(),
                FrameLayoutDocument {
                    schema_version: SCHEMA_VERSION,
                    workspace_scope: Some(scope_b.clone()),
                    tiling: poisoned_tiling.clone(),
                    panes: poisoned_panes.clone(),
                    active_leaf: Some(0),
                    drawer: Default::default(),
                    maximized_leaf: None,
                    stages: vec![octarium_ui_surface::frame::StageSnapshot {
                        stage_id: 0,
                        tiling: poisoned_tiling,
                        panes: poisoned_panes,
                        active_leaf: Some(0),
                        maximized_leaf: None,
                    }],
                    active_stage: Some(0),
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

    #[test]
    fn startup_workspace_decision_respects_saved_waits_for_connecting_daemon_and_falls_back() {
        use octarium_api::{
            ServiceId,
            observe::summary::{Activity, WorkspaceActivity},
        };
        use octarium_ui_workspace::snapshot::{
            DaemonEndpointSummary, DaemonRow, LOCAL_DAEMON_ROW, MemberFeedState, ProjectRow,
            WorkspaceRow,
        };

        let primary_backend = BackendId::parse("primary").unwrap();
        let secondary_backend = BackendId::parse("secondary").unwrap();
        let project = octarium_domain::workspace::ProjectId::from_persisted_path(
            std::path::Path::new("/tmp/p"),
        )
        .unwrap();
        let ws_p1 = WorkspaceKey {
            backend: primary_backend.clone(),
            workspace: WorkspaceId::parse("p1").unwrap(),
        };
        let ws_p2 = WorkspaceKey {
            backend: primary_backend.clone(),
            workspace: WorkspaceId::parse("p2").unwrap(),
        };
        let ws_s1 = WorkspaceKey {
            backend: secondary_backend.clone(),
            workspace: WorkspaceId::parse("s1").unwrap(),
        };

        // Primary connected with ws_p2 active (higher activity rank) and ws_p1 idle (saved).
        let mut model = Snapshot::connecting(1);
        model.connected = true;
        model.registry_request = Some(1);
        model.registry_service = Some(ServiceId {
            backend: primary_backend.clone(),
            epoch: 1,
        });
        model.projects = vec![ProjectRow {
            id: project.clone(),
            title: "P".into(),
            archived: false,
            version: None,
        }];
        model.workspaces = vec![
            WorkspaceRow {
                key: ws_p1.clone(),
                title: "P1".into(),
                project: "P".into(),
                project_id: project.clone(),
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: ws_p2.clone(),
                title: "P2".into(),
                project: "P".into(),
                project_id: project.clone(),
                checkout: None,
                naming: None,
            },
        ];
        let mut activity = std::collections::HashMap::new();
        activity.insert(
            ws_p2.clone(),
            WorkspaceActivity {
                activity: Activity::Active,
                running: 2,
            },
        );
        model.member_activity = std::sync::Arc::new(activity);

        assert_eq!(
            super::startup_workspace_decision(&model, Some(&ws_p1), false),
            super::StartupNavigationDecision::Select(ws_p1.clone())
        );

        // Already selected must never override.
        model.selected = Some(ws_p2.clone());
        assert_eq!(
            super::startup_workspace_decision(&model, Some(&ws_p1), false),
            super::StartupNavigationDecision::AlreadySelected
        );
        model.selected = None;

        // Saved workspace on a secondary daemon that is still connecting must wait,
        // not prematurely fall back to primary.
        model.daemons = vec![
            DaemonRow {
                id: None,
                key: LOCAL_DAEMON_ROW.into(),
                label: "Local".into(),
                primary: true,
                endpoint: DaemonEndpointSummary::Unix {
                    socket: std::path::PathBuf::from("/tmp/p.sock"),
                },
                service: model.registry_service.clone(),
                hostname: None,
                verified_backend: Some(primary_backend),
                connecting: false,
                connected: true,
                connect_supported: false,
                can_manage_host: true,
                can_manage_pairing: true,
                member_feed: MemberFeedState::Live,
                link_health: None,
                reconnect: Default::default(),
                error: None,
                registry_version: None,
                projects: model.projects.clone(),
                workspaces: model.workspaces.clone(),
            },
            DaemonRow {
                id: None,
                key: "sec".into(),
                label: "Remote".into(),
                primary: false,
                endpoint: DaemonEndpointSummary::Remote {
                    host: "127.0.0.1".into(),
                    port: 9000,
                },
                service: None,
                hostname: None,
                verified_backend: Some(secondary_backend.clone()),
                connecting: true,
                connected: false,
                connect_supported: true,
                can_manage_host: false,
                can_manage_pairing: false,
                member_feed: MemberFeedState::Unknown,
                link_health: None,
                reconnect: Default::default(),
                error: None,
                registry_version: None,
                projects: Vec::new(),
                workspaces: Vec::new(),
            },
        ];
        assert_eq!(
            super::startup_workspace_decision(&model, Some(&ws_s1), false),
            super::StartupNavigationDecision::Wait
        );

        // Once the wait expires (or secondary fails), fall back to preferred workspace (ws_p2).
        assert_eq!(
            super::startup_workspace_decision(&model, Some(&ws_s1), true),
            super::StartupNavigationDecision::Select(ws_p2.clone())
        );
        model.daemons[1].connecting = false;
        model.daemons[1].error = Some("unreachable".into());
        assert_eq!(
            super::startup_workspace_decision(&model, Some(&ws_s1), false),
            super::StartupNavigationDecision::Select(ws_p2)
        );

        // Once secondary connects and exposes ws_s1, select ws_s1 immediately.
        model.daemons[1].error = None;
        model.daemons[1].connected = true;
        model.daemons[1].service = Some(ServiceId {
            backend: secondary_backend,
            epoch: 2,
        });
        model.daemons[1].workspaces = vec![WorkspaceRow {
            key: ws_s1.clone(),
            title: "S1".into(),
            project: "P".into(),
            project_id: project,
            checkout: None,
            naming: None,
        }];
        assert_eq!(
            super::startup_workspace_decision(&model, Some(&ws_s1), false),
            super::StartupNavigationDecision::Select(ws_s1)
        );
    }

    #[test]
    fn mobile_restart_restores_last_focused_workspace_and_non_first_tab() {
        use octarium_ui_core::store::{ClientStore, FlushOutcome, Patch, Selector};
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let backend = BackendId::parse("remote").unwrap();
        let ws_a = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("ws-a").unwrap(),
        };
        let ws_b = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("ws-b").unwrap(),
        };
        let scope_a = serde_json::to_string(&ws_a).unwrap();
        let scope_b = serde_json::to_string(&ws_b).unwrap();
        let session = |ws: &WorkspaceKey, id: &str| {
            ResourceKey::new(
                octarium_ui_sessions::surface::SESSION_KIND,
                serde_json::to_string(&SessionKey {
                    workspace: ws.clone(),
                    session: SessionId::new(id),
                })
                .unwrap(),
            )
        };
        let res_a1 = session(&ws_a, "sa1");
        let res_a2 = session(&ws_a, "sa2");
        let res_b1 = session(&ws_b, "sb1");
        let res_b2 = session(&ws_b, "sb2");
        let res_b3 = session(&ws_b, "sb3");

        let dir_path = dir.path().to_path_buf();
        thread_local! {
            static DIR: RefCell<Option<std::path::PathBuf>> = const { RefCell::new(None) };
            static WS_A: RefCell<Option<WorkspaceKey>> = const { RefCell::new(None) };
            static WS_B: RefCell<Option<WorkspaceKey>> = const { RefCell::new(None) };
            static RES: RefCell<Option<(ResourceKey, ResourceKey, ResourceKey, ResourceKey, ResourceKey)>> =
                const { RefCell::new(None) };
        }
        DIR.with(|slot| *slot.borrow_mut() = Some(dir_path.clone()));
        WS_A.with(|slot| *slot.borrow_mut() = Some(ws_a.clone()));
        WS_B.with(|slot| *slot.borrow_mut() = Some(ws_b.clone()));
        RES.with(|slot| {
            *slot.borrow_mut() = Some((
                res_a1.clone(),
                res_a2.clone(),
                res_b1.clone(),
                res_b2.clone(),
                res_b3.clone(),
            ))
        });

        let open_store = |path: &std::path::Path| -> ClientStore {
            let start = std::time::Instant::now();
            loop {
                match ClientStore::open_on(path, crate::async_runtime::runtime()) {
                    Ok(store) => return store,
                    Err(e)
                        if e.code == octarium_api::ErrorCode::Busy
                            && start.elapsed() < Duration::from_secs(2) =>
                    {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(e) => panic!("reopen presentation store: {e}"),
                }
            }
        };

        // Session 1: open ws-a (2 tabs), switch to ws-b (3 tabs), focus non-first tab (sb2), flush.
        #[component]
        fn SessionOne() -> impl IntoElement {
            nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
            let dir = DIR.with(|s| s.borrow().clone().unwrap());
            let ws_a = WS_A.with(|s| s.borrow().clone().unwrap());
            let ws_b = WS_B.with(|s| s.borrow().clone().unwrap());
            let (ra1, ra2, rb1, rb2, rb3) = RES.with(|s| s.borrow().clone().unwrap());
            let store = ClientStore::open_on(&dir, crate::async_runtime::runtime()).unwrap();
            let layout_store = crate::persistence::layout::SurfaceLayoutStore::open(&dir).unwrap();
            let selected = signal(Some(ws_a.clone()));
            let copy = signal_with(
                Rc::new(RefCell::new(octarium_i18n::I18n::new(
                    SupportedLocale::EnUs,
                ))),
                SignalEquals::Never,
            )
            .read_only();
            let settings =
                octarium_ui_settings::view::panel::SettingsPanel::new(Err("offline".into()));
            let shell = ShellState::with_presentation(
                copy,
                crate::nsh::shell::notifications::WindowNotifications::new(),
                AppHost::new(settings),
                Some(store.clone()),
                |_, snapshot| {
                    let mut initial = Snapshot::connecting(1);
                    initial.connected = true;
                    initial.selected = Some(ws_a.clone());
                    let model = signal(initial);
                    effect(move || {
                        let next = selected.get();
                        model.update(|m| m.selected = next.clone());
                    });
                    snapshot.connected = computed(move || model.with(|m| m.connected));
                    snapshot.workspace_id = computed(move || {
                        model.with(|m| {
                            m.selected
                                .as_ref()
                                .and_then(|key| serde_json::to_string(key).ok())
                        })
                    });
                    (
                        ClientLink {
                            model,
                            connection: None,
                        },
                        Some(layout_store),
                    )
                },
            );
            let setup_shell = shell.clone();
            let setup_ws_b = ws_b.clone();
            let flush_shell = shell.clone();
            let done = signal("init".to_owned());
            let done_view = done.clone();
            view()
                .flex_col()
                .w_full()
                .h_full()
                .child(surface_shell(shell, copy))
                .child(text(move || done_view.get()))
                .child(
                    view()
                        .h(px(0.0))
                        .optional_label(Some("Setup mobile tabs".into()))
                        .on_press(move || {
                            setup_shell.mutate(|frame| {
                                frame
                                    .state_mut()
                                    .open_panel(
                                        SurfaceSlot::Tiling,
                                        ra1.clone(),
                                        PlacementHint::ActivePane,
                                    )
                                    .unwrap();
                                frame
                                    .state_mut()
                                    .open_panel(
                                        SurfaceSlot::Tiling,
                                        ra2.clone(),
                                        PlacementHint::NewStage,
                                    )
                                    .unwrap();
                            });
                            selected.set(Some(setup_ws_b.clone()));
                            done.set("step1".into());
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .optional_label(Some("Populate ws-b and focus sb2".into()))
                        .on_press(move || {
                            flush_shell.mutate(|frame| {
                                frame
                                    .state_mut()
                                    .open_panel(
                                        SurfaceSlot::Tiling,
                                        rb1.clone(),
                                        PlacementHint::ActivePane,
                                    )
                                    .unwrap();
                                frame
                                    .state_mut()
                                    .open_panel(
                                        SurfaceSlot::Tiling,
                                        rb2.clone(),
                                        PlacementHint::NewStage,
                                    )
                                    .unwrap();
                                frame
                                    .state_mut()
                                    .open_panel(
                                        SurfaceSlot::Tiling,
                                        rb3.clone(),
                                        PlacementHint::NewStage,
                                    )
                                    .unwrap();
                                frame.state_mut().focus_resource(&rb2).unwrap();
                            });
                            let expected = store
                                .read(&Selector::navigation(super::MAIN_WINDOW))
                                .revision;
                            store
                                .submit(Patch::Navigate {
                                    window: super::MAIN_WINDOW,
                                    expected,
                                    workspace: Some(ws_b.clone()),
                                })
                                .unwrap();
                            assert!(matches!(
                                store.flush(Duration::from_secs(2)),
                                FlushOutcome::Durable { .. }
                            ));
                            flush_shell.flush_persistence();
                            done.set("flushed".into());
                        }),
                )
        }

        let insets = nsh_core::EdgeInsets {
            top: Points(59.0),
            right: Points(0.0),
            bottom: Points(34.0),
            left: Points(0.0),
        };
        let mut app1 = Harness::phone(&Root::new::<SessionOne>(|| ()), 402., 874., insets, 0.0);
        app1.press("Setup mobile tabs");
        app1.press("Populate ws-b and focus sb2");
        assert!(app1.texts.values().any(|t| t == "flushed"));
        drop(app1);

        // Session 2: cold restart from disk, verify startup picks ws-b AND active tab is sb2.
        let store2 = open_store(&dir_path);
        let layout_store2 =
            crate::persistence::layout::SurfaceLayoutStore::open(&dir_path).unwrap();
        let (active_ws, _) = layout_store2.load_all().unwrap();
        assert_eq!(active_ws.as_deref(), Some(scope_b.as_str()));
        assert_ne!(active_ws.as_deref(), Some(scope_a.as_str()));
        drop(layout_store2);
        let saved_nav = store2
            .read(&Selector::navigation(super::MAIN_WINDOW))
            .value
            .workspace;
        assert_eq!(saved_nav, Some(ws_b.clone()));
        drop(store2);

        let mut cold_model = Snapshot::connecting(1);
        cold_model.connected = true;
        cold_model.registry_request = Some(1);
        cold_model.workspaces = vec![
            octarium_ui_workspace::snapshot::WorkspaceRow {
                key: ws_a.clone(),
                title: "A".into(),
                project: "P".into(),
                project_id: octarium_domain::workspace::ProjectId::from_persisted_path(
                    std::path::Path::new("/tmp/p"),
                )
                .unwrap(),
                checkout: None,
                naming: None,
            },
            octarium_ui_workspace::snapshot::WorkspaceRow {
                key: ws_b.clone(),
                title: "B".into(),
                project: "P".into(),
                project_id: octarium_domain::workspace::ProjectId::from_persisted_path(
                    std::path::Path::new("/tmp/p"),
                )
                .unwrap(),
                checkout: None,
                naming: None,
            },
        ];
        assert_eq!(
            super::startup_workspace_decision(&cold_model, saved_nav.as_ref(), false),
            super::StartupNavigationDecision::Select(ws_b.clone())
        );

        #[component]
        fn SessionTwo() -> impl IntoElement {
            nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
            let dir = DIR.with(|s| s.borrow().clone().unwrap());
            let ws_b = WS_B.with(|s| s.borrow().clone().unwrap());
            let (_, _, rb1, rb2, rb3) = RES.with(|s| s.borrow().clone().unwrap());
            let store = {
                let start = std::time::Instant::now();
                loop {
                    match ClientStore::open_on(&dir, crate::async_runtime::runtime()) {
                        Ok(s) => break s,
                        Err(e)
                            if e.code == octarium_api::ErrorCode::Busy
                                && start.elapsed() < Duration::from_secs(2) =>
                        {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(e) => panic!("reopen presentation store in SessionTwo: {e}"),
                    }
                }
            };
            let layout_store = {
                let start = std::time::Instant::now();
                loop {
                    match crate::persistence::layout::SurfaceLayoutStore::open(&dir) {
                        Ok(s) => break s,
                        Err(e)
                            if e.code == octarium_api::ErrorCode::Busy
                                && start.elapsed() < Duration::from_secs(2) =>
                        {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(e) => panic!("reopen layout store in SessionTwo: {e}"),
                    }
                }
            };
            let copy = signal_with(
                Rc::new(RefCell::new(octarium_i18n::I18n::new(
                    SupportedLocale::EnUs,
                ))),
                SignalEquals::Never,
            )
            .read_only();
            let settings =
                octarium_ui_settings::view::panel::SettingsPanel::new(Err("offline".into()));
            let shell = ShellState::with_presentation(
                copy,
                crate::nsh::shell::notifications::WindowNotifications::new(),
                AppHost::new(settings),
                Some(store),
                |_, snapshot| {
                    let mut initial = Snapshot::connecting(1);
                    initial.connected = true;
                    initial.selected = Some(ws_b.clone());
                    let model = signal(initial);
                    snapshot.connected = computed(move || model.with(|m| m.connected));
                    snapshot.workspace_id = computed(move || {
                        model.with(|m| {
                            m.selected
                                .as_ref()
                                .and_then(|key| serde_json::to_string(key).ok())
                        })
                    });
                    (
                        ClientLink {
                            model,
                            connection: None,
                        },
                        Some(layout_store),
                    )
                },
            );
            let verdict = signal(String::new());
            let check = shell.clone();
            let verdict_out = verdict.clone();
            effect(move || {
                let (open_items, active_selected) = check.read(|s| {
                    let all: Vec<ResourceKey> = s
                        .stages()
                        .iter()
                        .flat_map(|stage| {
                            stage
                                .panes
                                .values()
                                .flat_map(|pane| pane.items.iter().cloned())
                        })
                        .collect();
                    let active = s
                        .pane(s.active_leaf())
                        .and_then(|pane| pane.selected.clone());
                    (all, active)
                });
                let ok = open_items.contains(&rb1)
                    && open_items.contains(&rb2)
                    && open_items.contains(&rb3)
                    && open_items.len() == 3
                    && active_selected.as_ref() == Some(&rb2);
                verdict_out.set(if ok {
                    "restored-ws-b-tab-sb2".into()
                } else {
                    format!("bad:{open_items:?}:{active_selected:?}")
                });
            });
            view()
                .flex_col()
                .w_full()
                .h_full()
                .child(surface_shell(shell, copy))
                .child(text(move || verdict.get()))
        }

        let app2 = Harness::phone(&Root::new::<SessionTwo>(|| ()), 402., 874., insets, 0.0);
        assert!(
            app2.texts.values().any(|t| t == "restored-ws-b-tab-sb2"),
            "expected restored-ws-b-tab-sb2, got: {:?}",
            app2.texts
                .values()
                .filter(|t| t.starts_with("bad:"))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn startup_waits_for_connecting_secondary_when_primary_has_no_workspaces() {
        use octarium_ui_workspace::snapshot::{DaemonEndpointSummary, DaemonRow, MemberFeedState};

        let mut model = Snapshot::connecting(1);
        model.connected = true;
        model.registry_request = Some(1);
        model.daemons = vec![DaemonRow {
            id: None,
            key: "sec".into(),
            label: "Secondary".into(),
            primary: false,
            endpoint: DaemonEndpointSummary::Remote {
                host: "127.0.0.1".into(),
                port: 9000,
            },
            service: None,
            hostname: None,
            verified_backend: None,
            connecting: true,
            connected: false,
            connect_supported: true,
            can_manage_host: false,
            can_manage_pairing: false,
            member_feed: MemberFeedState::Unknown,
            link_health: None,
            reconnect: Default::default(),
            error: None,
            registry_version: None,
            projects: Vec::new(),
            workspaces: Vec::new(),
        }];
        assert_eq!(
            super::startup_workspace_decision(&model, None, false),
            super::StartupNavigationDecision::Wait
        );
        assert_eq!(
            super::startup_workspace_decision(&model, None, true),
            super::StartupNavigationDecision::NoWorkspaces
        );
    }
}
