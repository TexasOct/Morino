//! Core layout lifecycle: stale-layout pruning and saved-workspace startup navigation.

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    num::NonZeroU64,
    rc::Rc,
    time::Duration,
};

use morino_api::{ErrorCode, WorkspaceKey};
use morino_ui_core::store::{ClientStore, Patch, Selector, WindowId};
use morino_ui_workspace::snapshot::Snapshot;
use nsh_core::prelude::*;

use super::ClientLink;
use crate::{core::surface::SurfaceCore, persistence::layout::LayoutCheckpoint};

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
                .is_none_or(|s| s.backend == saved.backend)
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

/// Prunes persisted layout scopes for deselected or removed workspaces once
/// their owning daemon supplies an authoritative registry snapshot.
pub(super) fn install_core_layout_pruning(link: &ClientLink, surface: &Rc<SurfaceCore>) {
    let prune_layouts = surface.layouts_handle();
    let active_scope = surface.active_layout_scope_handle();
    let prune_writer = surface.layout_writer_handle();
    let prune_model = link.model;
    effect(move || {
        let to_prune = prune_model.with(|m| {
            let mut stale = HashSet::new();
            if let Some(deselected) = &m.archive.deselected
                && let Ok(key) = serde_json::to_string(deselected)
            {
                stale.insert(key);
            }
            let mut authoritative_backends = HashSet::new();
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
                    prune_model.with_untracked(|m| {
                        m.selected
                            .as_ref()
                            .and_then(|key| serde_json::to_string(key).ok())
                    })
                }),
                layouts: prune_layouts.borrow().clone(),
            }));
        }
    });
}

/// Shared startup workspace selection and navigation persistence owned by `ClientCore`.
pub(super) fn install_core_startup_navigation(
    link: &ClientLink,
    surface: &Rc<SurfaceCore>,
    store: Option<ClientStore>,
    initial_active_workspace: Option<String>,
) {
    let Some(connection) = link.connection.clone() else {
        return;
    };
    let model = link.model;
    let fallback_saved = initial_active_workspace
        .as_deref()
        .and_then(|raw| serde_json::from_str::<WorkspaceKey>(raw).ok());
    let restored = Cell::new(false);
    let wait_expired = signal(false);
    let wait_task: Rc<RefCell<Option<Spawned<()>>>> = Rc::default();
    let cleanup_task = wait_task.clone();
    cleanup(move || {
        if let Some(task) = cleanup_task.borrow_mut().take() {
            task.cancel();
        }
    });
    let startup_store = store.clone();
    let startup_conn = connection.clone();
    let startup_surface = surface.clone();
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
            StartupNavigationDecision::AlreadySelected => {
                restored.set(true);
                if let Some(task) = wait_task.borrow_mut().take() {
                    task.cancel();
                }
            }
            StartupNavigationDecision::NoWorkspaces => {
                restored.set(true);
                if let Some(task) = wait_task.borrow_mut().take() {
                    task.cancel();
                }
                startup_surface.clear_provisional_startup_layout();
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

#[cfg(test)]
mod tests {
    use morino_api::{BackendId, WorkspaceKey};
    use morino_domain::workspace::{ProjectId, WorkspaceId};
    use morino_ui_workspace::snapshot::{
        DaemonEndpointSummary, DaemonRow, MemberFeedState, Snapshot, WorkspaceRow,
    };

    use super::{StartupNavigationDecision, startup_workspace_decision};

    #[test]
    fn startup_prefers_saved_workspace_when_available() {
        let backend = BackendId::parse("local").unwrap();
        let ws_a = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("ws-a").unwrap(),
        };
        let ws_b = WorkspaceKey {
            backend,
            workspace: WorkspaceId::parse("ws-b").unwrap(),
        };
        let mut model = Snapshot::connecting(1);
        model.connected = true;
        model.registry_request = Some(1);
        let project_id = ProjectId::from_persisted_path(std::path::Path::new("/tmp/p")).unwrap();
        model.workspaces = vec![
            WorkspaceRow {
                key: ws_a,
                title: "A".into(),
                project: "P".into(),
                project_id: project_id.clone(),
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: ws_b.clone(),
                title: "B".into(),
                project: "P".into(),
                project_id,
                checkout: None,
                naming: None,
            },
        ];
        assert_eq!(
            startup_workspace_decision(&model, Some(&ws_b), false),
            StartupNavigationDecision::Select(ws_b)
        );
    }

    #[test]
    fn startup_waits_for_connecting_secondary_when_primary_has_no_workspaces() {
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
            color: None,
            app_version: None,
            install_mode: None,
            can_upgrade: false,
            update_channel: None,
            upstream_auth_endpoint_id: None,
            upstream_auth_label: None,
            upstream_auth_url: None,
            registry_version: None,
            projects: Vec::new(),
            workspaces: Vec::new(),
        }];
        assert_eq!(
            startup_workspace_decision(&model, None, false),
            StartupNavigationDecision::Wait
        );
        assert_eq!(
            startup_workspace_decision(&model, None, true),
            StartupNavigationDecision::NoWorkspaces
        );
    }
}
