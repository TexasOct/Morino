//! Queued and immediate surface actions, add-menu invocation, and panel lookup.

use morino_ui_surface::plugin::{ResourceKey, SurfaceSlot};
use nsh_core::prelude::untracked;

use super::{
    SurfaceCore,
    types::{CoreSurfaceSnapshot, CoreTabMenuEntry, parse_leaf, parse_stage},
};

impl SurfaceCore {
    pub(crate) fn enqueue_action(&self, action: &str, payload: serde_json::Value) {
        self.pending_actions
            .borrow_mut()
            .push((action.to_owned(), payload));
    }

    pub(super) fn drain_pending_actions(&self) {
        let actions = std::mem::take(&mut *self.pending_actions.borrow_mut());
        for (action, payload) in actions {
            let _ = self.apply_action(&action, &payload);
        }
    }

    pub(crate) fn invoke_add_menu(
        &self,
        kind: &str,
        id: &str,
        placement: morino_ui_surface::plugin::PlacementHint,
    ) {
        let (owner, target) = nsh_core::element::create_root(|| {
            let frame = self.frame.borrow();
            let state = frame.state();
            untracked(|| {
                state
                    .add_menu_entries()
                    .into_iter()
                    .find(|(entry_kind, entry)| *entry_kind == kind && entry.id.as_ref() == id)
                    .filter(|(_, entry)| !entry.disabled)
                    .and_then(|(entry_kind, entry)| {
                        let provider = state.registry().provider(entry_kind)?;
                        Some((provider.clone(), entry.id, state.host_bridge()))
                    })
            })
        });
        if let Some((provider, entry_id, host)) = target {
            untracked(|| {
                provider.invoke_add_menu(entry_id.as_ref(), placement, host);
            });
        }
        owner.dispose();
    }

    pub(crate) fn send_to_panel(&self, panel_id: &str, action: &str, payload: &serde_json::Value) {
        let Some(resource) = self.resolve_panel(panel_id) else {
            return;
        };
        let handled = {
            let frame = self.frame.borrow();
            let Some(instance) = frame.state().instance_for_resource(&resource) else {
                return;
            };
            untracked(|| {
                instance.instance.handle_action(action, payload);
            });
            true
        };
        if handled {
            self.sync_panel_presentations();
            self.persist_live_layout();
        }
    }

    pub(crate) fn cached_tab_menu_entries(&self, panel_id: &str) -> Vec<CoreTabMenuEntry> {
        let view = self.view_state.borrow();
        view.panels
            .iter()
            .find(|(resource, panel)| panel.id == panel_id || resource.to_string() == panel_id)
            .map(|(_, panel)| panel.tab_menu_entries.clone())
            .unwrap_or_default()
    }

    pub(crate) fn resolve_panel(&self, id_or_resource: &str) -> Option<ResourceKey> {
        let view = self.view_state.borrow();
        view.panels
            .iter()
            .find(|(resource, panel)| {
                panel.id == id_or_resource || resource.to_string() == id_or_resource
            })
            .map(|(resource, _)| resource.clone())
    }

    pub(super) fn open_main_page_instance(
        &self,
        state: &mut morino_ui_surface::frame::FrameState,
        page: &str,
    ) {
        let kind = state
            .registry()
            .descriptors()
            .find(|descriptor| {
                descriptor.slot == SurfaceSlot::MainPage
                    && (descriptor.kind == page || descriptor.kind.rsplit('.').next() == Some(page))
            })
            .map(|descriptor| descriptor.kind);
        if let Some(kind) = kind {
            let resource = ResourceKey::new(kind, "main");
            let _ = state.open_panel(
                SurfaceSlot::MainPage,
                resource,
                morino_ui_surface::plugin::PlacementHint::ActivePane,
            );
        }
    }

