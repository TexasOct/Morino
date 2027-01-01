//! Schema V2 layout persistence, workspace layout switching, and snapshot restore.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use morino_ui_surface::{
    frame::FrameLayoutDocument,
    plugin::{ResourceKey, SurfaceSlot},
};
use nsh_core::prelude::untracked;

use super::{
    SurfaceCore,
    types::{CoreSurfacePanel, CoreSurfaceSnapshot, SurfaceViewState},
};
use crate::persistence::layout::{LayoutCheckpoint, SurfaceLayoutStore};

impl SurfaceCore {
    /// Installs the shared layout store and seeds the in-memory layout map once.
    pub(crate) fn install_layout_store(&self, store: Option<SurfaceLayoutStore>) {
        if let Some(store) = store {
            if self.layout_store.borrow().is_none() {
                *self.layout_writer.borrow_mut() = Some(store.writer());
            }
            *self.layout_store.borrow_mut() = Some(store);
            self.ensure_layout_loaded();
        } else {
            self.layout_store_allowed.set(false);
            self.layout_loaded.set(true);
        }
    }

    fn ensure_layout_loaded(&self) {
        if self.layout_loaded.get() {
            return;
        }
        self.layout_loaded.set(true);
        let loaded = self
            .layout_store()
            .and_then(|store| store.load_all().ok())
            .unwrap_or((None, HashMap::new()));
        *self.layouts.borrow_mut() = loaded.1;
        *self.saved_active_workspace.borrow_mut() = loaded.0;
    }

    pub(crate) fn layouts_handle(&self) -> Rc<RefCell<HashMap<String, FrameLayoutDocument>>> {
        self.ensure_layout_loaded();
        self.layouts.clone()
    }

    pub(crate) fn active_layout_scope_handle(&self) -> Rc<RefCell<Option<String>>> {
        self.ensure_layout_loaded();
        self.active_layout_scope.clone()
    }

    pub(crate) fn layout_writer_handle(
        &self,
    ) -> Option<tokio::sync::watch::Sender<Option<LayoutCheckpoint>>> {
        self.ensure_layout_loaded();
        self.layout_writer.borrow().clone()
    }

    /// Loads the shared Schema V2 layout documents into the surface cache.
    pub(crate) fn load_layout_documents(
        &self,
    ) -> (Option<String>, HashMap<String, FrameLayoutDocument>) {
        self.ensure_layout_loaded();
        (
            self.saved_active_workspace.borrow().clone(),
            self.layouts.borrow().clone(),
        )
    }

    /// Stores the shared Schema V2 layout documents and persists them.
    pub(crate) fn save_layout_documents(
        &self,
        active_workspace: Option<String>,
        layouts: HashMap<String, FrameLayoutDocument>,
    ) -> bool {
        self.save_layout_checkpoint(active_workspace, layouts)
    }

    /// Commits a layout checkpoint into the shared cache and writer.
    pub(crate) fn save_layout_checkpoint(
        &self,
        active_workspace: Option<String>,
        layouts: HashMap<String, FrameLayoutDocument>,
    ) -> bool {
        let active = active_workspace.filter(|key| layouts.contains_key(key));
        self.ensure_layout_loaded();
        *self.layouts.borrow_mut() = layouts.clone();
        *self.active_layout_scope.borrow_mut() = active.clone();
        *self.saved_active_workspace.borrow_mut() = active.clone();
        if let Some(writer) = self.layout_writer.borrow().as_ref() {
            writer.send_replace(Some(LayoutCheckpoint {
                active_workspace: active,
                layouts,
            }));
            return true;
        }
        self.layout_store()
            .is_some_and(|store| store.save_all(active.as_deref(), &layouts).is_ok())
    }

    /// Restores the last persisted workspace layout as the pre-connection
    /// display page scope without selecting the workspace authoritatively.
    pub(crate) fn restore_startup_layout(&self) -> bool {
        self.ensure_layout_loaded();
        let Some(saved) = self.saved_active_workspace.borrow().clone() else {
            return false;
        };
        if !self.layouts.borrow().contains_key(&saved) {
            return false;
        }
        if self.active_layout_scope.borrow().as_deref() == Some(saved.as_str()) {
            return true;
        }
        let snapshot = self.switch_workspace_layout(Some(saved));
        if snapshot.ok {
            self.provisional_startup.set(true);
        }
        snapshot.ok
    }

