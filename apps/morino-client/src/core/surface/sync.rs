//! Thin, plugin-agnostic reactive adapter connecting
//! `morino_ui_workspace::surface_sync` and `PluginRegistry` synced-tab hooks
//! to `SurfaceCore`.

use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use morino_api::WorkspaceKey;
use morino_domain::workspace::{
    ClientFormFactor, DesktopLayoutSnapshot, DesktopPaneSnapshot, DesktopSplitAxis,
    DesktopStageSnapshot, DesktopTilingNode, DrawerLayoutSnapshot, FormFactorWorkspaceLayout,
    MobileLayoutSnapshot, SyncedTabKey, SyncedTabRecord, WorkspaceTabsState,
};
use morino_ui_surface::{
    frame::{
        DrawerSnapshot, FrameLayoutDocument, FrameState, PaneSnapshot, PersistedResource,
        SCHEMA_VERSION, SplitAxis, StageSnapshot, TilingSnapshot,
    },
    plugin::{PlacementHint, PluginRegistry, ResourceKey, SurfaceSlot},
};
use morino_ui_workspace::surface_sync::{
    LAYOUT_SAVE_DEBOUNCE, WorkspaceSurfaceSyncTracker, decide_focus_alignment,
    normalize_layout_for_compare, save_layout_mutation,
};
use nsh_core::prelude::*;

use super::SurfaceCore;
use crate::{core::client::ClientLink, ipc::surface::client_form_factor};

fn tiling_to_desktop(node: &TilingSnapshot) -> DesktopTilingNode {
    match node {
        TilingSnapshot::Leaf { leaf_id } => DesktopTilingNode::Leaf { leaf_id: *leaf_id },
        TilingSnapshot::Split {
            axis,
            ratio,
            first,
            second,
        } => DesktopTilingNode::Split {
            axis: match axis {
                SplitAxis::Horizontal => DesktopSplitAxis::Horizontal,
                SplitAxis::Vertical => DesktopSplitAxis::Vertical,
            },
            ratio: *ratio,
            first: Box::new(tiling_to_desktop(first)),
            second: Box::new(tiling_to_desktop(second)),
        },
    }
}

fn desktop_to_tiling(node: &DesktopTilingNode) -> TilingSnapshot {
    match node {
        DesktopTilingNode::Leaf { leaf_id } => TilingSnapshot::Leaf { leaf_id: *leaf_id },
        DesktopTilingNode::Split {
            axis,
            ratio,
            first,
            second,
        } => TilingSnapshot::Split {
            axis: match axis {
                DesktopSplitAxis::Horizontal => SplitAxis::Horizontal,
                DesktopSplitAxis::Vertical => SplitAxis::Vertical,
            },
            ratio: *ratio,
            first: Box::new(desktop_to_tiling(first)),
            second: Box::new(desktop_to_tiling(second)),
        },
    }
}

fn collect_desktop_leaves(node: &TilingSnapshot, out: &mut Vec<u64>) {
    match node {
        TilingSnapshot::Leaf { leaf_id } => out.push(*leaf_id),
        TilingSnapshot::Split { first, second, .. } => {
            collect_desktop_leaves(first, out);
            collect_desktop_leaves(second, out);
        }
    }
}

fn prune_tiling_empty_leaves(
    node: &TilingSnapshot,
    keep: &BTreeSet<u64>,
) -> Option<TilingSnapshot> {
    match node {
        TilingSnapshot::Leaf { leaf_id } => keep.contains(leaf_id).then_some(node.clone()),
        TilingSnapshot::Split {
            axis,
            ratio,
            first,
            second,
        } => match (
            prune_tiling_empty_leaves(first, keep),
            prune_tiling_empty_leaves(second, keep),
        ) {
            (Some(first), Some(second)) => Some(TilingSnapshot::Split {
                axis: *axis,
                ratio: *ratio,
                first: Box::new(first),
                second: Box::new(second),
            }),
            (Some(only), None) | (None, Some(only)) => Some(only),
            (None, None) => None,
        },
    }
}

pub(super) fn capture_form_factor_layout(
    registry: &PluginRegistry,
    workspace: &WorkspaceKey,
    doc: &FrameLayoutDocument,
    form_factor: ClientFormFactor,
    revision: u64,
) -> FormFactorWorkspaceLayout {
    let drawer = DrawerLayoutSnapshot {
        active_id: doc.drawer.active_id.clone(),
        visible: match form_factor {
            ClientFormFactor::Desktop => doc.drawer.visible,
            ClientFormFactor::Mobile => false,
        },
        width: doc.drawer.width,
    };
    match form_factor {
        ClientFormFactor::Desktop => {
            let stages = doc
                .stages
                .iter()
                .map(|stage| {
                    let panes = stage
                        .panes
                        .iter()
                        .map(|pane| DesktopPaneSnapshot {
                            leaf_id: pane.leaf_id,
                            items: pane
                                .items
                                .iter()
                                .filter_map(|item| {
                                    let kind = registry.static_kind(&item.kind)?;
                                    registry
                                        .synced_tab_for_resource(workspace, &item.to_resource(kind))
                                })
                                .collect(),
                            selected: pane.selected.as_ref().and_then(|item| {
                                let kind = registry.static_kind(&item.kind)?;
                                registry.synced_tab_for_resource(workspace, &item.to_resource(kind))
                            }),
                        })
                        .collect();
                    DesktopStageSnapshot {
                        stage_id: stage.stage_id,
                        tiling: tiling_to_desktop(&stage.tiling),
                        panes,
                        active_leaf: stage.active_leaf,
                        maximized_leaf: stage.maximized_leaf,
                    }
                })
                .collect();
            FormFactorWorkspaceLayout::Desktop(DesktopLayoutSnapshot {
                stages,
                active_stage: doc.active_stage,
                drawer,
                revision,
            })
        }
        ClientFormFactor::Mobile => {
            let mut tab_order = Vec::new();
            let mut seen = BTreeSet::new();
            for stage in &doc.stages {
                for pane in &stage.panes {
                    for item in &pane.items {
                        let Some(kind) = registry.static_kind(&item.kind) else {
                            continue;
                        };
                        let Some(key) =
                            registry.synced_tab_for_resource(workspace, &item.to_resource(kind))
                        else {
                            continue;
                        };
                        if seen.insert(key.clone()) {
                            tab_order.push(key);
                        }
                    }
                }
            }
            FormFactorWorkspaceLayout::Mobile(MobileLayoutSnapshot {
                tab_order,
                drawer,
                revision,
            })
        }
    }
}

