//! Frame-to-snapshot projection, tab presentation sync, and primary hydration.

use morino_ui_kit::style::StatusLight;
use morino_ui_surface::{
    frame::WorkspaceFrame,
    plugin::{ResourceKey, SurfaceSlot},
};
use nsh_core::prelude::untracked;

use super::{
    SurfaceCore,
    types::{
        CoreAddMenuEntry, CoreSurfaceNode, CoreSurfacePanel, CoreSurfaceSnapshot, CoreSurfaceStage,
        CoreTabMenuEntry, SurfaceViewState, leaf_text, stage_text,
    },
};

impl SurfaceCore {
    /// Subscribes the caller's reactive `effect` owner to every frame signal
    /// that can affect projected titles, dirty flags, statuses, inline editors,
    /// tab menus, add menus, primary hydration, or workspace resources.
    pub(crate) fn track_reactive_surface(&self) {
        let Ok(frame) = self.frame.try_borrow() else {
            return;
        };
        let state = frame.state();
        let snap = state.snapshot();
        snap.locale.with(|_| {});
        let _ = snap.connected.get();
        let _ = snap.workspace_id.get();

        let empty = state
            .stages()
            .iter()
            .all(|stage| stage.panes.values().all(|pane| pane.items.is_empty()));
        for provider in state.registry().providers() {
            let _ = provider.workspace_resources();
            if empty
                && provider.descriptor().slot == SurfaceSlot::Tiling
                && provider.descriptor().primary_candidate
            {
                let _ = provider.initial_workspace_resources();
            }
        }
        if let Some(cache) = state
            .services()
            .services
            .service::<morino_ui_surface::plugin::HostAgentsCache>()
        {
            cache.track();
        }
        let _ = state.add_menu_entries();
        for instance in state
            .instances()
            .filter(|instance| !self.is_headless_kind(instance.kind))
        {
            if let Some(presentation) = instance.instance.tab_presentation() {
                let _ = presentation.title.get();
                let _ = presentation.dirty.get();
            }
            if let Some(status) = instance.instance.tab_status() {
                let _ = status.get();
            }
            if let Some(editor) = instance.instance.tab_inline_editor() {
                let _ = editor.active.get();
            }
            for entry in instance.instance.tab_menu_entries() {
                let _ = (entry.disabled)();
            }
        }
    }