    /// Clears a pre-connection provisional startup scope when the authoritative
    /// daemon registry confirms there are no workspaces to display.
    pub(crate) fn clear_provisional_startup_layout(&self) {
        if !self.provisional_startup.replace(false) {
            return;
        }
        untracked(|| {
            self.display_workspace_scope.set(None);
        });
        *self.active_layout_scope.borrow_mut() = None;
        *self.saved_active_workspace.borrow_mut() = None;
        let placeholder = ResourceKey::new("session", "primary");
        {
            let mut frame = self.frame.borrow_mut();
            let _ = frame.state_mut().reset_surface(placeholder.clone());
            let _ = frame
                .state_mut()
                .retire_resources_without_primary(std::slice::from_ref(&placeholder));
        }
        {
            let mut view = self.view_state.borrow_mut();
            view.active_workspace = None;
            view.panels.clear();
            view.order.clear();
            view.last_panel_id = None;
            view.revision = view.revision.wrapping_add(1);
        }
        self.bump_scope_revision();
        let _ = self.bump_frame_revision();
        self.notify_mutation();
    }

    /// Checkpoints the live frame into the shared per-workspace layout cache.
    pub(crate) fn persist_live_layout(&self) {
        let scope = self
            .active_layout_scope
            .borrow()
            .clone()
            .or_else(|| self.view_state.borrow().active_workspace.clone());
        let Some(scope) = scope else {
            return;
        };
        self.ensure_layout_loaded();
        let doc = {
            let frame = self.frame.borrow();
            let mut doc = frame.layout_document();
            doc.workspace_scope = Some(scope.clone());
            doc
        };
        if self.provisional_startup.get() {
            let empty_live = doc
                .stages
                .iter()
                .all(|stage| stage.panes.iter().all(|pane| pane.items.is_empty()));
            if empty_live {
                return;
            }
        }
        let changed = {
            let mut layouts = self.layouts.borrow_mut();
            if layouts.get(&scope) == Some(&doc) {
                false
            } else {
                layouts.insert(scope.clone(), doc);
                true
            }
        };
        if changed {
            let layouts = self.layouts.borrow().clone();
            let active = self.active_layout_scope.borrow().clone().or(Some(scope));
            if let Some(writer) = self.layout_writer.borrow().as_ref() {
                writer.send_replace(Some(LayoutCheckpoint {
                    active_workspace: active,
                    layouts,
                }));
            } else if let Some(store) = self.layout_store.borrow().as_ref() {
                let _ = store.save_all(active.as_deref(), &layouts);
            }
        }
    }

    /// Checkpoints the live frame and synchronously saves the layout cache.
    pub(crate) fn flush_persistence(&self) {
        self.persist_live_layout();
        let active = self.active_layout_scope.borrow().clone();
        let layouts = self.layouts.borrow().clone();
        if let Some(store) = self.layout_store() {
            let _ = store.save_all(active.as_deref(), &layouts);
        }
    }

    pub(crate) fn layout_store(&self) -> Option<SurfaceLayoutStore> {
        if let Some(store) = self.layout_store.borrow().clone() {
            return Some(store);
        }
        if cfg!(test) {
            return None;
        }
        if !self.layout_store_allowed.get() {
            return None;
        }
        if crate::core::process::is_test_runner() {
            return None;
        }
        let store =
            SurfaceLayoutStore::open(&crate::persistence::preferences::client_directory()).ok()?;
        if self.layout_writer.borrow().is_none() {
            *self.layout_writer.borrow_mut() = Some(store.writer());
        }
        *self.layout_store.borrow_mut() = Some(store.clone());
        Some(store)
    }

