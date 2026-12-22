//! Multi-client workspace tab, focus, and form-factor isolated layout/sidebar
//! ordering synchronization driven by the daemon's `observe.surface` stream.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
    time::Duration,
};

use nsh_core::prelude::*;
use octarium_api::{BackendId, ErrorCode, WorkspaceKey};
use octarium_domain::workspace::{
    BrowserTabId, ClientFormFactor, DesktopLayoutSnapshot, DesktopPaneSnapshot, DesktopSplitAxis,
    DesktopStageSnapshot, DesktopTilingNode, DrawerLayoutSnapshot, FormFactorWorkspaceLayout,
    MobileLayoutSnapshot, ProjectId, SidebarOrderState, SyncedTabKey, SyncedTabPayload,
    SyncedTabRecord, WorkspaceId, WorkspaceTabsState,
};
use octarium_ui_core::store::{
    Patch, ProjectKey, ProjectListOrderIntent, ProjectOrderIntent, Selector,
};
use octarium_ui_surface::{
    frame::{
        DrawerSnapshot, FrameLayoutDocument, PaneSnapshot, SCHEMA_VERSION, SplitAxis,
        StageSnapshot, TilingSnapshot,
    },
    plugin::{PlacementHint, ResourceKey, SurfaceSlot},
};
use octarium_wire::surface::WireSurfaceMutation;

use super::ShellState;
use crate::{
    composition::surface_sync::{
        apply_workspace_tab_metadata, browser_tab_snapshot, clear_browser_nav_sync,
        install_browser_nav_sync, open_tab_mutation, resource_key_for_synced_tab, static_kind_for,
        synced_tab_key_for_resource, terminal_persisted_label,
    },
    ipc::surface::client_form_factor,
};

const LAYOUT_SAVE_DEBOUNCE: Duration = Duration::from_millis(300);
const BROWSER_NAV_THROTTLE: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FocusDecision {
    pub(super) should_align: bool,
    pub(super) target: Option<SyncedTabKey>,
}

/// Conditional focus alignment policy: align to daemon's authoritative active
/// tab only on cold start, workspace switch, reconnect/wake, or when the
/// client's currently focused tab was closed by a peer.
pub(super) fn decide_focus_alignment(
    needs_focus_sync: bool,
    local_active: Option<&SyncedTabKey>,
    ws_tabs: &WorkspaceTabsState,
) -> FocusDecision {
    let was_active_closed = local_active.is_some_and(|key| !ws_tabs.contains(key));
    let should_align = needs_focus_sync || was_active_closed;
    let target = if should_align {
        ws_tabs
            .focus
            .active_tab
            .clone()
            .filter(|key| ws_tabs.contains(key))
            .or_else(|| mru_tab_key(ws_tabs))
    } else {
        local_active.cloned()
    };
    FocusDecision {
        should_align,
        target,
    }
}