    pub(crate) fn sync_panel_presentations(&self) {
        let updates = {
            let frame = self.frame.borrow();
            let state = frame.state();
            state
                .instances()
                .filter(|instance| !self.is_headless_kind(instance.kind))
                .map(|instance| {
                    let presentation = instance.instance.tab_presentation();
                    let title = presentation
                        .as_ref()
                        .map(|presentation| presentation.title.get_untracked())
                        .unwrap_or_default();
                    let dirty = presentation
                        .as_ref()
                        .is_some_and(|presentation| presentation.dirty.get_untracked());
                    let status = instance
                        .instance
                        .tab_status()
                        .map(|status| match status.get_untracked() {
                            StatusLight::Normal => "idle",
                            StatusLight::Running => "running",
                            StatusLight::Done => "done",
                            StatusLight::Error => "error",
                        })
                        .unwrap_or("idle");
                    // Evaluate `tab_inline_editor()` and `tab_menu_entries()`
                    // inside a temporary untracked root on the live pump
                    // runtime so fresh memos never leak and JS never calls
                    // `create_root` inside `onOpenChange`.
                    let locale = state.snapshot().locale;
                    let (owner, (inline_editor_active, tab_menu_entries)) =
                        nsh_core::element::create_root(|| {
                            untracked(|| {
                                let inline_editor_active = instance
                                    .instance
                                    .tab_inline_editor()
                                    .is_some_and(|editor| editor.active.get_untracked().is_some());
                                let tab_menu_entries = instance
                                    .instance
                                    .tab_menu_entries()
                                    .into_iter()
                                    .map(|entry| {
                                        let disabled = (entry.disabled)();
                                        let label = locale
                                            .with_untracked(|i| {
                                                i.try_borrow_mut()
                                                    .ok()
                                                    .map(|mut i| i.render(&entry.label))
                                            })
                                            .unwrap_or_else(|| entry.id.to_owned());
                                        CoreTabMenuEntry {
                                            id: entry.id.to_owned(),
                                            icon: entry.icon.to_owned(),
                                            label,
                                            disabled,
                                        }
                                    })
                                    .collect::<Vec<_>>();
                                (inline_editor_active, tab_menu_entries)
                            })
                        });
                    owner.dispose();
                    (
                        instance.key.resource.clone(),
                        title,
                        dirty,
                        status.to_owned(),
                        inline_editor_active,
                        tab_menu_entries,
                    )
                })
                .collect::<Vec<_>>()
        };
        let add_menu_entries = {
            let frame = self.frame.borrow();
            let state = frame.state();
            let locale = state.snapshot().locale;
            let (owner, entries) = nsh_core::element::create_root(|| {
                untracked(|| {
                    state
                        .add_menu_entries()
                        .into_iter()
                        .map(|(panel_kind, entry)| {
                            let section = match entry.section {
                                morino_ui_surface::plugin::AddMenuSection::Primary => "primary",
                                morino_ui_surface::plugin::AddMenuSection::Profile => "profile",
                                morino_ui_surface::plugin::AddMenuSection::Agent => "agent",
                            };
                            let (icon_kind, icon) = match entry.icon {
                                morino_ui_surface::plugin::AddMenuIcon::Named(name) => {
                                    ("named", name)
                                }
                                morino_ui_surface::plugin::AddMenuIcon::Element(_) => {
                                    ("element", "bot")
                                }
                            };
                            let id = entry.id.into_owned();
                            let label = locale
                                .with_untracked(|i| {
                                    i.try_borrow_mut().ok().map(|mut i| i.render(&entry.label))
                                })
                                .unwrap_or_else(|| id.clone());
                            CoreAddMenuEntry {
                                id,
                                panel_kind: panel_kind.to_owned(),
                                section: section.to_owned(),
                                order: u32::from(entry.order),
                                icon_kind: icon_kind.to_owned(),
                                icon: icon.to_owned(),
                                label,
                                disabled: entry.disabled,
                            }
                        })
                        .collect::<Vec<_>>()
                })
            });
            owner.dispose();
            entries
        };
        let mut changed = false;
        let mut view = self.view_state.borrow_mut();
        if view.add_menu_entries != add_menu_entries {
            view.add_menu_entries = add_menu_entries;
            changed = true;
        }
        for (resource, title, dirty, status, inline_editor_active, tab_menu_entries) in updates {
            let Some(panel) = view.panels.get_mut(&resource) else {
                continue;
            };
            if !title.is_empty() && panel.title != title {
                panel.title = title;
                changed = true;
            }
            if panel.dirty != dirty {
                panel.dirty = dirty;
                changed = true;
            }
            if panel.status != status {
                panel.status = status;
                changed = true;
            }
            if panel.inline_editor_active != inline_editor_active {
                panel.inline_editor_active = inline_editor_active;
                changed = true;
            }
            if panel.tab_menu_entries != tab_menu_entries {
                panel.tab_menu_entries = tab_menu_entries;
                changed = true;
            }
        }
        if changed {
            view.revision = view.revision.wrapping_add(1);
        }
    }

    pub(super) fn hydrate_primary_if_empty(&self) {
        if self.surface_sync_active.get() {
            return;
        }
        let resources = {
            let frame = self.frame.borrow();
            let state = frame.state();
            let empty = state
                .stages()
                .iter()
                .all(|stage| stage.panes.values().all(|pane| pane.items.is_empty()));
            if !empty {
                return;
            }
            state
                .registry()
                .descriptors()
                .find(|descriptor| {
                    descriptor.slot == SurfaceSlot::Tiling && descriptor.primary_candidate
                })
                .map(|descriptor| descriptor.kind)
                .and_then(|kind| state.registry().provider(kind))
                .map(|provider| provider.initial_workspace_resources())
                .unwrap_or_default()
        };
        if resources.is_empty() {
            return;
        }
        let changed = {
            let mut frame = self.frame.borrow_mut();
            let state = frame.state_mut();
            let still_empty = state
                .stages()
                .iter()
                .all(|stage| stage.panes.values().all(|pane| pane.items.is_empty()));
            if !still_empty {
                false
            } else {
                let first = resources[0].clone();
                let mut ok = state.reset_surface(first.clone()).is_ok();
                for resource in resources.into_iter().skip(1) {
                    ok &= state
                        .open_panel(
                            SurfaceSlot::Tiling,
                            resource,
                            morino_ui_surface::plugin::PlacementHint::NewStage,
                        )
                        .is_ok();
                }
                if ok && state.instances().count() > 1 {
                    let _ = state.focus_resource(&first);
                }
                ok
            }
        };
        if changed {
            self.bump_revision();
            self.persist_live_layout();
        }
    }