fn persisted_label_for_record(
    registry: &PluginRegistry,
    workspace: &WorkspaceKey,
    record: &SyncedTabRecord,
    existing_labels: &HashMap<ResourceKey, String>,
) -> Option<String> {
    let resource = registry.resource_for_synced_tab(workspace, &record.key)?;
    registry.synced_tab_persisted_label(
        workspace,
        record,
        existing_labels.get(&resource).map(String::as_str),
    )
}

fn persisted_resource_for_record(
    registry: &PluginRegistry,
    workspace: &WorkspaceKey,
    record: &SyncedTabRecord,
    existing_labels: &HashMap<ResourceKey, String>,
) -> Option<PersistedResource> {
    let resource = registry.resource_for_synced_tab(workspace, &record.key)?;
    let label = registry.synced_tab_persisted_label(
        workspace,
        record,
        existing_labels.get(&resource).map(String::as_str),
    );
    Some(PersistedResource {
        kind: resource.kind.to_owned(),
        key: resource.key,
        label,
    })
}

fn collect_existing_labels(
    registry: &PluginRegistry,
    doc: &FrameLayoutDocument,
) -> HashMap<ResourceKey, String> {
    let mut map = HashMap::new();
    for stage in &doc.stages {
        for pane in &stage.panes {
            for item in &pane.items {
                if let (Some(kind), Some(label)) = (registry.static_kind(&item.kind), &item.label) {
                    map.insert(item.to_resource(kind), label.clone());
                }
            }
        }
    }
    map
}

fn empty_stage(stage_id: u64, leaf_id: u64) -> StageSnapshot {
    let tiling = TilingSnapshot::Leaf { leaf_id };
    let pane = PaneSnapshot {
        leaf_id,
        items: Vec::new(),
        selected: None,
    };
    StageSnapshot {
        stage_id,
        tiling,
        panes: vec![pane],
        active_leaf: Some(leaf_id),
        maximized_leaf: None,
    }
}

fn finalize_document(
    workspace: &WorkspaceKey,
    stages: Vec<StageSnapshot>,
    active_stage: Option<u64>,
    drawer: DrawerSnapshot,
) -> FrameLayoutDocument {
    let stages = if stages.is_empty() {
        vec![empty_stage(0, 0)]
    } else {
        stages
    };
    let active_stage = active_stage
        .filter(|id| stages.iter().any(|stage| stage.stage_id == *id))
        .unwrap_or(stages[0].stage_id);
    let primary = stages
        .iter()
        .find(|stage| stage.stage_id == active_stage)
        .unwrap_or(&stages[0]);
    FrameLayoutDocument {
        schema_version: SCHEMA_VERSION,
        workspace_scope: serde_json::to_string(workspace).ok(),
        tiling: primary.tiling.clone(),
        panes: primary.panes.clone(),
        active_leaf: primary.active_leaf,
        drawer,
        maximized_leaf: primary.maximized_leaf,
        stages,
        active_stage: Some(active_stage),
    }
}