fn mru_tab_key(ws_tabs: &WorkspaceTabsState) -> Option<SyncedTabKey> {
    ws_tabs
        .tabs
        .iter()
        .max_by(|a, b| {
            a.last_active_seq
                .cmp(&b.last_active_seq)
                .then_with(|| a.opened_seq.cmp(&b.opened_seq))
                .then_with(|| a.key.cmp(&b.key))
        })
        .map(|entry| entry.key.clone())
}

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
                                    let kind = static_kind_for(&item.kind)?;
                                    synced_tab_key_for_resource(workspace, &item.to_resource(kind))
                                })
                                .collect(),
                            selected: pane.selected.as_ref().and_then(|item| {
                                let kind = static_kind_for(&item.kind)?;
                                synced_tab_key_for_resource(workspace, &item.to_resource(kind))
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
                        let Some(kind) = static_kind_for(&item.kind) else {
                            continue;
                        };
                        let Some(key) =
                            synced_tab_key_for_resource(workspace, &item.to_resource(kind))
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

pub(super) fn normalize_layout_for_compare(
    layout: &FormFactorWorkspaceLayout,
) -> FormFactorWorkspaceLayout {
    let mut normalized = layout.clone();
    match &mut normalized {
        FormFactorWorkspaceLayout::Desktop(desktop) => desktop.revision = 0,
        FormFactorWorkspaceLayout::Mobile(mobile) => {
            mobile.revision = 0;
            // Ignore open flags from older clients when deciding whether to replay a layout.
            mobile.drawer.visible = false;
        }
    }
    normalized
}

fn layout_revision(layout: &FormFactorWorkspaceLayout) -> u64 {
    match layout {
        FormFactorWorkspaceLayout::Desktop(desktop) => desktop.revision,
        FormFactorWorkspaceLayout::Mobile(mobile) => mobile.revision,
    }
}

fn persisted_label_for_record(
    workspace: &WorkspaceKey,
    record: &SyncedTabRecord,
    existing_labels: &HashMap<ResourceKey, String>,
) -> Option<String> {
    let resource = resource_key_for_synced_tab(workspace, &record.key);
    if let Some(existing) = existing_labels.get(&resource) {
        return Some(existing.clone());
    }
    match (&record.key, &record.payload) {
        (SyncedTabKey::Terminal { terminal }, SyncedTabPayload::Terminal { agent_kind, .. }) => {
            terminal_persisted_label(workspace, terminal, *agent_kind)
        }
        (SyncedTabKey::Browser { .. }, SyncedTabPayload::Browser { url, .. })
            if !url.trim().is_empty() =>
        {
            Some(url.clone())
        }
        _ => None,
    }
}

fn persisted_resource_for_record(
    workspace: &WorkspaceKey,
    record: &SyncedTabRecord,
    existing_labels: &HashMap<ResourceKey, String>,
) -> octarium_ui_surface::frame::PersistedResource {
    let resource = resource_key_for_synced_tab(workspace, &record.key);
    let label = persisted_label_for_record(workspace, record, existing_labels);
    octarium_ui_surface::frame::PersistedResource {
        kind: resource.kind.to_owned(),
        key: resource.key,
        label,
    }
}

fn collect_existing_labels(doc: &FrameLayoutDocument) -> HashMap<ResourceKey, String> {
    let mut map = HashMap::new();
    for stage in &doc.stages {
        for pane in &stage.panes {
            for item in &pane.items {
                if let (Some(kind), Some(label)) = (static_kind_for(&item.kind), &item.label) {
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
    workspace: &WorkspaceKey,
    ws_tabs: &WorkspaceTabsState,
    remote_layout: Option<&FormFactorWorkspaceLayout>,
    local_doc: &FrameLayoutDocument,
    target_focus: Option<&SyncedTabKey>,
) -> FrameLayoutDocument {
    let existing_labels = collect_existing_labels(local_doc);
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
                                    if !placed.insert((*key).clone()) {
                                        return None;
                                    }
                                    Some(persisted_resource_for_record(
                                        workspace,
                                        record,
                                        &existing_labels,
                                    ))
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
                            let res = resource_key_for_synced_tab(workspace, key);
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
                while used_leaves.contains(&next_leaf_id) {
                    next_leaf_id = next_leaf_id.saturating_add(1);
                }
                while used_stages.contains(&next_stage_id) {
                    next_stage_id = next_stage_id.saturating_add(1);
                }
                let item = persisted_resource_for_record(workspace, record, &existing_labels);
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
                    && placed.insert(key.clone())
                {
                    items.push(persisted_resource_for_record(
                        workspace,
                        record,
                        &existing_labels,
                    ));
                }
            }
            for record in &ordered_records {
                if placed.insert(record.key.clone()) {
                    items.push(persisted_resource_for_record(
                        workspace,
                        record,
                        &existing_labels,
                    ));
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
            let local_as_desktop =
                capture_form_factor_layout(workspace, local_doc, ClientFormFactor::Desktop, 0);
            return build_frame_layout_from_sync(
                workspace,
                ws_tabs,
                Some(&local_as_desktop),
                local_doc,
                target_focus,
            );
        }
    };

    if let Some(focus_key) = target_focus {
        let focus_res = resource_key_for_synced_tab(workspace, focus_key);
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
    workspace: &WorkspaceKey,
    doc: &FrameLayoutDocument,
) -> BTreeSet<SyncedTabKey> {
    let mut tabs = BTreeSet::new();
    for stage in &doc.stages {
        for pane in &stage.panes {
            for item in &pane.items {
                if let Some(kind) = static_kind_for(&item.kind)
                    && let Some(key) =
                        synced_tab_key_for_resource(workspace, &item.to_resource(kind))
                {
                    tabs.insert(key);
                }
            }
        }
    }
    tabs
}

fn current_synced_focus(workspace: &WorkspaceKey, shell: &ShellState) -> Option<SyncedTabKey> {
    let res = shell.frame.borrow().state().active_tiling_resource()?;
    synced_tab_key_for_resource(workspace, &res)
}

fn close_tab_mutation(workspace: &WorkspaceKey, key: &SyncedTabKey) -> Option<WireSurfaceMutation> {
    match key {
        SyncedTabKey::File { .. } | SyncedTabKey::Git | SyncedTabKey::Browser { .. } => {
            Some(WireSurfaceMutation::CloseTab {
                workspace: octarium_wire::ids::WireWorkspaceKey::from(workspace),
                key: key.clone(),
            })
        }
        // Sessions and terminals are exclusively closed by daemon authority hooks.
        SyncedTabKey::Session { .. } | SyncedTabKey::Terminal { .. } => None,
    }
}

fn normalize_sidebar_for_compare(sidebar: &SidebarOrderState) -> SidebarOrderState {
    let mut normalized = sidebar.clone();
    normalized.revision = 0;
    normalized
}

fn apply_sidebar_order_to_store(
    store: &octarium_ui_core::store::ClientStore,
    model: &octarium_ui_workspace::snapshot::Snapshot,
    backend: &BackendId,
    sidebar: &SidebarOrderState,
) {
    let project_members: Vec<ProjectKey> = sidebar
        .project_order
        .iter()
        .map(|project| ProjectKey {
            backend: backend.clone(),
            project: project.clone(),
        })
        .collect();
    if !project_members.is_empty() {
        let sel = Selector::project_order(backend.clone());
        let expected = store.read(&sel).revision;
        let patch = Patch::ProjectOrder {
            backend: backend.clone(),
            expected,
            intent: ProjectListOrderIntent::Replace {
                members: project_members.clone(),
            },
        };
        if let Err(err) = store.submit(patch)
            && err.code == ErrorCode::Conflict
        {
            let retry_expected = store.read(&sel).revision;
            let _ = store.submit(Patch::ProjectOrder {
                backend: backend.clone(),
                expected: retry_expected,
                intent: ProjectListOrderIntent::Replace {
                    members: project_members,
                },
            });
        }
    }
    let known_ws_projects: HashMap<&WorkspaceId, &ProjectId> = model
        .workspaces_for_backend(backend)
        .iter()
        .map(|row| (&row.key.workspace, &row.project_id))
        .collect();
    for (project_id, ws_ids) in &sidebar.workspace_order {
        let members: Vec<WorkspaceKey> = ws_ids
            .iter()
            .filter(|ws_id| {
                known_ws_projects
                    .get(ws_id)
                    .is_none_or(|p| *p == project_id)
            })
            .map(|workspace| WorkspaceKey {
                backend: backend.clone(),
                workspace: workspace.clone(),
            })
            .collect();
        if members.is_empty() {
            continue;
        }
        let project_key = ProjectKey {
            backend: backend.clone(),
            project: project_id.clone(),
        };
        let sel = Selector::order(project_key.clone());
        let expected = store.read(&sel).revision;
        let patch = Patch::Order {
            project: project_key.clone(),
            expected,
            intent: ProjectOrderIntent::Replace {
                members: members.clone(),
            },
        };
        if let Err(err) = store.submit(patch)
            && err.code == ErrorCode::Conflict
        {
            let retry_expected = store.read(&sel).revision;
            let _ = store.submit(Patch::Order {
                project: project_key,
                expected: retry_expected,
                intent: ProjectOrderIntent::Replace { members },
            });
        }
    }
}

/// Publish the local form-factor sidebar project and workspace order after a
/// user reorder drag succeeds.
pub(in crate::nsh) fn publish_sidebar_order_for_workspace(state: &ShellState, backend: &BackendId) {
    let Some(connection) = &state.link.connection else {
        return;
    };
    let Some(store) = state.presentation() else {
        return;
    };
    let (supported, project_ids) = state.link.model.with_untracked(|model| {
        let supported = model.surface_sync_backends.contains(backend);
        let ids: Vec<ProjectId> = model
            .projects_for_backend(backend)
            .iter()
            .map(|row| row.id.clone())
            .collect();
        (supported, ids)
    });
    if !supported {
        return;
    }
    let project_order = store
        .read(&Selector::project_order(backend.clone()))
        .value
        .projects;
    let mut all_projects: BTreeSet<ProjectId> = project_ids.into_iter().collect();
    all_projects.extend(project_order.iter().cloned());
    let mut workspace_order = BTreeMap::new();
    for project in all_projects {
        let workspaces = store
            .read(&Selector::order(ProjectKey {
                backend: backend.clone(),
                project: project.clone(),
            }))
            .value
            .workspaces;
        if !workspaces.is_empty() {
            workspace_order.insert(project, workspaces);
        }
    }
    let sidebar = SidebarOrderState {
        project_order,
        workspace_order,
        revision: 0,
    };
    let _ = connection.send_surface_mutation(
        backend,
        WireSurfaceMutation::SaveSidebarOrder {
            form_factor: client_form_factor(),
            sidebar,
        },
    );
}

#[derive(Default)]
struct SurfaceSyncState {
    needs_focus_sync: bool,
    active_workspace: Option<WorkspaceKey>,
    workspace_synced: bool,
    last_revalidate_seq: u64,
    last_backend_connected: bool,
    applied_backend_revision: HashMap<BackendId, u64>,
    applying_remote: bool,
    last_remote_apply_revision: Option<u64>,
    known_tabs: BTreeSet<SyncedTabKey>,
    last_local_focus: Option<SyncedTabKey>,
    last_synced_layout: HashMap<WorkspaceKey, FormFactorWorkspaceLayout>,
    last_applied_layout_rev: HashMap<WorkspaceKey, u64>,
    last_synced_sidebar: HashMap<BackendId, SidebarOrderState>,
    last_applied_sidebar_rev: HashMap<BackendId, u64>,
    pending_layout_timer: Option<Spawned<()>>,
    pending_browser_timers: HashMap<(WorkspaceKey, BrowserTabId), Spawned<()>>,
}

pub(super) fn install_surface_sync(
    shell: &ShellState,
    scope: Memo<Option<String>>,
    restored_revision: ReadSignal<u64>,
) {
    let Some(connection) = shell.link.connection.clone() else {
        return;
    };
    let state = Rc::new(RefCell::new(SurfaceSyncState {
        needs_focus_sync: true,
        ..SurfaceSyncState::default()
    }));

    let services = shell.frame.borrow().state().services().services.clone();
    let cleanup_state = state.clone();
    let cleanup_services = services.clone();
    cleanup(move || {
        let mut guard = cleanup_state.borrow_mut();
        if let Some(timer) = guard.pending_layout_timer.take() {
            timer.cancel();
        }
        for (_, timer) in guard.pending_browser_timers.drain() {
            timer.cancel();
        }
        clear_browser_nav_sync(&cleanup_services);
    });

    // Wire local browser URL/title navigation updates -> throttled UpdateTab mutation.
    {
        let nav_state = state.clone();
        let nav_conn = connection.clone();
        let nav_model = shell.link.model;
        let nav_services = services.clone();
        install_browser_nav_sync(
            &services,
            Rc::new(move |ws, id, url, page_title| {
                let can_send = {
                    let guard = nav_state.borrow();
                    guard.workspace_synced
                        && guard.active_workspace.as_ref() == Some(&ws)
                        && nav_model
                            .with_untracked(|m| m.surface_sync_backends.contains(&ws.backend))
                };
                if !can_send {
                    return;
                }
                let key = (ws.clone(), id.clone());
                let prev = nav_state.borrow_mut().pending_browser_timers.remove(&key);
                if let Some(timer) = prev {
                    timer.cancel();
                }
                let timer_state = nav_state.clone();
                let timer_conn = nav_conn.clone();
                let timer_services = nav_services.clone();
                let timer_key = key.clone();
                let timer = set_timeout(BROWSER_NAV_THROTTLE, move || {
                    timer_state
                        .borrow_mut()
                        .pending_browser_timers
                        .remove(&timer_key);
                    let (fallback_url, fallback_title) =
                        browser_tab_snapshot(&timer_services, &timer_key.0, &timer_key.1);
                    let latest_url = url.clone().unwrap_or(fallback_url);
                    let latest_title = page_title.clone().or(fallback_title);
                    let tab_title = latest_title.clone().filter(|t| !t.trim().is_empty());
                    let _ = timer_conn.send_surface_mutation(
                        &timer_key.0.backend,
                        WireSurfaceMutation::UpdateTab {
                            workspace: octarium_wire::ids::WireWorkspaceKey::from(&timer_key.0),
                            key: SyncedTabKey::Browser {
                                browser: timer_key.1.clone(),
                            },
                            title: tab_title,
                            payload: Some(SyncedTabPayload::Browser {
                                url: latest_url,
                                page_title: latest_title,
                            }),
                        },
                    );
                });
                nav_state
                    .borrow_mut()
                    .pending_browser_timers
                    .insert(key, timer);
            }),
        );
    }

    // Inbound effect: apply sidebar order, terminal/browser metadata, and frame reconcile.
    let inbound_shell = shell.clone();
    let inbound_state = state.clone();
    let inbound_services = services.clone();
    effect(move || {
        let _ = restored_revision.get();
        let model = inbound_shell.link.model.get();
        let raw_scope = scope.get();

        // 1. Sidebar order sync across every connected surface-sync backend.
        if let Some(store) = inbound_shell.presentation() {
            for (backend, snap) in model.surface_snapshots.iter() {
                let rev = snap.bucket.sidebar.revision;
                if rev == 0 {
                    continue;
                }
                let normalized = normalize_sidebar_for_compare(&snap.bucket.sidebar);
                let should_apply = {
                    let guard = inbound_state.borrow();
                    let prev_rev = guard
                        .last_applied_sidebar_rev
                        .get(backend)
                        .copied()
                        .unwrap_or(0);
                    rev > prev_rev && guard.last_synced_sidebar.get(backend) != Some(&normalized)
                };
                if should_apply {
                    apply_sidebar_order_to_store(store, &model, backend, &snap.bucket.sidebar);
                    let mut guard = inbound_state.borrow_mut();
                    guard.last_applied_sidebar_rev.insert(backend.clone(), rev);
                    guard
                        .last_synced_sidebar
                        .insert(backend.clone(), normalized);
                }
            }
        }

        // 2. Active workspace reconcile.
        if inbound_shell.active_layout_scope.borrow().as_deref() != raw_scope.as_deref() {
            return;
        }
        let Some(ws) = raw_scope
            .as_deref()
            .and_then(|raw| serde_json::from_str::<WorkspaceKey>(raw).ok())
        else {
            let mut guard = inbound_state.borrow_mut();
            guard.active_workspace = None;
            guard.workspace_synced = false;
            guard.needs_focus_sync = true;
            guard.known_tabs.clear();
            guard.last_local_focus = None;
            if let Some(timer) = guard.pending_layout_timer.take() {
                timer.cancel();
            }
            return;
        };

        let backend_connected = model
            .daemon_for_backend(&ws.backend)
            .map_or(model.connected, |daemon| daemon.connected);

        let needs_wait = {
            let mut guard = inbound_state.borrow_mut();
            if guard.active_workspace.as_ref() != Some(&ws) {
                guard.active_workspace = Some(ws.clone());
                guard.workspace_synced = false;
                guard.needs_focus_sync = true;
                guard.known_tabs.clear();
                guard.last_local_focus = None;
                if let Some(timer) = guard.pending_layout_timer.take() {
                    timer.cancel();
                }
            }
            if model.revalidate_seq != guard.last_revalidate_seq {
                guard.last_revalidate_seq = model.revalidate_seq;
                guard.needs_focus_sync = true;
                guard.applied_backend_revision.remove(&ws.backend);
            }
            if !guard.last_backend_connected && backend_connected {
                guard.needs_focus_sync = true;
                guard.applied_backend_revision.remove(&ws.backend);
            }
            guard.last_backend_connected = backend_connected;
            if !model.surface_sync_backends.contains(&ws.backend) {
                true
            } else {
                match model.surface_snapshots.get(&ws.backend) {
                    None => true,
                    Some(snap) => {
                        guard.workspace_synced
                            && guard.applied_backend_revision.get(&ws.backend)
                                == Some(&snap.revision)
                            && !guard.needs_focus_sync
                    }
                }
            }
        };
        if needs_wait {
            return;
        }
        let Some(snap) = model.surface_snapshots.get(&ws.backend) else {
            return;
        };
        let empty_ws = WorkspaceTabsState::default();
        let ws_tabs = snap.workspaces.get(&ws.workspace).unwrap_or(&empty_ws);

        // Push daemon terminal & browser metadata into feature tables.
        apply_workspace_tab_metadata(&ws, ws_tabs, &inbound_services);

        let local_doc = inbound_shell.frame.borrow().layout_document();
        let local_captured = normalize_layout_for_compare(&capture_form_factor_layout(
            &ws,
            &local_doc,
            client_form_factor(),
            0,
        ));
        let remote_layout = snap.bucket.workspace_layouts.get(&ws.workspace);
        let (workspace_synced_before, needs_focus_sync, prev_layout_rev) = {
            let guard = inbound_state.borrow();
            (
                guard.workspace_synced,
                guard.needs_focus_sync,
                guard.last_applied_layout_rev.get(&ws).copied().unwrap_or(0),
            )
        };
        let remote_layout_changed = remote_layout.is_some_and(|layout| {
            layout.form_factor() == client_form_factor()
                && ((!workspace_synced_before)
                    || (layout_revision(layout) > prev_layout_rev
                        && normalize_layout_for_compare(layout) != local_captured))
        });

        let local_active = current_synced_focus(&ws, &inbound_shell);
        let decision = decide_focus_alignment(needs_focus_sync, local_active.as_ref(), ws_tabs);
        let live_set: BTreeSet<SyncedTabKey> =
            ws_tabs.tabs.iter().map(|entry| entry.key.clone()).collect();
        let existing_labels = collect_existing_labels(&local_doc);

        inbound_state.borrow_mut().applying_remote = true;
        inbound_shell.mutate(|frame| {
            if remote_layout_changed {
                let rebuilt = build_frame_layout_from_sync(
                    &ws,
                    ws_tabs,
                    remote_layout,
                    &local_doc,
                    decision.target.as_ref(),
                );
                let _ = frame.restore_layout(&rebuilt);
            } else {
                let prev_active_res = frame.state().active_tiling_resource();
                let to_retire: Vec<ResourceKey> = frame
                    .state()
                    .stages()
                    .iter()
                    .flat_map(|stage| stage.panes.values())
                    .flat_map(|pane| pane.items.iter())
                    .filter(|res| {
                        synced_tab_key_for_resource(&ws, res)
                            .is_some_and(|key| !live_set.contains(&key))
                    })
                    .cloned()
                    .collect();
                if !to_retire.is_empty() {
                    let _ = frame
                        .state_mut()
                        .retire_resources_without_primary(&to_retire);
                }
                let mounted_now: BTreeSet<SyncedTabKey> = frame
                    .state()
                    .stages()
                    .iter()
                    .flat_map(|stage| stage.panes.values())
                    .flat_map(|pane| pane.items.iter())
                    .filter_map(|res| synced_tab_key_for_resource(&ws, res))
                    .collect();
                let mut missing: Vec<&SyncedTabRecord> = ws_tabs
                    .tabs
                    .iter()
                    .filter(|record| !mounted_now.contains(&record.key))
                    .collect();
                missing.sort_by_key(|record| (record.opened_seq, &record.key));
                for record in missing {
                    let res = resource_key_for_synced_tab(&ws, &record.key);
                    if let Some(label) = persisted_label_for_record(&ws, record, &existing_labels) {
                        frame.state_mut().set_persisted_label(res.clone(), label);
                    }
                    let _ = frame.state_mut().open_panel(
                        SurfaceSlot::Tiling,
                        res,
                        PlacementHint::NewStage,
                    );
                }
                if decision.should_align {
                    if let Some(target_key) = &decision.target {
                        let target_res = resource_key_for_synced_tab(&ws, target_key);
                        let _ = frame.state_mut().focus_resource(&target_res);
                    }
                } else if let Some(prev_res) = prev_active_res
                    && synced_tab_key_for_resource(&ws, &prev_res)
                        .is_some_and(|key| live_set.contains(&key))
                {
                    let _ = frame.state_mut().focus_resource(&prev_res);
                }
            }
            for record in &ws_tabs.tabs {
                let res = resource_key_for_synced_tab(&ws, &record.key);
                frame
                    .state_mut()
                    .set_resource_activity_seq(&res, record.last_active_seq);
            }
        });
        let applied_rev = inbound_shell.revision.get_untracked();
        let after_doc = inbound_shell.frame.borrow().layout_document();
        let after_tabs = current_synced_tabs(&ws, &after_doc);
        let after_focus = current_synced_focus(&ws, &inbound_shell);
        let after_layout = normalize_layout_for_compare(&capture_form_factor_layout(
            &ws,
            &after_doc,
            client_form_factor(),
            0,
        ));
        let mut guard = inbound_state.borrow_mut();
        guard.applying_remote = false;
        guard.last_remote_apply_revision = Some(applied_rev);
        guard.workspace_synced = true;
        guard
            .applied_backend_revision
            .insert(ws.backend.clone(), snap.revision);
        guard.known_tabs = after_tabs;
        guard.last_local_focus = after_focus;
        guard.last_synced_layout.insert(ws.clone(), after_layout);
        if let Some(layout) = remote_layout {
            guard
                .last_applied_layout_rev
                .insert(ws, layout_revision(layout));
        }
        if decision.should_align {
            guard.needs_focus_sync = false;
        }
    });

    // Outbound effect: report user-initiated File/Git/Browser open/close, focus, and debounced layout.
    let outbound_shell = shell.clone();
    let outbound_state = state;
    let outbound_conn = connection;
    let outbound_services = services;
    effect(move || {
        let rev = outbound_shell.revision.get();
        let ws_opt = scope
            .get_untracked()
            .as_deref()
            .and_then(|raw| serde_json::from_str::<WorkspaceKey>(raw).ok());
        let Some(ws) = ws_opt else {
            return;
        };
        let (prev_tabs, prev_focus, prev_layout) = {
            let guard = outbound_state.borrow();
            if guard.applying_remote
                || guard.last_remote_apply_revision == Some(rev)
                || !guard.workspace_synced
                || guard.active_workspace.as_ref() != Some(&ws)
            {
                return;
            }
            (
                guard.known_tabs.clone(),
                guard.last_local_focus.clone(),
                guard.last_synced_layout.get(&ws).cloned(),
            )
        };
        let supported = outbound_shell
            .link
            .model
            .with_untracked(|m| m.surface_sync_backends.contains(&ws.backend));
        if !supported {
            return;
        }
        let doc = outbound_shell.frame.borrow().layout_document();
        let curr_tabs = current_synced_tabs(&ws, &doc);
        let curr_focus = current_synced_focus(&ws, &outbound_shell);
        for added in curr_tabs.difference(&prev_tabs) {
            let focus = curr_focus.as_ref() == Some(added);
            if let Some(mutation) = open_tab_mutation(&ws, added, &outbound_services, focus) {
                let _ = outbound_conn.send_surface_mutation(&ws.backend, mutation);
            }
        }
        for removed in prev_tabs.difference(&curr_tabs) {
            if let Some(mutation) = close_tab_mutation(&ws, removed) {
                let _ = outbound_conn.send_surface_mutation(&ws.backend, mutation);
            }
        }
        if curr_focus != prev_focus {
            let _ = outbound_conn.send_surface_mutation(
                &ws.backend,
                WireSurfaceMutation::SetFocus {
                    workspace: octarium_wire::ids::WireWorkspaceKey::from(&ws),
                    active_tab: curr_focus.clone(),
                },
            );
        }
        let captured = capture_form_factor_layout(&ws, &doc, client_form_factor(), 0);
        let normalized = normalize_layout_for_compare(&captured);
        let layout_changed = prev_layout.as_ref() != Some(&normalized);
        {
            let mut guard = outbound_state.borrow_mut();
            guard.known_tabs = curr_tabs;
            guard.last_local_focus = curr_focus;
            if layout_changed {
                guard.last_synced_layout.insert(ws.clone(), normalized);
                if let Some(timer) = guard.pending_layout_timer.take() {
                    timer.cancel();
                }
                let timer_state = outbound_state.clone();
                let timer_conn = outbound_conn.clone();
                let timer_ws = ws.clone();
                guard.pending_layout_timer = Some(set_timeout(LAYOUT_SAVE_DEBOUNCE, move || {
                    timer_state.borrow_mut().pending_layout_timer = None;
                    let _ = timer_conn.send_surface_mutation(
                        &timer_ws.backend,
                        WireSurfaceMutation::SaveLayout {
                            workspace: octarium_wire::ids::WireWorkspaceKey::from(&timer_ws),
                            form_factor: client_form_factor(),
                            layout: captured,
                        },
                    );
                }));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use octarium_api::BackendId;
    use octarium_domain::{
        SessionId,
        workspace::{
            SyncedTabRecord, SyncedTerminalStatus, WorkspaceFileId, WorkspaceFocusState,
            WorkspaceTerminalId,
        },
    };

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

    #[test]
    fn synced_tab_key_round_trips_all_five_kinds_and_rejects_foreign_workspace_and_legacy_numeric_terminal()
     {
        let ws = test_ws("ws-1");
        let other = test_ws("ws-2");
        let keys = vec![
            SyncedTabKey::Session {
                session: SessionId::new("sess-1"),
            },
            SyncedTabKey::Terminal {
                terminal: WorkspaceTerminalId::new(),
            },
            SyncedTabKey::File {
                file: WorkspaceFileId::new("src/main.rs").unwrap(),
            },
            SyncedTabKey::Git,
            SyncedTabKey::Browser {
                browser: BrowserTabId::new(),
            },
        ];
        for key in &keys {
            let res = resource_key_for_synced_tab(&ws, key);
            assert_eq!(synced_tab_key_for_resource(&ws, &res).as_ref(), Some(key));
            if !matches!(
                key,
                SyncedTabKey::Terminal { .. } | SyncedTabKey::Browser { .. }
            ) {
                assert_eq!(synced_tab_key_for_resource(&other, &res), None);
            }
        }
        assert_eq!(
            synced_tab_key_for_resource(&ws, &ResourceKey::new("terminal", "42")),
            None
        );
        assert_eq!(
            synced_tab_key_for_resource(&ws, &ResourceKey::new("settings", "main")),
            None
        );
    }

    #[test]
    fn desktop_and_mobile_layout_conversion_and_closed_tab_filtering_never_resurrect_closed_tabs() {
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
            focus: WorkspaceFocusState {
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
            revision: 9,
        });
        let rebuilt = build_frame_layout_from_sync(
            &ws,
            &ws_tabs,
            Some(&desktop_remote),
            &local_empty,
            Some(&open_git),
        );
        let tabs = current_synced_tabs(&ws, &rebuilt);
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
        let FormFactorWorkspaceLayout::Mobile(normalized) =
            normalize_layout_for_compare(&mobile_remote)
        else {
            panic!("expected mobile layout");
        };
        assert!(!normalized.drawer.visible);
        let mut mobile_doc = build_frame_layout_from_sync(
            &ws,
            &ws_tabs,
            Some(&mobile_remote),
            &local_empty,
            Some(&new_browser),
        );
        assert!(!mobile_doc.drawer.visible);
        mobile_doc.drawer.visible = true;
        let captured_mobile =
            capture_form_factor_layout(&ws, &mobile_doc, ClientFormFactor::Mobile, 0);
        let FormFactorWorkspaceLayout::Mobile(m) = captured_mobile else {
            panic!("expected mobile layout");
        };
        assert!(!m.drawer.visible);
        assert_eq!(m.tab_order, vec![new_browser, open_git]);
    }

    #[test]
    fn focus_alignment_policy_triggers_only_on_cold_start_switch_reconnect_and_peer_closed_active_tab()
     {
        let a = SyncedTabKey::Session {
            session: SessionId::new("a"),
        };
        let b = SyncedTabKey::Session {
            session: SessionId::new("b"),
        };
        let c = SyncedTabKey::Session {
            session: SessionId::new("c"),
        };
        let ws_tabs = WorkspaceTabsState {
            tabs: vec![record(a.clone(), 1, 10), record(b.clone(), 2, 20)],
            focus: WorkspaceFocusState {
                active_tab: Some(b.clone()),
                focus_seq: 2,
            },
            next_seq: 20,
            revision: 2,
        };
        // Cold start / switch / reconnect: aligns to daemon active_tab.
        assert_eq!(
            decide_focus_alignment(true, Some(&a), &ws_tabs),
            FocusDecision {
                should_align: true,
                target: Some(b.clone()),
            }
        );
        // Active dual-client: does NOT steal foreground focus when local active tab is still open.
        assert_eq!(
            decide_focus_alignment(false, Some(&a), &ws_tabs),
            FocusDecision {
                should_align: false,
                target: Some(a.clone()),
            }
        );
        // Peer closed client's focused tab: aligns to daemon active_tab.
        assert_eq!(
            decide_focus_alignment(false, Some(&c), &ws_tabs),
            FocusDecision {
                should_align: true,
                target: Some(b),
            }
        );
        // Empty workspace: defocuses cleanly to None.
        let empty = WorkspaceTabsState::default();
        assert_eq!(
            decide_focus_alignment(false, Some(&a), &empty),
            FocusDecision {
                should_align: true,
                target: None,
            }
        );
    }

    #[test]
    fn client_form_factor_is_compile_time_os_and_unaffected_by_compact_viewport() {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        assert_eq!(client_form_factor(), ClientFormFactor::Mobile);
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        assert_eq!(client_form_factor(), ClientFormFactor::Desktop);
    }
}