    pub(super) fn sync_view_from_frame(&self, frame: &WorkspaceFrame) {
        let state = frame.state();
        let mut view = self.view_state.borrow_mut();
        for instance in state.instances() {
            if matches!(
                instance.slot,
                SurfaceSlot::MainPage | SurfaceSlot::RightDrawer
            ) {
                continue;
            }
            let resource = instance.key.resource.clone();
            let is_native = !self.is_headless_kind(instance.kind);
            if let Some(panel) = view.panels.get_mut(&resource) {
                panel.native_chrome = is_native;
                continue;
            }
            let descriptor = state.registry().descriptor(instance.kind);
            let id = format!("{}-{}", instance.kind, view.next_seq);
            view.next_seq += 1;
            let title = descriptor
                .as_ref()
                .and_then(|d| d.label)
                .map(|id| id.key().to_owned())
                .unwrap_or_else(|| instance.kind.to_owned());
            let mount_mode = descriptor
                .as_ref()
                .map(|d| {
                    if d.mount_mode == morino_ui_surface::plugin::MountMode::RetainedLayer {
                        "retained".to_owned()
                    } else {
                        "inline".to_owned()
                    }
                })
                .unwrap_or_else(|| "inline".to_owned());
            let icon = descriptor
                .as_ref()
                .and_then(|d| d.icon)
                .unwrap_or("")
                .to_owned();
            let active_workspace = view.active_workspace.clone();
            view.order.push(resource.clone());
            view.panels.insert(
                resource,
                CoreSurfacePanel {
                    id,
                    kind: instance.kind.to_owned(),
                    resource_key: instance.key.resource.to_string(),
                    title,
                    icon,
                    workspace_key: active_workspace,
                    mount_mode,
                    dirty: false,
                    status: "idle".to_owned(),
                    native_chrome: is_native,
                    inline_editor_active: false,
                    tab_menu_entries: Vec::new(),
                },
            );
        }
        let active_workspace = view.active_workspace.clone();
        for panel in view.panels.values_mut() {
            panel.workspace_key = active_workspace.clone();
        }
        let live: std::collections::HashSet<ResourceKey> = state
            .instances()
            .filter(|i| !matches!(i.slot, SurfaceSlot::MainPage | SurfaceSlot::RightDrawer))
            .map(|i| i.key.resource.clone())
            .collect();
        view.panels.retain(|resource, _| live.contains(resource));
        view.order.retain(|resource| live.contains(resource));
    }

