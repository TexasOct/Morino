//! Surface frame layout restoration, multi-workspace V2 persistence, startup
//! workspace selection, and install-exit checkpoints.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    num::NonZeroU64,
    rc::Rc,
    time::Duration,
};

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_ui_store::{FlushOutcome, Patch, Selector, WindowId};
use octarium_ui_surface::{
    frame::FrameLayoutDocument,
    plugin::{PlacementHint, SurfaceSlot},
};

use super::ShellState;
use crate::persistence::layout::{LayoutCheckpoint, SurfaceLayoutStore};

const MAIN_WINDOW: WindowId = WindowId(NonZeroU64::MIN);

fn workspace_available(model: &crate::runtime::Snapshot, key: &WorkspaceKey) -> bool {
    model.workspaces.iter().any(|row| &row.key == key)
        || model
            .daemons
            .iter()
            .filter(|daemon| daemon.connected)
            .any(|daemon| daemon.workspaces.iter().any(|row| &row.key == key))
}

fn first_available_workspace(model: &crate::runtime::Snapshot) -> Option<WorkspaceKey> {
    model
        .workspaces
        .first()
        .map(|row| row.key.clone())
        .or_else(|| {
            model
                .daemons
                .iter()
                .filter(|daemon| daemon.connected)
                .flat_map(|daemon| &daemon.workspaces)
                .next()
                .map(|row| row.key.clone())
        })
}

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
    let last = RefCell::new(None::<String>);
    let current = shell.clone();
    effect(move || {
        let id = scope.get();
        if *last.borrow() == id {
            return;
        }
        let saved = id
            .as_ref()
            .and_then(|id| previous.borrow().get(id).cloned());
        *last.borrow_mut() = id;
        current.notice.set(None);
        current.overlay.set(false);
        current.mutate(|frame| {
            if frame
                .restore_layout(saved.as_ref().unwrap_or(&empty))
                .is_err()
            {
                let _ = frame.restore_layout(&empty);
            }
        });
    });

    let current = shell.clone();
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
        if scope.get().is_none() {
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
    effect(move || {
        current.revision.get();
        let Some(id) = scope.get() else { return };
        let doc = current.frame.borrow().layout_document();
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
                .filter(|key| workspace_available(m, key))
                .or_else(|| first_available_workspace(m));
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
        if let Some(id) = &active {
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