/// Build a schema-V2 `FrameLayoutDocument` containing ONLY tabs present in
/// `ws_tabs.tabs` (never resurrecting closed tabs), honoring a matching
/// form-factor layout snapshot when provided and applying `target_focus`.
pub(super) fn build_frame_layout_from_sync(
    registry: &PluginRegistry,
    workspace: &WorkspaceKey,
    ws_tabs: &WorkspaceTabsState,
    remote_layout: Option<&FormFactorWorkspaceLayout>,
    local_doc: &FrameLayoutDocument,
    target_focus: Option<&SyncedTabKey>,
) -> FrameLayoutDocument {
    let existing_labels = collect_existing_labels(registry, local_doc);
    let records_by_key: HashMap<&SyncedTabKey, &SyncedTabRecord> = ws_tabs
        .tabs
        .iter()
        .map(|record| (&record.key, record))
        .collect();
    let mut ordered_records: Vec<&SyncedTabRecord> = ws_tabs.tabs.iter().collect();
    ordered_records.sort_by_key(|record| (record.opened_seq, &record.key));

    let drawer_from = |d: &DrawerLayoutSnapshot| DrawerSnapshot {
        active_id: d.active_id.clone(),
        visible: d.visible,
        width: d.width,
    };

    let (mut stages, mut active_stage, drawer) = match remote_layout {
        Some(FormFactorWorkspaceLayout::Desktop(desktop)) => {
            let mut placed = BTreeSet::new();
            let mut used_leaves = BTreeSet::new();
            let mut used_stages = BTreeSet::new();
            let mut next_stage_id = desktop
                .stages
                .iter()
                .map(|stage| stage.stage_id)
                .max()
                .map_or(0, |id| id.saturating_add(1));
            let mut next_leaf_id = 0_u64;
            let mut built_stages = Vec::new();
            for stage in &desktop.stages {
                if !used_stages.insert(stage.stage_id) {
                    continue;
                }
                let raw_tiling = desktop_to_tiling(&stage.tiling);
                let mut stage_leaves = Vec::new();
                collect_desktop_leaves(&raw_tiling, &mut stage_leaves);
                if stage_leaves.is_empty()
                    || stage_leaves.iter().any(|leaf| used_leaves.contains(leaf))
                {
                    continue;
                }
                let mut keep_leaves = BTreeSet::new();
                let mut built_panes = Vec::new();
                for leaf_id in &stage_leaves {
                    let items: Vec<_> = stage
                        .panes
                        .iter()
                        .find(|pane| pane.leaf_id == *leaf_id)
                        .map(|pane| {
                            pane.items
                                .iter()
                                .filter_map(|key| {
                                    let record = records_by_key.get(key)?;
                                    let item = persisted_resource_for_record(
                                        registry,
                                        workspace,
                                        record,
                                        &existing_labels,
                                    )?;
                                    if !placed.insert((*key).clone()) {
                                        return None;
                                    }
                                    Some(item)
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    if items.is_empty() {
                        continue;
                    }
                    let selected = stage
                        .panes
                        .iter()
                        .find(|pane| pane.leaf_id == *leaf_id)
                        .and_then(|pane| pane.selected.as_ref())
                        .and_then(|key| {
                            let res = registry.resource_for_synced_tab(workspace, key)?;
                            items
                                .iter()
                                .find(|item| item.kind == res.kind && item.key == res.key)
                                .cloned()
                        })
                        .or_else(|| items.first().cloned());
                    keep_leaves.insert(*leaf_id);
                    used_leaves.insert(*leaf_id);
                    next_leaf_id = next_leaf_id.max(leaf_id.saturating_add(1));
                    built_panes.push(PaneSnapshot {
                        leaf_id: *leaf_id,
                        items,
                        selected,
                    });
                }
                let Some(pruned_tiling) = prune_tiling_empty_leaves(&raw_tiling, &keep_leaves)
                else {
                    continue;
                };
                let active_leaf = stage
                    .active_leaf
                    .filter(|leaf| keep_leaves.contains(leaf))
                    .or_else(|| built_panes.first().map(|pane| pane.leaf_id));
                let maximized_leaf = stage
                    .maximized_leaf
                    .filter(|leaf| keep_leaves.contains(leaf) && keep_leaves.len() > 1);
                built_stages.push(StageSnapshot {
                    stage_id: stage.stage_id,
                    tiling: pruned_tiling,
                    panes: built_panes,
                    active_leaf,
                    maximized_leaf,
                });
            }
            for record in &ordered_records {
                if placed.contains(&record.key) {
                    continue;
                }
                let Some(item) =
                    persisted_resource_for_record(registry, workspace, record, &existing_labels)
                else {
                    continue;
                };
                while used_leaves.contains(&next_leaf_id) {
                    next_leaf_id = next_leaf_id.saturating_add(1);
                }
                while used_stages.contains(&next_stage_id) {
                    next_stage_id = next_stage_id.saturating_add(1);
                }
                used_leaves.insert(next_leaf_id);
                used_stages.insert(next_stage_id);
                built_stages.push(StageSnapshot {
                    stage_id: next_stage_id,
                    tiling: TilingSnapshot::Leaf {
                        leaf_id: next_leaf_id,
                    },
                    panes: vec![PaneSnapshot {
                        leaf_id: next_leaf_id,
                        selected: Some(item.clone()),
                        items: vec![item],
                    }],
                    active_leaf: Some(next_leaf_id),
                    maximized_leaf: None,
                });
                next_leaf_id = next_leaf_id.saturating_add(1);
                next_stage_id = next_stage_id.saturating_add(1);
            }
            (
                built_stages,
                desktop.active_stage,
                drawer_from(&desktop.drawer),
            )
        }
        Some(FormFactorWorkspaceLayout::Mobile(mobile)) => {
            let mut placed = BTreeSet::new();
            let mut items = Vec::new();
            for key in &mobile.tab_order {
                if let Some(record) = records_by_key.get(key)
                    && let Some(item) =
                        persisted_resource_for_record(registry, workspace, record, &existing_labels)
                    && placed.insert(key.clone())
                {
                    items.push(item);
                }
            }
            for record in &ordered_records {
                if !placed.contains(&record.key)
                    && let Some(item) =
                        persisted_resource_for_record(registry, workspace, record, &existing_labels)
                {
                    placed.insert(record.key.clone());
                    items.push(item);
                }
            }
            let stages = items
                .into_iter()
                .enumerate()
                .map(|(index, item)| {
                    let id = index as u64;
                    StageSnapshot {
                        stage_id: id,
                        tiling: TilingSnapshot::Leaf { leaf_id: id },
                        panes: vec![PaneSnapshot {
                            leaf_id: id,
                            selected: Some(item.clone()),
                            items: vec![item],
                        }],
                        active_leaf: Some(id),
                        maximized_leaf: None,
                    }
                })
                .collect();
            (
                stages,
                Some(0),
                DrawerSnapshot {
                    visible: false,
                    ..drawer_from(&mobile.drawer)
                },
            )
        }
        None => {
            let local_as_desktop = capture_form_factor_layout(
                registry,
                workspace,
                local_doc,
                ClientFormFactor::Desktop,
                0,
            );
            return build_frame_layout_from_sync(
                registry,
                workspace,
                ws_tabs,
                Some(&local_as_desktop),
                local_doc,
                target_focus,
            );
        }
    };

    if let Some(focus_key) = target_focus
        && let Some(focus_res) = registry.resource_for_synced_tab(workspace, focus_key)
    {
        'outer: for stage in &mut stages {
            for pane in &mut stage.panes {
                if let Some(item) = pane
                    .items
                    .iter()
                    .find(|item| item.kind == focus_res.kind && item.key == focus_res.key)
                    .cloned()
                {
                    pane.selected = Some(item);
                    stage.active_leaf = Some(pane.leaf_id);
                    if stage
                        .maximized_leaf
                        .is_some_and(|leaf| leaf != pane.leaf_id)
                    {
                        stage.maximized_leaf = None;
                    }
                    active_stage = Some(stage.stage_id);
                    break 'outer;
                }
            }
        }
    }

    finalize_document(workspace, stages, active_stage, drawer)
}

fn current_synced_tabs(
    registry: &PluginRegistry,
    workspace: &WorkspaceKey,
    doc: &FrameLayoutDocument,
) -> BTreeSet<SyncedTabKey> {
    let mut tabs = BTreeSet::new();
    for stage in &doc.stages {
        for pane in &stage.panes {
            for item in &pane.items {
                if let Some(kind) = registry.static_kind(&item.kind)
                    && let Some(key) =
                        registry.synced_tab_for_resource(workspace, &item.to_resource(kind))
                {
                    tabs.insert(key);
                }
            }
        }
    }
    tabs
}

fn current_synced_focus(workspace: &WorkspaceKey, surface: &SurfaceCore) -> Option<SyncedTabKey> {
    let frame = surface.frame.borrow();
    let state = frame.state();
    let res = state.active_tiling_resource()?;
    state.registry().synced_tab_for_resource(workspace, &res)
}

fn placement_for_missing(state: &FrameState) -> PlacementHint {
    let active_empty = state.stage(state.active_stage()).is_some_and(|stage| {
        stage.panes.len() == 1
            && stage
                .panes
                .get(&stage.active_leaf)
                .is_some_and(|pane| pane.items.is_empty())
    });
    if active_empty {
        PlacementHint::ActivePane
    } else {
        PlacementHint::NewStage
    }
}

fn open_missing_tabs(
    state: &mut FrameState,
    workspace: &WorkspaceKey,
    ws_tabs: &WorkspaceTabsState,
    existing_labels: &HashMap<ResourceKey, String>,
) {
    let to_open: Vec<(ResourceKey, Option<String>)> = {
        let registry = state.registry();
        let mounted_now: BTreeSet<SyncedTabKey> = state
            .stages()
            .iter()
            .flat_map(|stage| stage.panes.values())
            .flat_map(|pane| pane.items.iter())
            .filter_map(|res| registry.synced_tab_for_resource(workspace, res))
            .collect();
        let mut missing: Vec<&SyncedTabRecord> = ws_tabs
            .tabs
            .iter()
            .filter(|record| !mounted_now.contains(&record.key))
            .collect();
        missing.sort_by_key(|record| (record.opened_seq, &record.key));
        missing
            .into_iter()
            .filter_map(|record| {
                let res = registry.resource_for_synced_tab(workspace, &record.key)?;
                let label =
                    persisted_label_for_record(registry, workspace, record, existing_labels);
                Some((res, label))
            })
            .collect()
    };
    for (res, label) in to_open {
        if let Some(label) = label {
            state.set_persisted_label(res.clone(), label);
        }
        let placement = placement_for_missing(state);
        let _ = state.open_panel(SurfaceSlot::Tiling, res, placement);
    }
}

#[derive(Default)]
struct SyncRuntimeState {
    tracker: WorkspaceSurfaceSyncTracker,
    pending_layout_timer: Option<Spawned<()>>,
}

/// Installs bidirectional `observe.surface` / `surface.mutate.v1` synchronization
/// between `ClientLink` and `SurfaceCore`, running all panel instantiation under
/// the long-lived owner outside reactive effect tracking.
pub(crate) fn install_surface_sync(link: &ClientLink, surface: &Rc<SurfaceCore>) {
    let sync_owner = Owner::current();
    let state = Rc::new(RefCell::new(SyncRuntimeState::default()));
    let services = surface.frame.borrow().state().services().services.clone();

    let cleanup_state = state.clone();
    cleanup(move || {
        let mut guard = cleanup_state.borrow_mut();
        if let Some(timer) = guard.pending_layout_timer.take() {
            timer.cancel();
        }
    });

    // Inbound effect: apply daemon tab metadata and reconcile SurfaceCore.
    let inbound_owner = sync_owner;
    let inbound_model = link.model;
    let inbound_surface = surface.clone();
    let inbound_state = state.clone();
    let inbound_services = services;
    effect(move || {
        let _ = inbound_surface.scope_revision_signal().get();
        let model = inbound_model.get();
        inbound_owner.run(|| {
            untracked(|| {
                let raw_scope = model
                    .selected
                    .as_ref()
                    .and_then(|key| serde_json::to_string(key).ok());
                if inbound_surface.active_layout_scope().as_deref() != raw_scope.as_deref() {
                    return;
                }
                let Some(ws) = raw_scope
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<WorkspaceKey>(raw).ok())
                else {
                    inbound_surface.set_surface_sync_active(false);
                    let mut guard = inbound_state.borrow_mut();
                    guard.tracker.reset_workspace();
                    if let Some(timer) = guard.pending_layout_timer.take() {
                        timer.cancel();
                    }
                    return;
                };

                let sync_supported = model.surface_sync_backends.contains(&ws.backend);
                inbound_surface.set_surface_sync_active(sync_supported);
                let backend_connected = model
                    .daemon_for_backend(&ws.backend)
                    .map_or(model.connected, |daemon| daemon.connected);
                let snap_opt = model.surface_snapshots.get(&ws.backend);
                let snap_revision = snap_opt.map(|snap| snap.revision);

                let should_apply = {
                    let mut guard = inbound_state.borrow_mut();
                    let (should_apply, switched) = guard.tracker.prepare_inbound(
                        &ws,
                        sync_supported,
                        backend_connected,
                        model.revalidate_seq,
                        snap_revision,
                    );
                    if switched && let Some(timer) = guard.pending_layout_timer.take() {
                        timer.cancel();
                    }
                    should_apply
                };
                if !should_apply {
                    return;
                }
                let Some(snap) = snap_opt else {
                    return;
                };
                let empty_ws = WorkspaceTabsState::default();
                let ws_tabs = snap.workspaces.get(&ws.workspace).unwrap_or(&empty_ws);

                let (local_doc, local_captured, existing_labels) = {
                    let frame = inbound_surface.frame.borrow();
                    let registry = frame.state().registry();
                    registry.apply_synced_workspace_tabs(&ws, ws_tabs, &inbound_services);
                    let doc = frame.layout_document();
                    let captured = normalize_layout_for_compare(&capture_form_factor_layout(
                        registry,
                        &ws,
                        &doc,
                        client_form_factor(),
                        0,
                    ));
                    let labels = collect_existing_labels(registry, &doc);
                    (doc, captured, labels)
                };

                let remote_layout = snap.bucket.workspace_layouts.get(&ws.workspace);
                let (remote_layout_changed, needs_focus_sync) = {
                    let guard = inbound_state.borrow();
                    (
                        guard.tracker.should_apply_remote_layout(
                            &ws,
                            client_form_factor(),
                            remote_layout,
                            &local_captured,
                        ),
                        guard.tracker.needs_focus_sync(),
                    )
                };

                let local_active = current_synced_focus(&ws, &inbound_surface);
                let bucket_focus = snap.bucket.workspace_focus.get(&ws.workspace);
                let decision = decide_focus_alignment(
                    needs_focus_sync,
                    local_active.as_ref(),
                    ws_tabs,
                    bucket_focus,
                );
                let live_set: BTreeSet<SyncedTabKey> =
                    ws_tabs.tabs.iter().map(|entry| entry.key.clone()).collect();

                inbound_state.borrow_mut().tracker.begin_remote_apply();
                let applied_rev = inbound_surface.apply_remote_sync(|frame| {
                    if remote_layout_changed {
                        let rebuilt = build_frame_layout_from_sync(
                            frame.state().registry(),
                            &ws,
                            ws_tabs,
                            remote_layout,
                            &local_doc,
                            decision.target.as_ref(),
                        );
                        let _ = frame.restore_layout(&rebuilt);
                        // `accepts_persisted` can reject a brand-new peer session whose
                        // worker snapshot has not arrived yet; ensure it still mounts now.
                        open_missing_tabs(frame.state_mut(), &ws, ws_tabs, &existing_labels);
                        if decision.should_align
                            && let Some(target_key) = &decision.target
                            && let Some(target_res) = frame
                                .state()
                                .registry()
                                .resource_for_synced_tab(&ws, target_key)
                        {
                            let _ = frame.state_mut().focus_resource(&target_res);
                        }
                    } else {
                        let prev_active_res = frame.state().active_tiling_resource();
                        let to_retire: Vec<ResourceKey> = {
                            let registry = frame.state().registry();
                            frame
                                .state()
                                .stages()
                                .iter()
                                .flat_map(|stage| stage.panes.values())
                                .flat_map(|pane| pane.items.iter())
                                .filter(|res| {
                                    registry
                                        .synced_tab_for_resource(&ws, res)
                                        .is_some_and(|key| !live_set.contains(&key))
                                })
                                .cloned()
                                .collect()
                        };
                        if !to_retire.is_empty() {
                            let _ = frame
                                .state_mut()
                                .retire_resources_without_primary(&to_retire);
                        }
                        open_missing_tabs(frame.state_mut(), &ws, ws_tabs, &existing_labels);
                        if decision.should_align {
                            if let Some(target_key) = &decision.target
                                && let Some(target_res) = frame
                                    .state()
                                    .registry()
                                    .resource_for_synced_tab(&ws, target_key)
                            {
                                let _ = frame.state_mut().focus_resource(&target_res);
                            }
                        } else if let Some(prev_res) = prev_active_res
                            && frame
                                .state()
                                .registry()
                                .synced_tab_for_resource(&ws, &prev_res)
                                .is_some_and(|key| live_set.contains(&key))
                        {
                            let _ = frame.state_mut().focus_resource(&prev_res);
                        }
                    }
                    let seq_updates: Vec<(ResourceKey, u64)> = {
                        let registry = frame.state().registry();
                        ws_tabs
                            .tabs
                            .iter()
                            .filter_map(|record| {
                                let res = registry.resource_for_synced_tab(&ws, &record.key)?;
                                Some((res, record.last_active_seq))
                            })
                            .collect()
                    };
                    for (res, seq) in seq_updates {
                        frame.state_mut().set_resource_activity_seq(&res, seq);
                    }
                });

                let (after_tabs, after_layout) = {
                    let frame = inbound_surface.frame.borrow();
                    let registry = frame.state().registry();
                    let doc = frame.layout_document();
                    let tabs = current_synced_tabs(registry, &ws, &doc);
                    let layout = capture_form_factor_layout(
                        registry,
                        &ws,
                        &doc,
                        client_form_factor(),
                        0,
                    );
                    (tabs, layout)
                };
                let after_focus = current_synced_focus(&ws, &inbound_surface);
                inbound_state.borrow_mut().tracker.finish_remote_apply(
                    ws,
                    snap.revision,
                    applied_rev,
                    after_tabs,
                    after_focus,
                    after_layout,
                    remote_layout,
                    decision.should_align,
                );
            });
        });
    });

    // Outbound effect: report user-initiated tab open/close, focus, and debounced layout.
    let Some(connection) = link.connection.clone() else {
        return;
    };
    let outbound_owner = sync_owner;
    let outbound_model = link.model;
    let outbound_surface = surface.clone();
    let outbound_state = state;
    let outbound_conn = connection;
    effect(move || {
        let rev = outbound_surface.frame_revision_signal().get();
        outbound_owner.run(|| {
            untracked(|| {
                let ws_opt = outbound_surface
                    .active_layout_scope()
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<WorkspaceKey>(raw).ok());
                let Some(ws) = ws_opt else {
                    return;
                };
                let supported = outbound_model
                    .with_untracked(|m| m.surface_sync_backends.contains(&ws.backend));
                let (curr_tabs, captured) = {
                    let frame = outbound_surface.frame.borrow();
                    let registry = frame.state().registry();
                    let doc = frame.layout_document();
                    let tabs = current_synced_tabs(registry, &ws, &doc);
                    let layout = capture_form_factor_layout(
                        registry,
                        &ws,
                        &doc,
                        client_form_factor(),
                        0,
                    );
                    (tabs, layout)
                };
                let curr_focus = current_synced_focus(&ws, &outbound_surface);
                let plan = outbound_state.borrow_mut().tracker.plan_outbound(
                    &ws,
                    rev,
                    supported,
                    client_form_factor(),
                    curr_tabs,
                    curr_focus,
                    captured,
                );
                let Some(plan) = plan else {
                    return;
                };
                for mutation in plan.mutations {
                    let _ = outbound_conn.send_surface_mutation(&ws.backend, mutation);
                }
                if let Some(layout) = plan.save_layout {
                    let mut guard = outbound_state.borrow_mut();
                    if let Some(timer) = guard.pending_layout_timer.take() {
                        timer.cancel();
                    }
                    let timer_state = outbound_state.clone();
                    let timer_conn = outbound_conn.clone();
                    let timer_ws = ws;
                    guard.pending_layout_timer =
                        Some(set_timeout(LAYOUT_SAVE_DEBOUNCE, move || {
                            timer_state.borrow_mut().pending_layout_timer = None;
                            let _ = timer_conn.send_surface_mutation(
                                &timer_ws.backend,
                                save_layout_mutation(&timer_ws, client_form_factor(), layout),
                            );
                        }));
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, HashSet},
        sync::Arc,
    };

    use morino_api::{BackendId, SessionKey};
    use morino_domain::{
        SessionId,
        settings::locale::SupportedLocale,
        workspace::{
            BrowserTabId, FormFactorBucket, SyncedTabPayload, SyncedTabRecord,
            SyncedTerminalStatus, WorkspaceFileId, WorkspaceFocusState, WorkspaceId,
        },
    };
    use morino_i18n::I18n;
    use morino_ui_surface::{
        frame::{FrameServices, WorkspaceFrame},
        plugin::{
            HostBridge, HostSnapshot, MountMode, PanelDescriptor, PanelInstance, PanelProvider,
            TabPresentation,
        },
    };
    use morino_ui_workspace::snapshot::Snapshot;
    use morino_wire::{WIRE_SCHEMA_VERSION, ids::WireBackendId, surface::WireSurfaceSnapshot};

    use super::*;
    use crate::core::client::HostUiSignals;

    fn test_ws(name: &str) -> WorkspaceKey {
        WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::parse(name).unwrap(),
        }
    }

    fn record(key: SyncedTabKey, opened_seq: u64, last_active_seq: u64) -> SyncedTabRecord {
        let payload = match &key {
            SyncedTabKey::Session { .. } => SyncedTabPayload::Session,
            SyncedTabKey::Terminal { .. } => SyncedTabPayload::Terminal {
                osc_title: None,
                agent_kind: None,
                status: SyncedTerminalStatus::Running,
            },
            SyncedTabKey::File { file } => SyncedTabPayload::File {
                relative_path: file.as_path().to_string_lossy().into_owned(),
                display_name: "f.rs".into(),
                deleted: false,
            },
            SyncedTabKey::Git => SyncedTabPayload::Git,
            SyncedTabKey::Browser { .. } => SyncedTabPayload::Browser {
                url: "https://example.com".into(),
                page_title: Some("Example".into()),
            },
        };
        SyncedTabRecord {
            key,
            title: "t".into(),
            payload,
            opened_seq,
            last_active_seq,
        }
    }

    struct StubSessionInstance {
        title: Memo<String>,
        accessibility: Memo<String>,
        dirty: Memo<bool>,
    }

    impl PanelInstance for StubSessionInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }

        fn tab_presentation(&self) -> Option<TabPresentation> {
            Some(TabPresentation {
                title: self.title,
                close_title: self.title,
                accessibility: self.accessibility,
                dirty: self.dirty,
                decoration: Rc::new(|| view().into_element()),
            })
        }
    }

    struct StubSessionProvider {
        primary: Option<ResourceKey>,
        title: &'static str,
    }

    impl PanelProvider for StubSessionProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("session", SurfaceSlot::Tiling, MountMode::RetainedLayer)
                .persisted(true)
                .primary_candidate(true)
        }

        fn initial_workspace_resources(&self) -> Vec<ResourceKey> {
            self.primary.clone().into_iter().collect()
        }

        fn resource_for_synced_tab(
            &self,
            workspace: &WorkspaceKey,
            key: &SyncedTabKey,
        ) -> Option<ResourceKey> {
            let SyncedTabKey::Session { session } = key else {
                return None;
            };
            Some(ResourceKey::new(
                "session",
                serde_json::to_string(&SessionKey {
                    workspace: workspace.clone(),
                    session: session.clone(),
                })
                .unwrap(),
            ))
        }

        fn synced_tab_for_resource(
            &self,
            workspace: &WorkspaceKey,
            resource: &ResourceKey,
        ) -> Option<SyncedTabKey> {
            let key = serde_json::from_str::<SessionKey>(&resource.key).ok()?;
            (key.workspace == *workspace).then_some(SyncedTabKey::Session {
                session: key.session,
            })
        }

        fn instantiate(&self, _resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            let text = self.title;
            let title = computed(move || text.to_owned());
            let accessibility = computed(move || text.to_owned());
            let dirty = computed(|| false);
            Box::new(StubSessionInstance {
                title,
                accessibility,
                dirty,
            })
        }
    }

    struct StubSimpleProvider {
        kind: &'static str,
    }

    impl PanelProvider for StubSimpleProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new(self.kind, SurfaceSlot::Tiling, MountMode::Inline).persisted(true)
        }

        fn resource_for_synced_tab(
            &self,
            _workspace: &WorkspaceKey,
            key: &SyncedTabKey,
        ) -> Option<ResourceKey> {
            match (self.kind, key) {
                ("git", SyncedTabKey::Git) => Some(ResourceKey::new("git", "repo")),
                ("file", SyncedTabKey::File { file }) => {
                    Some(ResourceKey::new("file", file.as_path().to_string_lossy()))
                }
                ("browser", SyncedTabKey::Browser { browser }) => {
                    Some(ResourceKey::new("browser", browser.as_str()))
                }
                _ => None,
            }
        }

        fn synced_tab_for_resource(
            &self,
            _workspace: &WorkspaceKey,
            resource: &ResourceKey,
        ) -> Option<SyncedTabKey> {
            match self.kind {
                "git" => Some(SyncedTabKey::Git),
                "file" => WorkspaceFileId::new(&resource.key)
                    .ok()
                    .map(|file| SyncedTabKey::File { file }),
                "browser" => serde_json::from_value::<BrowserTabId>(serde_json::Value::String(
                    resource.key.clone(),
                ))
                .ok()
                .map(|browser| SyncedTabKey::Browser { browser }),
                _ => None,
            }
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

    fn test_registry(primary: Option<ResourceKey>) -> PluginRegistry {
        let mut registry = PluginRegistry::new();
        registry
            .register_provider(Rc::new(StubSessionProvider {
                primary,
                title: "Synced session",
            }))
            .unwrap();
        registry
            .register_provider(Rc::new(StubSimpleProvider { kind: "git" }))
            .unwrap();
        registry
            .register_provider(Rc::new(StubSimpleProvider { kind: "file" }))
            .unwrap();
        registry
            .register_provider(Rc::new(StubSimpleProvider { kind: "browser" }))
            .unwrap();
        registry
    }

    #[test]
    fn desktop_and_mobile_layout_conversion_and_closed_tab_filtering_never_resurrect_closed_tabs() {
        let registry = test_registry(None);
        let ws = test_ws("ws-1");
        let open_git = SyncedTabKey::Git;
        let closed_file = SyncedTabKey::File {
            file: WorkspaceFileId::new("closed.rs").unwrap(),
        };
        let new_browser = SyncedTabKey::Browser {
            browser: BrowserTabId::new(),
        };
        let ws_tabs = WorkspaceTabsState {
            tabs: vec![
                record(open_git.clone(), 1, 5),
                record(new_browser.clone(), 2, 2),
            ],
            focus: morino_domain::workspace::WorkspaceFocusState {
                active_tab: Some(open_git.clone()),
                focus_seq: 3,
            },
            next_seq: 5,
            revision: 3,
        };
        let local_empty = finalize_document(&ws, Vec::new(), None, DrawerSnapshot::default());
        let desktop_remote = FormFactorWorkspaceLayout::Desktop(DesktopLayoutSnapshot {
            stages: vec![DesktopStageSnapshot {
                stage_id: 10,
                tiling: DesktopTilingNode::Split {
                    axis: DesktopSplitAxis::Horizontal,
                    ratio: 0.4,
                    first: Box::new(DesktopTilingNode::Leaf { leaf_id: 1 }),
                    second: Box::new(DesktopTilingNode::Leaf { leaf_id: 2 }),
                },
                panes: vec![
                    DesktopPaneSnapshot {
                        leaf_id: 1,
                        items: vec![closed_file.clone()],
                        selected: Some(closed_file.clone()),
                    },
                    DesktopPaneSnapshot {
                        leaf_id: 2,
                        items: vec![open_git.clone()],
                        selected: Some(open_git.clone()),
                    },
                ],
                active_leaf: Some(1),
                maximized_leaf: Some(2),
            }],
            active_stage: Some(10),
            drawer: DrawerLayoutSnapshot::default(),
            revision: 7,
        });
        let rebuilt = build_frame_layout_from_sync(
            &registry,
            &ws,
            &ws_tabs,
            Some(&desktop_remote),
            &local_empty,
            Some(&open_git),
        );
        let tabs = current_synced_tabs(&registry, &ws, &rebuilt);
        assert!(tabs.contains(&open_git));
        assert!(tabs.contains(&new_browser));
        assert!(!tabs.contains(&closed_file));
        assert_eq!(rebuilt.stages[0].maximized_leaf, None);
        assert_eq!(rebuilt.stages[0].active_leaf, Some(2));

        let mobile_remote = FormFactorWorkspaceLayout::Mobile(MobileLayoutSnapshot {
            tab_order: vec![closed_file, new_browser.clone(), open_git.clone()],
            drawer: DrawerLayoutSnapshot {
                visible: true,
                ..Default::default()
            },
            revision: 4,
        });
        let mut mobile_doc = build_frame_layout_from_sync(
            &registry,
            &ws,
            &ws_tabs,
            Some(&mobile_remote),
            &local_empty,
            Some(&new_browser),
        );
        assert!(!mobile_doc.drawer.visible);
        mobile_doc.drawer.visible = true;
        let captured_mobile = capture_form_factor_layout(
            &registry,
            &ws,
            &mobile_doc,
            ClientFormFactor::Mobile,
            0,
        );
        let FormFactorWorkspaceLayout::Mobile(m) = captured_mobile else {
            panic!("expected mobile layout");
        };
        assert!(!m.drawer.visible);
        assert_eq!(m.tab_order, vec![new_browser, open_git]);
    }

    #[test]
    fn client_form_factor_is_compile_time_os_and_unaffected_by_compact_viewport() {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        assert_eq!(client_form_factor(), ClientFormFactor::Mobile);
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        assert_eq!(client_form_factor(), ClientFormFactor::Desktop);
    }

    #[test]
    fn reactive_surface_sync_opens_peer_session_keeps_memos_alive_and_retires_without_resurrecting()
    {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let ws = test_ws("ws-sync");
        let session_a = SyncedTabKey::Session {
            session: SessionId::new("sess-a"),
        };
        let session_b = SyncedTabKey::Session {
            session: SessionId::new("sess-b"),
        };
        let primary_res = ResourceKey::new(
            "session",
            serde_json::to_string(&SessionKey {
                workspace: ws.clone(),
                session: SessionId::new("sess-a"),
            })
            .unwrap(),
        );
        let peer_res = ResourceKey::new(
            "session",
            serde_json::to_string(&SessionKey {
                workspace: ws.clone(),
                session: SessionId::new("sess-b"),
            })
            .unwrap(),
        );

        let (owner, (surface, model)) = nsh_core::element::create_root(|| {
            let locale_cell = Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)));
            let locale = signal_with(locale_cell.clone(), SignalEquals::Never).read_only();
            let registry = test_registry(Some(primary_res.clone()));
            let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
                registry,
                HostSnapshot::new(locale),
                FrameServices::default(),
                [0.0, 0.0, 1200.0, 800.0],
            ))));
            let surface = Rc::new(SurfaceCore::new(frame, locale_cell));

            let mut snap = Snapshot::connecting(1);
            snap.connected = true;
            snap.selected = Some(ws.clone());
            snap.surface_sync_backends = Arc::new(HashSet::from([ws.backend.clone()]));
            snap.surface_snapshots = Arc::new(HashMap::from([(
                ws.backend.clone(),
                Arc::new(WireSurfaceSnapshot {
                    schema: WIRE_SCHEMA_VERSION,
                    backend: WireBackendId::from_api(&ws.backend),
                    form_factor: client_form_factor(),
                    revision: 1,
                    workspaces: BTreeMap::from([(
                        ws.workspace.clone(),
                        WorkspaceTabsState {
                            tabs: vec![record(session_a.clone(), 1, 1)],
                            focus: WorkspaceFocusState {
                                active_tab: Some(session_a.clone()),
                                focus_seq: 1,
                            },
                            next_seq: 1,
                            revision: 1,
                        },
                    )]),
                    bucket: FormFactorBucket::default(),
                }),
            )]));

            let model = signal(snap);
            let link = ClientLink {
                model,
                connection: None,
            };
            install_surface_sync(&link, &surface);
            (surface, model)
        });

        let ws_json = serde_json::to_string(&ws).unwrap();
        surface.switch_workspace_layout(Some(ws_json));
        assert_eq!(surface.snapshot().panels.len(), 1);
        assert_eq!(
            surface.snapshot().panels[0].resource_key,
            primary_res.to_string()
        );

        // Peer opens a second session tab.
        model.update(|m| {
            m.surface_snapshots = Arc::new(HashMap::from([(
                ws.backend.clone(),
                Arc::new(WireSurfaceSnapshot {
                    schema: WIRE_SCHEMA_VERSION,
                    backend: WireBackendId::from_api(&ws.backend),
                    form_factor: client_form_factor(),
                    revision: 2,
                    workspaces: BTreeMap::from([(
                        ws.workspace.clone(),
                        WorkspaceTabsState {
                            tabs: vec![
                                record(session_a.clone(), 1, 1),
                                record(session_b.clone(), 2, 2),
                            ],
                            focus: WorkspaceFocusState {
                                active_tab: Some(session_b.clone()),
                                focus_seq: 2,
                            },
                            next_seq: 2,
                            revision: 2,
                        },
                    )]),
                    bucket: FormFactorBucket::default(),
                }),
            )]));
        });

        // Re-run inbound_effect so any temporary run owner from revision 2 is disposed.
        model.update(|m| {
            m.request += 1;
        });

        // Peer session's Memo must still be live (owned by sync_owner, not the effect run).
        surface.sync_panel_presentations();
        surface.track_reactive_surface();
        let panels = surface.snapshot().panels;
        assert_eq!(panels.len(), 2);
        assert!(
            panels.iter().any(|p| p.resource_key == peer_res.to_string() && p.title == "Synced session"),
            "peer session memo must remain live across effect re-runs: {panels:?}"
        );

        // Peer closes all tabs -> converges to empty and refresh does not resurrect primary.
        model.update(|m| {
            m.surface_snapshots = Arc::new(HashMap::from([(
                ws.backend.clone(),
                Arc::new(WireSurfaceSnapshot {
                    schema: WIRE_SCHEMA_VERSION,
                    backend: WireBackendId::from_api(&ws.backend),
                    form_factor: client_form_factor(),
                    revision: 3,
                    workspaces: BTreeMap::from([(
                        ws.workspace.clone(),
                        WorkspaceTabsState::default(),
                    )]),
                    bucket: FormFactorBucket::default(),
                }),
            )]));
        });
        let host_ui = HostUiSignals::new_headless();
        surface.refresh(&host_ui);
        assert!(
            surface.snapshot().panels.is_empty(),
            "closing all synced tabs must stay empty instead of resurrecting primary"
        );
        owner.dispose();
    }
}