    fn node_view(
        &self,
        node: &morino_ui_surface::frame::TilingNode,
        panes: &std::collections::BTreeMap<u64, morino_ui_surface::frame::PaneState>,
        view: &SurfaceViewState,
        split_seq: &mut u64,
    ) -> CoreSurfaceNode {
        match node {
            morino_ui_surface::frame::TilingNode::Leaf(leaf) => {
                let pane = panes.get(leaf);
                let tab_ids = pane
                    .map(|p| {
                        p.items
                            .iter()
                            .filter_map(|resource| view.panels.get(resource).map(|p| p.id.clone()))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let active_tab_id = pane
                    .and_then(|p| p.selected.as_ref())
                    .and_then(|resource| view.panels.get(resource).map(|p| p.id.clone()))
                    .or_else(|| tab_ids.first().cloned());
                CoreSurfaceNode {
                    kind: "leaf".to_owned(),
                    id: leaf_text(*leaf),
                    axis: None,
                    ratio: None,
                    tab_ids,
                    active_tab_id,
                    first: Vec::new(),
                    second: Vec::new(),
                }
            }
            morino_ui_surface::frame::TilingNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let index = *split_seq;
                *split_seq += 1;
                CoreSurfaceNode {
                    kind: "split".to_owned(),
                    id: format!("split-{index}"),
                    axis: Some(
                        match axis {
                            morino_ui_surface::frame::SplitAxis::Horizontal => "horizontal",
                            morino_ui_surface::frame::SplitAxis::Vertical => "vertical",
                        }
                        .to_owned(),
                    ),
                    ratio: Some((f64::from(*ratio) * 1_000_000.0).round() / 1_000_000.0),
                    tab_ids: Vec::new(),
                    active_tab_id: None,
                    first: vec![self.node_view(first, panes, view, split_seq)],
                    second: vec![self.node_view(second, panes, view, split_seq)],
                }
            }
        }
    }

    pub(crate) fn snapshot(&self) -> CoreSurfaceSnapshot {
        let frame = self.frame.borrow();
        let state = frame.state();
        self.sync_view_from_frame(&frame);
        let view = self.view_state.borrow();
        let mut split_seq = 2u64;
        let stages = state
            .stages()
            .iter()
            .map(|stage| {
                let root = self.node_view(&stage.tiling, &stage.panes, &view, &mut split_seq);
                CoreSurfaceStage {
                    id: stage_text(stage.id),
                    root,
                    active_leaf_id: leaf_text(stage.active_leaf),
                    maximized_leaf_id: stage.maximized_leaf.map(leaf_text),
                }
            })
            .collect::<Vec<_>>();
        let panels = view
            .order
            .iter()
            .filter_map(|resource| view.panels.get(resource).cloned())
            .collect::<Vec<_>>();
        let active_stage = state.active_stage();
        let maximized = state
            .stage(active_stage)
            .and_then(|stage| stage.maximized_leaf)
            .map(leaf_text);
        CoreSurfaceSnapshot {
            revision: view.revision,
            ok: view.ok,
            stages,
            active_stage_id: stage_text(active_stage),
            panels,
            focused_leaf_id: leaf_text(state.active_leaf()),
            active_drawer_id: view.active_drawer_id.clone(),
            active_workspace_key: view.active_workspace.clone(),
            main_page_id: view.main_page_id.clone(),
            maximized_leaf_id: maximized,
            last_panel_id: view.last_panel_id.clone(),
            close: self.close_snapshot(state, &view),
            add_menu_entries: view.add_menu_entries.clone(),
        }
    }

    pub(super) fn next_panel(
        &self,
        state: &morino_ui_surface::frame::FrameState,
        kind: String,
        key: Option<String>,
        workspace: Option<String>,
    ) -> (ResourceKey, String) {
        let provider = state.registry().provider(&kind);
        let title = provider
            .as_ref()
            .and_then(|provider| provider.descriptor().label)
            .map(|id| id.key().to_owned())
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| kind.clone());
        let icon = provider
            .as_ref()
            .and_then(|provider| provider.descriptor().icon)
            .unwrap_or("")
            .to_owned();
        let mount_mode = provider
            .as_ref()
            .map(|provider| {
                if provider.descriptor().mount_mode
                    == morino_ui_surface::plugin::MountMode::RetainedLayer
                {
                    "retained".to_owned()
                } else {
                    "inline".to_owned()
                }
            })
            .unwrap_or_else(|| "inline".to_owned());
        let mut view = self.view_state.borrow_mut();
        let seq = view.next_seq;
        view.next_seq += 1;
        let display_key = key.unwrap_or_else(|| format!("{kind}:{seq}"));
        let id = format!("{kind}-{seq}");
        let resource = ResourceKey::new(
            super::intern_panel_kind(state, &kind),
            display_key
                .split_once(':')
                .map(|(_, key)| key.to_owned())
                .unwrap_or_else(|| display_key.clone()),
        );
        let workspace_key = workspace.or_else(|| view.active_workspace.clone());
        view.panels.insert(
            resource.clone(),
            CoreSurfacePanel {
                id: id.clone(),
                kind: kind.clone(),
                resource_key: display_key,
                title,
                icon,
                workspace_key,
                mount_mode,
                dirty: false,
                status: "idle".to_owned(),
                native_chrome: provider.is_some() && !self.is_headless_kind(&kind),
                inline_editor_active: false,
                tab_menu_entries: Vec::new(),
            },
        );
        view.order.push(resource.clone());
        view.last_panel_id = Some(id.clone());
        (resource, id)
    }
}