    pub(crate) fn switch_workspace_layout(
        &self,
        workspace_key: Option<String>,
    ) -> CoreSurfaceSnapshot {
        self.ensure_layout_loaded();
        if workspace_key.is_some()
            && self.active_layout_scope.borrow().as_deref() == workspace_key.as_deref()
        {
            self.provisional_startup.set(false);
            return self.snapshot();
        }
        self.provisional_startup.set(false);
        self.persist_live_layout();
        untracked(|| {
            self.display_workspace_scope.set(workspace_key.clone());
        });
        let saved = workspace_key
            .as_ref()
            .and_then(|key| self.layouts.borrow().get(key).cloned());
        let had_drawers = self
            .frame
            .borrow()
            .state()
            .instances()
            .any(|instance| instance.slot == SurfaceSlot::RightDrawer);
        let result = {
            let mut frame = self.frame.borrow_mut();
            if let Some(document) = &saved {
                let kinds: Vec<String> = document
                    .stages
                    .iter()
                    .flat_map(|stage| stage.panes.iter())
                    .flat_map(|pane| pane.items.iter())
                    .chain(document.panes.iter().flat_map(|pane| pane.items.iter()))
                    .map(|resource| resource.kind.clone())
                    .collect();
                for kind in kinds {
                    self.ensure_provider(frame.state_mut(), &kind);
                }
                frame.restore_layout(document).is_ok()
            } else {
                self.ensure_provider(frame.state_mut(), "session");
                let primary_resources = frame
                    .state()
                    .registry()
                    .descriptors()
                    .find(|descriptor| {
                        descriptor.slot == SurfaceSlot::Tiling && descriptor.primary_candidate
                    })
                    .map(|descriptor| descriptor.kind)
                    .and_then(|kind| frame.state().registry().provider(kind))
                    .map(|provider| provider.initial_workspace_resources())
                    .unwrap_or_default();
                if let Some(first) = primary_resources.first() {
                    let first = first.clone();
                    let mut ok = frame.state_mut().reset_surface(first.clone()).is_ok();
                    for resource in primary_resources.into_iter().skip(1) {
                        ok &= frame
                            .state_mut()
                            .open_panel(
                                SurfaceSlot::Tiling,
                                resource,
                                morino_ui_surface::plugin::PlacementHint::NewStage,
                            )
                            .is_ok();
                    }
                    let _ = frame.state_mut().focus_resource(&first);
                    ok
                } else {
                    let placeholder = ResourceKey::new("session", "primary");
                    let ok = frame.state_mut().reset_surface(placeholder.clone()).is_ok();
                    if ok {
                        let _ = frame
                            .state_mut()
                            .retire_resources_without_primary(std::slice::from_ref(&placeholder));
                    }
                    ok
                }
            }
        };
        *self.active_layout_scope.borrow_mut() = workspace_key.clone();
        *self.saved_active_workspace.borrow_mut() = workspace_key.clone();
        let (has_drawers, restored_drawer_id) = {
            let borrowed = self.frame.borrow();
            let state = borrowed.state();
            let has = state
                .instances()
                .any(|instance| instance.slot == SurfaceSlot::RightDrawer);
            let active = state.drawer().active.map(|id| match id {
                "morino.files" => "files-drawer".to_owned(),
                "morino.git" => "git-drawer".to_owned(),
                other => other.to_owned(),
            });
            (has, active)
        };
        if (had_drawers || has_drawers)
            && let Some(core) = crate::core::client::ClientCore::current()
        {
            core.host_ui
                .drawer_version
                .update(|v| *v = v.wrapping_add(1));
        }
        {
            let mut view = self.view_state.borrow_mut();
            view.active_workspace = workspace_key.clone();
            view.revision = view.revision.wrapping_add(1);
            view.ok = result;
            view.last_panel_id = None;
            if let Some(id) = restored_drawer_id {
                view.active_drawer_id = id;
            }
            view.main_page_id = None;
        }
        let snapshot = self.snapshot();
        self.persist_live_layout();
        self.bump_scope_revision();
        let _ = self.bump_frame_revision();
        snapshot
    }

    pub(crate) fn reset_surface(&self, workspace_key: Option<String>) -> CoreSurfaceSnapshot {
        self.provisional_startup.set(false);
        untracked(|| {
            self.display_workspace_scope.set(workspace_key.clone());
        });
        let resource = ResourceKey::new("session", "primary");
        let had_drawers = self
            .frame
            .borrow()
            .state()
            .instances()
            .any(|instance| instance.slot == SurfaceSlot::RightDrawer);
        let result = {
            let mut frame = self.frame.borrow_mut();
            self.ensure_provider(frame.state_mut(), "session");
            frame.state_mut().reset_surface(resource.clone())
        };
        if had_drawers && let Some(core) = crate::core::client::ClientCore::current() {
            core.host_ui
                .drawer_version
                .update(|v| *v = v.wrapping_add(1));
        }
        *self.active_layout_scope.borrow_mut() = workspace_key.clone();
        let mut view = self.view_state.borrow_mut();
        *view = SurfaceViewState {
            active_workspace: workspace_key.clone(),
            revision: view.revision.wrapping_add(1),
            ok: result.is_ok(),
            ..SurfaceViewState::default()
        };
        if result.is_ok() {
            view.order.push(resource.clone());
            view.panels.insert(
                resource,
                CoreSurfacePanel {
                    id: "session-1".to_owned(),
                    kind: "session".to_owned(),
                    resource_key: "session:primary".to_owned(),
                    title: "Session".to_owned(),
                    icon: "message".to_owned(),
                    workspace_key,
                    mount_mode: "retained".to_owned(),
                    dirty: false,
                    status: "idle".to_owned(),
                    native_chrome: !self.is_headless_kind("session"),
                    inline_editor_active: false,
                    tab_menu_entries: Vec::new(),
                },
            );
            view.last_panel_id = Some("session-1".to_owned());
        }
        drop(view);
        let snapshot = self.snapshot();
        self.bump_scope_revision();
        let _ = self.bump_frame_revision();
        snapshot
    }