    /// Applies one surface action and returns the next shared projection.
    pub(crate) fn apply_action(
        &self,
        action: &str,
        payload: &serde_json::Value,
    ) -> CoreSurfaceSnapshot {
        let mut ok = true;
        let mut frame = self.frame.borrow_mut();
        let state = frame.state_mut();
        match action {
            "switch_workspace_layout" => {
                let key = payload
                    .get("workspaceKey")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                drop(frame);
                return self.switch_workspace_layout(key);
            }
            "reset" => {
                drop(frame);
                return self.reset_surface(
                    payload
                        .get("workspaceKey")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned),
                );
            }
            "open_panel" => {
                let kind = payload
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("session")
                    .to_owned();
                self.ensure_provider(state, &kind);
                let workspace = payload
                    .get("workspaceKey")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let resource_key = payload
                    .get("resourceKey")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let slot = state
                    .registry()
                    .provider(&kind)
                    .map(|provider| provider.descriptor().slot)
                    .unwrap_or(morino_ui_surface::plugin::SurfaceSlot::Tiling);
                let placement = payload
                    .get("targetLeafId")
                    .and_then(|v| v.as_str())
                    .and_then(parse_leaf)
                    .map(morino_ui_surface::plugin::PlacementHint::Leaf)
                    .unwrap_or(morino_ui_surface::plugin::PlacementHint::ActivePane);
                let existing = resource_key.as_deref().and_then(|requested| {
                    let view = self.view_state.borrow();
                    view.panels
                        .iter()
                        .find(|(_, panel)| panel.kind == kind && panel.resource_key == requested)
                        .map(|(resource, panel)| (resource.clone(), panel.id.clone()))
                });
                if let Some((resource, id)) = existing {
                    if state.focus_resource(&resource).is_ok() {
                        self.view_state.borrow_mut().last_panel_id = Some(id);
                    } else {
                        ok = false;
                    }
                } else {
                    let (resource, id) = self.next_panel(state, kind, resource_key, workspace);
                    if state.open_panel(slot, resource.clone(), placement).is_err() {
                        let mut view = self.view_state.borrow_mut();
                        view.panels.remove(&resource);
                        view.order.retain(|r| r != &resource);
                        ok = false;
                    } else {
                        let mut view = self.view_state.borrow_mut();
                        view.last_panel_id = Some(id);
                    }
                }
            }
            "open_stage_panel" => {
                let kind = payload
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("session")
                    .to_owned();
                self.ensure_provider(state, &kind);
                let workspace = payload
                    .get("workspaceKey")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let resource_key = payload
                    .get("resourceKey")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let slot = state
                    .registry()
                    .provider(&kind)
                    .map(|provider| provider.descriptor().slot)
                    .unwrap_or(morino_ui_surface::plugin::SurfaceSlot::Tiling);
                let active_empty = {
                    let stage = state.stage(state.active_stage());
                    stage.is_some_and(|stage| {
                        stage.panes.len() == 1
                            && stage
                                .panes
                                .get(&stage.active_leaf)
                                .is_some_and(|pane| pane.items.is_empty())
                    })
                };
                let placement = if active_empty {
                    morino_ui_surface::plugin::PlacementHint::ActivePane
                } else {
                    morino_ui_surface::plugin::PlacementHint::NewStage
                };
                let (resource, id) = self.next_panel(state, kind, resource_key, workspace);
                if state.open_panel(slot, resource.clone(), placement).is_err() {
                    let mut view = self.view_state.borrow_mut();
                    view.panels.remove(&resource);
                    view.order.retain(|r| r != &resource);
                    ok = false;
                } else {
                    let mut view = self.view_state.borrow_mut();
                    view.last_panel_id = Some(id);
                }
            }
            "open_or_focus_panel" => {
                let kind = payload
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("session")
                    .to_owned();
                self.ensure_provider(state, &kind);
                let existing = {
                    let view = self.view_state.borrow();
                    view.panels
                        .values()
                        .find(|panel| panel.kind == kind)
                        .map(|panel| panel.id.clone())
                };
                if let Some(id) = existing {
                    if let Some(resource) = self.resolve_panel(&id) {
                        if state.focus_resource(&resource).is_ok() {
                            self.view_state.borrow_mut().last_panel_id = Some(id);
                        } else {
                            ok = false;
                        }
                    } else {
                        ok = false;
                    }
                } else {
                    let workspace = payload
                        .get("workspaceKey")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned);
                    let resource_key = payload
                        .get("resourceKey")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned);
                    let slot = state
                        .registry()
                        .provider(&kind)
                        .map(|provider| provider.descriptor().slot)
                        .unwrap_or(morino_ui_surface::plugin::SurfaceSlot::Tiling);
                    let (resource, id) = self.next_panel(state, kind, resource_key, workspace);
                    if state
                        .open_panel(
                            slot,
                            resource.clone(),
                            morino_ui_surface::plugin::PlacementHint::ActivePane,
                        )
                        .is_err()
                    {
                        let mut view = self.view_state.borrow_mut();
                        view.panels.remove(&resource);
                        view.order.retain(|r| r != &resource);
                        ok = false;
                    } else {
                        self.view_state.borrow_mut().last_panel_id = Some(id);
                    }
                }
            }
            "activate_panel" => {
                if let Some(resource) = payload
                    .get("panelId")
                    .and_then(|v| v.as_str())
                    .and_then(|id| self.resolve_panel(id))
                {
                    ok = state.focus_resource(&resource).is_ok();
                } else {
                    ok = false;
                }
            }
            "focus_leaf" => {
                if let Some(leaf) = payload
                    .get("leafId")
                    .and_then(|v| v.as_str())
                    .and_then(parse_leaf)
                {
                    ok = state.focus_leaf(leaf).is_ok();
                } else {
                    ok = false;
                }
            }
            "split_empty_leaf" => {
                let leaf = payload
                    .get("leafId")
                    .and_then(|v| v.as_str())
                    .and_then(parse_leaf);
                let axis = if payload.get("axis").and_then(|v| v.as_str()) == Some("vertical") {
                    morino_ui_surface::frame::SplitAxis::Vertical
                } else {
                    morino_ui_surface::frame::SplitAxis::Horizontal
                };
                ok = leaf.is_some_and(|leaf| state.split_leaf(leaf, axis).is_ok());
            }
            "split_leaf" => {
                let leaf = payload
                    .get("leafId")
                    .and_then(|v| v.as_str())
                    .and_then(parse_leaf);
                let axis = if payload.get("axis").and_then(|v| v.as_str()) == Some("vertical") {
                    morino_ui_surface::frame::SplitAxis::Vertical
                } else {
                    morino_ui_surface::frame::SplitAxis::Horizontal
                };
                let first = payload.get("placement").and_then(|v| v.as_str()) == Some("first");
                let ratio = payload.get("ratio").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32;
                let kind = payload.get("kind").and_then(|v| v.as_str());
                if let Some(leaf) = leaf
                    && let Ok(new_leaf) = state.split_leaf_at(leaf, axis, first, ratio)
                {
                    if let Some(kind) = kind {
                        self.ensure_provider(state, kind);
                        let workspace = payload
                            .get("workspaceKey")
                            .and_then(|v| v.as_str())
                            .map(str::to_owned);
                        let resource_key = payload
                            .get("resourceKey")
                            .and_then(|v| v.as_str())
                            .map(str::to_owned);
                        let (resource, id) =
                            self.next_panel(state, kind.to_owned(), resource_key, workspace);
                        if state
                            .open_panel(
                                morino_ui_surface::plugin::SurfaceSlot::Tiling,
                                resource.clone(),
                                morino_ui_surface::plugin::PlacementHint::Leaf(new_leaf),
                            )
                            .is_err()
                        {
                            ok = false;
                        } else {
                            let mut view = self.view_state.borrow_mut();
                            view.last_panel_id = Some(id);
                        }
                    }
                    if ok && payload.get("rebalance").and_then(|v| v.as_bool()) == Some(true) {
                        state.rebalance_splits();
                    }
                } else {
                    ok = false;
                }
            }
            "split_leaf_with_existing_panel" => {
                let leaf = payload
                    .get("targetLeafId")
                    .and_then(|v| v.as_str())
                    .and_then(parse_leaf);
                let panel_id = payload.get("panelId").and_then(|v| v.as_str());
                let axis = if payload.get("axis").and_then(|v| v.as_str()) == Some("vertical") {
                    morino_ui_surface::frame::SplitAxis::Vertical
                } else {
                    morino_ui_surface::frame::SplitAxis::Horizontal
                };
                let first = payload.get("placement").and_then(|v| v.as_str()) == Some("first");
                if let (Some(leaf), Some(resource)) =
                    (leaf, panel_id.and_then(|id| self.resolve_panel(id)))
                {
                    let target_empty = state.pane(leaf).is_some_and(|pane| pane.items.is_empty());
                    if target_empty {
                        ok = state.move_resource_to(&resource, leaf, None).is_ok();
                    } else if let Ok(new_leaf) = state.split_leaf_at(leaf, axis, first, 0.5) {
                        if let Ok(key) = state
                            .focus_resource(&resource)
                            .map(|_| {
                                state
                                    .instance_for_resource(&resource)
                                    .map(|i| i.key.clone())
                            })
                            .and_then(|key| {
                                key.ok_or(morino_ui_surface::frame::FrameError::UnknownPanel(
                                    resource.clone(),
                                ))
                            })
                        {
                            ok = state.move_panel(&key, new_leaf).is_ok();
                            if ok {
                                state.rebalance_splits();
                            }
                        } else {
                            ok = false;
                        }
                    } else {
                        ok = false;
                    }
                } else {
                    ok = false;
                }
            }
            "split_root_with_panel" => {
                let panel_id = payload.get("panelId").and_then(|v| v.as_str());
                let edge = match payload.get("edge").and_then(|v| v.as_str()) {
                    Some("left") => morino_ui_surface::frame::SplitEdge::Left,
                    Some("top") => morino_ui_surface::frame::SplitEdge::Top,
                    Some("bottom") => morino_ui_surface::frame::SplitEdge::Bottom,
                    _ => morino_ui_surface::frame::SplitEdge::Right,
                };
                if let Some(resource) = panel_id.and_then(|id| self.resolve_panel(id)) {
                    let key = state
                        .instance_for_resource(&resource)
                        .map(|i| i.key.clone());
                    if let Some(key) = key {
                        let new_leaf = state.split_root_edge(edge);
                        ok = state.move_panel(&key, new_leaf).is_ok();
                        if ok {
                            state.rebalance_splits();
                        }
                    } else {
                        ok = false;
                    }
                } else {
                    ok = false;
                }
            }
            "move_tab" => {
                let panel_id = payload.get("panelId").and_then(|v| v.as_str());
                let target_leaf = payload
                    .get("targetLeafId")
                    .and_then(|v| v.as_str())
                    .and_then(parse_leaf);
                let index = payload
                    .get("targetIndex")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize);
                if let (Some(resource), Some(leaf)) =
                    (panel_id.and_then(|id| self.resolve_panel(id)), target_leaf)
                {
                    ok = state.move_resource_to(&resource, leaf, index).is_ok();
                } else {
                    ok = false;
                }
            }
            "resize_split" => {
                let index = payload.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let ratio = payload.get("ratio").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32;
                ok = state.set_split_ratio(index, ratio);
            }
            "promote_leaf_items" => {
                if let Some(leaf) = payload
                    .get("leafId")
                    .and_then(|v| v.as_str())
                    .and_then(parse_leaf)
                {
                    state.promote_leaf_items_to_stages(leaf);
                } else {
                    ok = false;
                }
            }
            "collapse_empty_leaf" => {
                if let Some(leaf) = payload
                    .get("leafId")
                    .and_then(|v| v.as_str())
                    .and_then(parse_leaf)
                {
                    ok = state.collapse_leaf(leaf);
                } else {
                    ok = false;
                }
            }
            "finalize_close_panel" | "retire_panel" => {
                let panel_id = payload.get("panelId").and_then(|v| v.as_str());
                let allow_last = payload
                    .get("allowLast")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let count = state.instances().count();
                if !allow_last && action == "finalize_close_panel" && count <= 1 {
                    ok = false;
                } else if let Some(resource) = panel_id.and_then(|id| self.resolve_panel(id)) {
                    let result =
                        state.retire_resources_without_primary(std::slice::from_ref(&resource));
                    if result.is_ok() {
                        let mut view = self.view_state.borrow_mut();
                        view.panels.remove(&resource);
                        view.order.retain(|r| r != &resource);
                        ok = true;
                    } else {
                        ok = false;
                    }
                } else {
                    ok = false;
                }
            }
            "layout_action" => {
                let value = payload
                    .get("action")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                ok = self.apply_layout_action(state, &value);
            }
            "set_active_drawer" => {
                if let Some(id) = payload.get("drawerId").and_then(|v| v.as_str()) {
                    let mapped_id = match id {
                        "morino.files" => "files-drawer",
                        "morino.git" => "git-drawer",
                        other => other,
                    };
                    self.view_state.borrow_mut().active_drawer_id = mapped_id.to_owned();
                    let rust_drawer_id = match id {
                        "files-drawer" => "morino.files",
                        "git-drawer" => "morino.git",
                        other => other,
                    };
                    if let Some(drawer_id) =
                        state.registry().drawer(rust_drawer_id).map(|spec| spec.id)
                    {
                        let resource = ResourceKey::new(drawer_id, "drawer");
                        let was_present = state.instance_for_resource(&resource).is_some();
                        let _ = state.show_drawer(drawer_id);
                        let is_present = state.instance_for_resource(&resource).is_some();
                        if !was_present
                            && is_present
                            && let Some(core) = crate::core::client::ClientCore::current()
                        {
                            core.host_ui
                                .drawer_version
                                .update(|v| *v = v.wrapping_add(1));
                        }
                    }
                }
            }
            "begin_close_drawer" => {
                let had_drawers = state
                    .instances()
                    .any(|instance| instance.slot == SurfaceSlot::RightDrawer);
                let _ = state.begin_close_drawer();
                let has_drawers = state
                    .instances()
                    .any(|instance| instance.slot == SurfaceSlot::RightDrawer);
                if had_drawers
                    && !has_drawers
                    && let Some(core) = crate::core::client::ClientCore::current()
                {
                    core.host_ui
                        .drawer_version
                        .update(|v| *v = v.wrapping_add(1));
                }
            }
            "close_drawer" => {
                let had_drawers = state
                    .instances()
                    .any(|instance| instance.slot == SurfaceSlot::RightDrawer);
                state.close_drawer();
                let has_drawers = state
                    .instances()
                    .any(|instance| instance.slot == SurfaceSlot::RightDrawer);
                if had_drawers
                    && !has_drawers
                    && let Some(core) = crate::core::client::ClientCore::current()
                {
                    core.host_ui
                        .drawer_version
                        .update(|v| *v = v.wrapping_add(1));
                }
            }
            "open_main_page" => {
                let page = payload
                    .get("pageId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("settings")
                    .to_owned();
                self.open_main_page_instance(state, &page);
                self.view_state.borrow_mut().main_page_id = Some(page);
            }
            "close_main_page" => {
                state.close_main_page();
                self.view_state.borrow_mut().main_page_id = None;
            }
            "toggle_main_page" => {
                let page = payload
                    .get("pageId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("settings")
                    .to_owned();
                let opening =
                    self.view_state.borrow().main_page_id.as_deref() != Some(page.as_str());
                if opening {
                    self.open_main_page_instance(state, &page);
                } else {
                    state.close_main_page();
                }
                self.view_state.borrow_mut().main_page_id = if opening { Some(page) } else { None };
            }
            "update_panel_title" => {
                if let (Some(id), Some(title)) = (
                    payload.get("panelId").and_then(|v| v.as_str()),
                    payload.get("title").and_then(|v| v.as_str()),
                ) {
                    let mut view = self.view_state.borrow_mut();
                    if let Some(panel) = view.panels.values_mut().find(|panel| panel.id == id) {
                        panel.title = title.to_owned();
                    }
                }
            }
            "update_panel_dirty" => {
                if let (Some(id), Some(dirty)) = (
                    payload.get("panelId").and_then(|v| v.as_str()),
                    payload.get("dirty").and_then(|v| v.as_bool()),
                ) {
                    let mut view = self.view_state.borrow_mut();
                    if let Some(panel) = view.panels.values_mut().find(|panel| panel.id == id) {
                        panel.dirty = dirty;
                    }
                }
            }
            "apply_frame_snapshot" => {
                ok = self.restore_snapshot_payload(state, payload);
            }
            _ => {
                ok = false;
            }
        }
        drop(frame);
        let mut view = self.view_state.borrow_mut();
        view.revision = view.revision.wrapping_add(1);
        view.ok = ok;
        view.last_panel_id = if matches!(
            action,
            "open_panel" | "open_stage_panel" | "open_or_focus_panel" | "split_leaf"
        ) {
            view.last_panel_id.clone()
        } else {
            None
        };
        drop(view);
        if ok {
            let _ = self.bump_frame_revision();
        }
        self.persist_live_layout();
        self.snapshot()
    }

    fn apply_layout_action(
        &self,
        state: &mut morino_ui_surface::frame::FrameState,
        action: &serde_json::Value,
    ) -> bool {
        use morino_ui_surface::frame::SplitEdge;
        let action_type = action.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let leaf = |key: &str| {
            action
                .get(key)
                .and_then(|v| v.as_str())
                .and_then(parse_leaf)
        };
        let stage = |key: &str| {
            action
                .get(key)
                .and_then(|v| v.as_str())
                .and_then(parse_stage)
        };
        let resource = |key: &str| {
            action
                .get(key)
                .and_then(|v| v.as_str())
                .and_then(|id| self.resolve_panel(id))
        };
        match action_type {
            "ToggleMaximizeLeaf" => leaf("leaf").is_some_and(|leaf| state.toggle_maximize(leaf)),
            "RestoreTucked" => {
                resource("resource").is_some_and(|r| state.restore_tucked(r).is_ok())
            }
            "ActivateStage" => stage("stage").is_some_and(|s| state.activate_stage(s)),
            "FocusStageLeaf" => match (stage("stage"), leaf("leaf")) {
                (Some(s), Some(l)) => state.focus_stage_leaf(s, l).is_ok(),
                _ => false,
            },
            "CombineIntoSplit" => match (resource("source"), resource("target")) {
                (Some(source), Some(target)) => {
                    let edge = match action.get("edge").and_then(|v| v.as_str()) {
                        Some("left") => SplitEdge::Left,
                        Some("top") => SplitEdge::Top,
                        Some("bottom") => SplitEdge::Bottom,
                        _ => SplitEdge::Right,
                    };
                    state.combine_into_split(&source, &target, edge).is_ok()
                }
                _ => false,
            },
            "DetachLeafToStage" => {
                leaf("leaf").is_some_and(|l| state.detach_leaf_to_stage(l).is_ok())
            }
            "DetachLeafToStageNear" => match (leaf("leaf"), stage("targetStage")) {
                (Some(l), Some(s)) => state
                    .detach_leaf_to_stage_near(
                        l,
                        s,
                        action
                            .get("after")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                    )
                    .is_ok(),
                _ => false,
            },
            "ReorderStages" => match (
                stage("stage"),
                action.get("toIndex").and_then(|v| v.as_u64()),
            ) {
                (Some(s), Some(index)) => state.reorder_stages(s, index as usize),
                _ => false,
            },
            "SwapStageLeaves" => match (stage("stage"), leaf("first"), leaf("second")) {
                (Some(s), Some(a), Some(b)) => state.swap_stage_leaves(s, a, b),
                _ => false,
            },
            "ReorderSplitLeaf" => match (stage("stage"), leaf("source"), leaf("target")) {
                (Some(s), Some(a), Some(b)) => state.reorder_split_leaf(
                    s,
                    a,
                    b,
                    action
                        .get("after")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                ),
                _ => false,
            },
            "ResizeSplit" => {
                let index = action.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let ratio = action.get("ratio").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32;
                state.set_split_ratio(index, ratio)
            }
            "ResetSplit" => {
                let index = action.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                state.set_split_ratio(index, 0.5)
            }
            "FlipSplitAxis" => {
                let index = action.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                state.flip_split_axis(index)
            }
            "SwapSplitChildren" => {
                let index = action.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                state.swap_split_children(index)
            }
            "EqualizeSplits" => {
                state.equalize_splits();
                true
            }
            _ => false,
        }
    }
}