    pub(super) fn restore_snapshot_payload(
        &self,
        state: &mut morino_ui_surface::frame::FrameState,
        payload: &serde_json::Value,
    ) -> bool {
        use morino_ui_surface::frame::{
            FrameLayoutDocument, PaneSnapshot, PersistedResource, StageSnapshot, TilingSnapshot,
        };
        fn parse_leaf(text: &str) -> u64 {
            text.strip_prefix("leaf-")
                .and_then(|rest| rest.parse::<u64>().ok())
                .map(|v| v.saturating_sub(1))
                .unwrap_or(0)
        }
        fn node_from(value: &serde_json::Value) -> TilingSnapshot {
            if value.get("type").and_then(|v| v.as_str()) == Some("split") {
                TilingSnapshot::Split {
                    axis: if value.get("axis").and_then(|v| v.as_str()) == Some("vertical") {
                        morino_ui_surface::frame::SplitAxis::Vertical
                    } else {
                        morino_ui_surface::frame::SplitAxis::Horizontal
                    },
                    ratio: value.get("ratio").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32,
                    first: Box::new(
                        value
                            .get("first")
                            .map(node_from)
                            .unwrap_or(TilingSnapshot::Leaf { leaf_id: 0 }),
                    ),
                    second: Box::new(
                        value
                            .get("second")
                            .map(node_from)
                            .unwrap_or(TilingSnapshot::Leaf { leaf_id: 0 }),
                    ),
                }
            } else {
                TilingSnapshot::Leaf {
                    leaf_id: parse_leaf(
                        value.get("id").and_then(|v| v.as_str()).unwrap_or("leaf-1"),
                    ),
                }
            }
        }
        fn panes_from(
            node: &serde_json::Value,
            panel_res: &std::collections::HashMap<String, PersistedResource>,
            out: &mut Vec<PaneSnapshot>,
        ) {
            if node.get("type").and_then(|v| v.as_str()) == Some("split") {
                if let Some(first) = node.get("first") {
                    panes_from(first, panel_res, out);
                }
                if let Some(second) = node.get("second") {
                    panes_from(second, panel_res, out);
                }
                return;
            }
            let leaf = parse_leaf(node.get("id").and_then(|v| v.as_str()).unwrap_or("leaf-1"));
            let items = node
                .get("tabIds")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|id| id.as_str().and_then(|id| panel_res.get(id).cloned()))
                        .collect()
                })
                .unwrap_or_default();
            let selected = node
                .get("activeTabId")
                .and_then(|v| v.as_str())
                .and_then(|id| panel_res.get(id).cloned());
            out.push(PaneSnapshot {
                leaf_id: leaf,
                items,
                selected,
            });
        }
        let Some(panels) = payload.get("panels").and_then(|v| v.as_array()) else {
            return false;
        };
        let workspace_key = panels.iter().find_map(|panel| {
            panel
                .get("workspaceKey")
                .and_then(|v| v.as_str())
                .map(str::to_owned)
        });
        let mut panel_res = std::collections::HashMap::new();
        let mut restore_order = Vec::new();
        let mut restore_panels = std::collections::HashMap::new();
        let mut next_seq = 2u64;
        for panel in panels {
            let Some(id) = panel.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(kind) = panel.get("kind").and_then(|v| v.as_str()) else {
                continue;
            };
            let resource_key = panel
                .get("resourceKey")
                .and_then(|v| v.as_str())
                .unwrap_or(id);
            let key = resource_key
                .split_once(':')
                .map(|(_, key)| key.to_owned())
                .unwrap_or_else(|| resource_key.to_owned());
            if let Some((_, seq)) = id.rsplit_once('-')
                && let Ok(seq) = seq.parse::<u64>()
            {
                next_seq = next_seq.max(seq + 1);
            }
            let resource = PersistedResource {
                kind: kind.to_owned(),
                key,
                label: None,
            };
            panel_res.insert(id.to_owned(), resource.clone());
            let rust_kind: &'static str = super::intern_kind_str(kind);
            let resource_handle = ResourceKey::new(rust_kind, resource.key.clone());
            let title = panel
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or(kind)
                .to_owned();
            let workspace = panel
                .get("workspaceKey")
                .and_then(|v| v.as_str())
                .map(str::to_owned)
                .or_else(|| workspace_key.clone());
            let mount_mode = panel
                .get("mountMode")
                .and_then(|v| v.as_str())
                .unwrap_or("inline")
                .to_owned();
            let dirty = panel
                .get("dirty")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let status = panel
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("idle")
                .to_owned();
            let icon = panel
                .get("icon")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            restore_order.push(resource_handle.clone());
            restore_panels.insert(
                resource_handle,
                CoreSurfacePanel {
                    id: id.to_owned(),
                    kind: kind.to_owned(),
                    resource_key: resource_key.to_owned(),
                    title,
                    icon,
                    workspace_key: workspace,
                    mount_mode,
                    dirty,
                    status,
                    native_chrome: false,
                    inline_editor_active: false,
                    tab_menu_entries: Vec::new(),
                },
            );
        }
        let Some(root) = payload.get("root") else {
            return false;
        };
        let mut panes = Vec::new();
        panes_from(root, &panel_res, &mut panes);
        let focused = parse_leaf(
            payload
                .get("focusedLeafId")
                .and_then(|v| v.as_str())
                .unwrap_or("leaf-1"),
        );
        let stages = if let Some(list) = payload
            .get("stages")
            .and_then(|v| v.as_array())
            .filter(|a| !a.is_empty())
        {
            list.iter()
                .enumerate()
                .map(|(index, stage)| {
                    let root_val = stage.get("root").unwrap_or(root);
                    let mut stage_panes = Vec::new();
                    panes_from(root_val, &panel_res, &mut stage_panes);
                    StageSnapshot {
                        stage_id: index as u64,
                        tiling: node_from(root_val),
                        panes: stage_panes,
                        active_leaf: stage
                            .get("activeLeafId")
                            .and_then(|v| v.as_str())
                            .map(parse_leaf),
                        maximized_leaf: stage
                            .get("maximizedLeafId")
                            .and_then(|v| v.as_str())
                            .map(parse_leaf),
                    }
                })
                .collect::<Vec<_>>()
        } else {
            vec![StageSnapshot {
                stage_id: 0,
                tiling: node_from(root),
                panes,
                active_leaf: Some(focused),
                maximized_leaf: None,
            }]
        };
        let active_stage = payload
            .get("activeStageId")
            .and_then(|v| v.as_str())
            .and_then(|s| s.strip_prefix("stage-"))
            .and_then(|v| v.parse::<u64>().ok())
            .map(|v| v.saturating_sub(1))
            .unwrap_or(0);
        let document = FrameLayoutDocument {
            schema_version: 2,
            workspace_scope: None,
            tiling: stages
                .first()
                .map(|s| s.tiling.clone())
                .unwrap_or(TilingSnapshot::Leaf { leaf_id: 0 }),
            panes: stages.first().map(|s| s.panes.clone()).unwrap_or_default(),
            active_leaf: Some(focused),
            drawer: morino_ui_surface::frame::DrawerSnapshot {
                active_id: payload
                    .get("activeDrawerId")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned),
                visible: false,
                width: None,
            },
            maximized_leaf: None,
            stages,
            active_stage: Some(active_stage),
        };
        match FrameLayoutDocument::restore(state, &document) {
            Ok(()) => {
                let mut view = self.view_state.borrow_mut();
                view.active_workspace = workspace_key;
                view.panels = restore_panels;
                view.order = restore_order;
                view.next_seq = next_seq;
                view.last_panel_id = None;
                true
            }
            Err(_) => false,
        }
    }
}
