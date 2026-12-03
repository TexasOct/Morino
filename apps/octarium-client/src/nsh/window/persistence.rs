//! Window-owned workspace layouts. Disk contains logical tabs, never runtime receipts.
#[cfg(test)]
mod tests;
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::HashSet,
    rc::Rc,
    time::{Duration, Instant},
};

use nsh_core::prelude::*;
use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::workspace::{
    DecodedPanelPayload, DesktopLayout, FocusTarget, LayoutFocus, LayoutNode, PanelSnapshotInfo,
    SessionTabLabels, WorkspacePanelPayload, decode_panel_payload, encode_panel_snapshot,
};

use crate::persistence::client_store::ClientStore;
use octarium_ui_settings::preferences::LocalStateHandle;
use octarium_ui_surface::window::layout as topology;

use super::{
    LeafId, Status, Tiling, ViewState,
    model::Model,
    pane::{
        item::PaneItem,
        placement::{BrowserUrls, Placements, ResourceIdentity, ResourcePlacementId},
        projection::Pane,
    },
};
use crate::runtime::workspace::controller::{WorkspaceController, content::ContentLayout};

/// Only a live registry for the saved backend can answer whether the key exists.
fn startup_workspace_present(model: &Model, saved: &WorkspaceKey) -> Option<bool> {
    let daemon = model.daemons.iter().find(|daemon| {
        daemon.connected
            && daemon
                .service
                .as_ref()
                .is_some_and(|service| service.backend == saved.backend)
    })?;
    Some(daemon.workspaces.iter().any(|row| &row.key == saved))
}

type DockReceipt<'a> = (&'a SessionKey, Option<u64>, Option<u64>, u64, LeafId);

fn dock_receipts<'a>(
    placements: &'a Placements,
    workspace: &WorkspaceKey,
    model: &Model,
) -> HashSet<DockReceipt<'a>> {
    placements
        .resources
        .iter()
        .filter_map(|(resource, leaf)| match &resource.identity {
            ResourceIdentity::Session {
                authority_request,
                key,
                service,
                incarnation,
                generation,
                revision,
            } if &resource.workspace == workspace
                && *authority_request == model.request
                && service == &model.service =>
            {
                Some((key, *incarnation, *generation, *revision, *leaf))
            }
            _ => None,
        })
        .collect()
}

#[derive(Default)]
struct Retained {
    active: Option<WorkspaceKey>,
    authority_request: Option<u64>,
    content: Option<ContentLayout>,
    controller: WorkspaceController,
    saved: Option<DesktopLayout>,
    pending: Option<(DesktopLayout, Instant)>,
    startup_checked: bool,
    terminal_hints_loaded: bool,
    focus_pending: Option<LayoutFocus>,
    navigation_pending: Option<WorkspaceKey>,
}
impl Retained {
    fn restore_observed(
        &mut self,
        state: &ViewState,
        store: &ClientStore,
        workspace: &WorkspaceKey,
        request: u64,
    ) -> Result<(), String> {
        if self.active.as_ref() == Some(workspace) && self.authority_request == Some(request) {
            return Ok(());
        }
        if let Err(error) = self.capture(store) {
            // A stale layout CAS must not block workspace navigation.
            state.model.update(|m| m.error = Some(error));
            self.pending = None;
        }
        let content = ContentLayout::read(store, workspace);
        let layout = content.desktop()?;
        state.restore_dock(workspace, &layout)?;
        self.navigation_pending = Some(workspace.clone());
        state.focused_content.set(None);
        self.focus_pending = Some(layout.focus.clone().unwrap_or(LayoutFocus {
            leaf: layout.active_leaf,
            target: FocusTarget::Pane,
        }));
        self.saved = Some(layout);
        self.content = Some(content);
        self.active = Some(workspace.clone());
        self.authority_request = Some(request);
        self.pending = None;
        Ok(())
    }

    fn snapshot(&self, state: &ViewState, workspace: &WorkspaceKey) -> Option<DesktopLayout> {
        let mut layout = state.try_dock_snapshot(workspace)?;
        // Retain the latest labels across row-less publications, even before
        // the debounced checkpoint reaches disk.
        super::kinds::persistence::remember_labels(state, workspace, &layout.session_tab_labels);
        // Mounting a native target and its focus acknowledgement are asynchronous.
        // A temporary pane fallback must not overwrite the saved content target.
        if let Some(focus) = &self.focus_pending
            && focus.leaf == layout.active_leaf
            && state
                .focused_content
                .with_untracked(|focused| focused.is_none())
        {
            layout.focus = Some(focus.clone());
        }
        Some(layout)
    }

    fn capture(&mut self, store: &ClientStore) -> Result<(), String> {
        let Some(_) = self.active.as_ref() else {
            return Ok(());
        };
        let Some((layout, _)) = self.pending.as_ref() else {
            return Ok(());
        };
        self.content
            .as_mut()
            .ok_or("No restored workspace layout")?
            .commit(&mut self.controller, store, layout)?;
        self.saved = Some(layout.clone());
        self.pending = None;
        Ok(())
    }
}

impl ViewState {
    pub(super) fn checkpoint_layout(&self) {
        let checkpoint = self.layout_checkpoint.borrow().clone();
        if let Some(capture) = checkpoint
            && let Err(error) = capture(false)
        {
            self.model.update(|model| model.error = Some(error));
        }
    }

    #[cfg(all(target_os = "macos", feature = "ota-preview"))]
    pub(in crate::nsh) fn checkpoint_for_install(&self) -> Result<(), String> {
        let checkpoint = self.layout_checkpoint.borrow().clone();
        checkpoint.ok_or("presentation store is unavailable")?(true)
    }

    /// Selection is not a workspace grant. Stage only the resource-neutral
    /// split geometry; never invoke restore_dock (which can admit opens) here.
    pub(super) fn stage_workspace_frame(&self, workspace: &WorkspaceKey) {
        let mut tree = self
            .presentation
            .get()
            .and_then(|store| ContentLayout::read(store, workspace).desktop().ok())
            .and_then(|layout| topology::restore(&layout).ok())
            .unwrap_or_default();
        let count = tree.leaves().iter().map(|id| id.0 + 1).max().unwrap_or(1);
        while self.leaves.with_untracked(Vec::len) < count {
            self.append_leaf(LeafId(self.leaves.with_untracked(Vec::len)));
        }
        tree.reserve_leaf_ids(self.leaves.with_untracked(Vec::len));
        self.topology.set(tree);
    }

    /// Restore before reconciling defaults. A separate workspace tree keeps parked
    /// resources out of another workspace's split/collapse transaction.
    pub(crate) fn install_local_topology(
        &self,
        local: Option<LocalStateHandle>,
        store: ClientStore,
    ) {
        let _ = self.presentation.set(store.clone());
        if let Some(connection) = &self.connection {
            connection.install_presentation_store(store.clone());
        }
        if let (Some(connection), Some(local)) = (&self.connection, &local) {
            connection.install_local_preferences(local.clone());
        }
        let retained = Rc::new(RefCell::new(Retained::default()));
        let checkpoint_state = self.clone();
        let checkpoint_retained = retained.clone();
        let checkpoint_local = store.clone();
        *self.layout_checkpoint.borrow_mut() = Some(Rc::new(move |for_install| {
            let mut retained = checkpoint_retained.borrow_mut();
            let selected_matches = checkpoint_state
                .model
                .with_untracked(|model| model.selected == retained.active);
            if !selected_matches {
                return if for_install {
                    Err("Workspace layout is still being restored".into())
                } else {
                    Ok(())
                };
            }
            if let Some(workspace) = retained.active.as_ref() {
                if let Some(layout) = retained.snapshot(&checkpoint_state, workspace) {
                    retained.pending = Some((layout, Instant::now()));
                    return retained.capture(&checkpoint_local);
                }
                if for_install {
                    return Err("Workspace layout is not ready to save".into());
                }
            }
            Ok(())
        }));
        let closing = retained.clone();
        let closing_local = store.clone();
        let final_state = self.clone();
        cleanup(move || {
            let mut retained = closing.borrow_mut();
            if let Some(workspace) = retained.active.as_ref()
                && final_state
                    .model
                    .with_untracked(|model| model.selected.as_ref() == Some(workspace))
                && let Some(layout) = retained.snapshot(&final_state, workspace)
            {
                retained.pending = Some((layout, Instant::now()));
            }
            if let Err(error) = retained.capture(&closing_local) {
                #[cfg(target_os = "macos")]
                crate::nsh::install_exit::record_checkpoint_failure();
                eprintln!("Layout checkpoint failed: {error}");
            }
            final_state.layout_checkpoint.borrow_mut().take();
            final_state.restore_observed_layout.borrow_mut().take();
        });
        let restoring = retained.clone();
        let restore_store = store.clone();
        // The accepted model already carries its terminal authority. Restore in
        // that frame so selected leaves can request detail before the save tick.
        *self.restore_observed_layout.borrow_mut() = Some(Rc::new(move |state| {
            if state.navigation_blocked() || !state.closes.with_untracked(|q| q.requests.is_empty())
            {
                return;
            }
            let Some((workspace, request)) = state.model.with_untracked(|model| {
                let workspace = model.selected.as_ref()?;
                (matches!(model.status, Status::Observing)
                    && state
                        .connection
                        .as_ref()
                        .and_then(|c| c.terminal())
                        .is_some_and(|binding| binding.authority_request == model.request))
                .then(|| (workspace.clone(), model.request))
            }) else {
                return;
            };
            let mut retained = restoring.borrow_mut();
            if retained.active.as_ref() == Some(&workspace)
                && retained.authority_request == Some(request)
            {
                drop(retained);
                state.reconcile_dock_tabs();
                return;
            }
            let result = retained.restore_observed(state, &restore_store, &workspace, request);
            drop(retained);
            if let Err(error) = result {
                state.model.update(|m| m.error = Some(error));
                return;
            }
            state.reconcile_dock_tabs();
        }));
        let state = self.clone();
        set_interval(Duration::from_millis(100), move || {
            let navigation = local.as_ref().and_then(|local| local.navigation());
            if state.navigation_blocked() || !state.closes.with_untracked(|q| q.requests.is_empty())
            {
                return;
            }
            let mut retained = retained.borrow_mut();
            let (selected, observing, request, startup_selection) =
                state.model.with_untracked(|model| {
                    if !retained.terminal_hints_loaded && !model.workspaces.is_empty() {
                        if let Some(connection) = &state.connection {
                            for row in &model.workspaces {
                                if let Some(id) =
                                    ContentLayout::read(&store, &row.key).first_plain_terminal()
                                {
                                    connection.restore_terminal_identity(row.key.clone(), id);
                                }
                            }
                        }
                        retained.terminal_hints_loaded = true;
                    }
                    let mut startup_selection = None;
                    if !retained.startup_checked {
                        if model.selected.is_some()
                            || state.explicit_workspace_navigation.get_untracked()
                        {
                            retained.startup_checked = true;
                        } else if let Some(navigation) = &navigation {
                            match &navigation.active_workspace {
                                None => retained.startup_checked = true,
                                Some(saved) => {
                                    if let Some(present) = startup_workspace_present(model, saved) {
                                        retained.startup_checked = true;
                                        startup_selection = present.then(|| saved.clone());
                                    }
                                }
                            }
                        }
                    }
                    (
                        model.selected.clone(),
                        matches!(model.status, Status::Observing),
                        model.request,
                        startup_selection,
                    )
                });
            if let Some(saved) = startup_selection {
                drop(retained);
                if let Some(connection) = &state.connection
                    && let Some(id) = ContentLayout::read(&store, &saved).first_plain_terminal()
                {
                    connection.restore_terminal_identity(saved.clone(), id);
                }
                state.select_workspace(saved);
                return;
            }
            // Keep sticky writer failures separate from replaceable worker snapshots.
            state.layout_preferences_error.set(
                store
                    .save_status()
                    .failure
                    .map(|failure| failure.error.to_string())
                    .or_else(|| local.as_ref().and_then(|local| local.error())),
            );
            if retained.active != selected
                && let Err(error) = retained.capture(&store)
            {
                // A superseded window must not retry its stale CAS forever or block navigation.
                state.model.update(|m| m.error = Some(error));
                retained.pending = None;
            }
            if !observing {
                return;
            }
            let Some(workspace) = selected else {
                return;
            };
            let Some(binding) = state.connection.as_ref().and_then(|c| c.terminal()) else {
                return;
            };
            if binding.authority_request != request {
                return;
            }
            if let Err(error) = retained.restore_observed(&state, &store, &workspace, request) {
                state.model.update(|m| m.error = Some(error));
                return;
            }
            if navigation.is_some()
                && let Some(local) = &local
                && let Some(workspace) = retained.navigation_pending.as_ref()
            {
                match local.save_active_workspace(workspace.clone()) {
                    Ok(()) => retained.navigation_pending = None,
                    Err(error) => state.model.update(|m| m.error = Some(error)),
                }
            }
            state.reconcile_dock_tabs();
            if let Some(focus) = &retained.focus_pending
                && (state.topology.with_untracked(|tree| tree.active().0 as u32) != focus.leaf
                    || state
                        .focused_content
                        .with_untracked(|focused| focused.is_some())
                    || state.restore_content_focus(&workspace, focus))
            {
                retained.focus_pending = None;
            }
            let Some(layout) = retained.snapshot(&state, &workspace) else {
                return;
            };
            if retained.saved.as_ref() == Some(&layout) {
                retained.pending = None;
            } else if retained
                .pending
                .as_ref()
                .is_none_or(|(candidate, _)| candidate != &layout)
            {
                retained.pending = Some((layout, Instant::now()));
            } else if retained
                .pending
                .as_ref()
                .is_some_and(|(_, since)| since.elapsed() >= Duration::from_millis(300))
                && let Err(error) = retained.capture(&store)
            {
                state.model.update(|m| m.error = Some(error));
            }
        });
    }

    #[cfg(test)]
    pub(super) fn dock_snapshot(&self, workspace: &WorkspaceKey) -> DesktopLayout {
        self.try_dock_snapshot(workspace)
            .expect("all retained terminal owners available")
    }
    fn try_dock_snapshot(&self, workspace: &WorkspaceKey) -> Option<DesktopLayout> {
        // Git windows are transient tabs: their tabs are filtered out before
        // the saved layout is built, so the remaining tabs survive.
        let mut tree = self.topology.get_untracked();
        let mut empty = Vec::new();
        for id in tree.leaves() {
            if tree.leaves().len() <= 1 {
                break;
            }
            let (items, _) = Pane::snapshot_tabs(&self.for_leaf(id.0));
            if items.is_empty() {
                empty.push(id);
            }
        }
        for id in empty {
            tree.retire(id);
        }
        let mut layout = topology::snapshot(&tree);
        fn fill(
            state: &ViewState,
            node: &mut LayoutNode,
            model: &Model,
            workspace: &WorkspaceKey,
            saved: Option<&SessionTabLabels>,
            labels: &mut SessionTabLabels,
        ) -> Option<()> {
            match node {
                LayoutNode::Split { first, second, .. } => {
                    fill(state, first, model, workspace, saved, labels)?;
                    fill(state, second, model, workspace, saved, labels)?;
                }
                LayoutNode::Leaf { id, tabs, selected } => {
                    let (items, active_tab) = Pane::snapshot_tabs(&state.for_leaf(*id as usize));
                    *selected = active_tab
                        .and_then(|item| items.iter().position(|i| i == &item))
                        .or_else(|| (!items.is_empty()).then_some(0));
                    *tabs = items
                        .iter()
                        .map(|item| {
                            Some(encode_panel_snapshot(&super::kinds::persistence::encode(
                                state, model, workspace, item, saved, labels,
                            )?))
                        })
                        .collect::<Option<Vec<_>>>()?;
                }
            }
            Some(())
        }
        let saved = super::kinds::persistence::saved_labels(self, workspace);
        self.model.with_untracked(|model| {
            fill(
                self,
                &mut layout.root,
                model,
                workspace,
                saved.as_deref(),
                &mut layout.session_tab_labels,
            )
        })?;
        layout.closed_session_tab_ids =
            super::kinds::persistence::closed_session_tab_ids(self, workspace);
        layout.focus = self
            .focused_content
            .with_untracked(|focused| {
                focused
                    .as_ref()
                    .filter(|(key, focus)| key == workspace && focus.leaf == layout.active_leaf)
                    .map(|(_, focus)| focus.clone())
            })
            .or({
                Some(LayoutFocus {
                    leaf: layout.active_leaf,
                    target: FocusTarget::Pane,
                })
            });
        Some(layout)
    }

    pub(super) fn restore_dock(
        &self,
        workspace: &WorkspaceKey,
        layout: &DesktopLayout,
    ) -> Result<(), String> {
        let mut tree = topology::restore(layout)?;
        let mut placements = self.placements.get_untracked();
        placements
            .destinations
            .retain(|(key, _), _| key != workspace);
        placements
            .unopened_files
            .retain(|(key, _)| key != workspace);
        let mut browser_urls = self.browser_urls.get_untracked();
        browser_urls.retain(|(key, _), _| key != workspace);
        // Validate the complete payload set before allocating any runtime owner.
        fn validate(
            node: &LayoutNode,
            seen: &mut std::collections::HashSet<octarium_domain::workspace::WorkspaceTabKey>,
        ) -> Result<(), String> {
            match node {
                LayoutNode::Split { first, second, .. } => {
                    validate(first, seen)?;
                    validate(second, seen)?;
                }
                LayoutNode::Leaf { tabs, .. } => {
                    for tab in tabs {
                        let PanelSnapshotInfo::Panel(value) = &tab.info else {
                            return Err("unsupported desktop tab".into());
                        };
                        let payload =
                            match decode_panel_payload(value).map_err(|e| e.to_string())? {
                                DecodedPanelPayload::Known(payload) => payload,
                                // A tab written by a newer host is valid state, not
                                // a corrupt layout: keep the rest of the desktop.
                                DecodedPanelPayload::Unknown { .. } => continue,
                            };
                        if let WorkspacePanelPayload::ManagedTerminal { restore, .. } = &payload
                            && restore.kind().is_none()
                        {
                            return Err(
                                "Saved terminal agent is unsupported; original layout retained"
                                    .into(),
                            );
                        }
                        if !seen.insert(payload.key()) {
                            return Err("duplicate saved desktop tab".into());
                        }
                    }
                }
            }
            Ok(())
        }
        validate(&layout.root, &mut std::collections::HashSet::new())?;
        fn decode(
            state: &ViewState,
            workspace: &WorkspaceKey,
            node: &LayoutNode,
            placements: &mut Placements,
            browser_urls: &mut BrowserUrls,
        ) -> Result<(), String> {
            match node {
                LayoutNode::Split { first, second, .. } => {
                    decode(state, workspace, first, placements, browser_urls)?;
                    decode(state, workspace, second, placements, browser_urls)?;
                }
                LayoutNode::Leaf { id, tabs, selected } => {
                    let destination = placements
                        .destinations
                        .entry((workspace.clone(), LeafId(*id as usize)))
                        .or_default();
                    let mut kept = Vec::new();
                    let mut origins = Vec::new();
                    for (index, tab) in tabs.iter().enumerate() {
                        let PanelSnapshotInfo::Panel(value) = &tab.info else {
                            continue;
                        };
                        let decoded = decode_panel_payload(value).map_err(|e| e.to_string())?;
                        if let DecodedPanelPayload::Known(WorkspacePanelPayload::Browser {
                            id,
                            url: Some(url),
                        }) = &decoded
                        {
                            browser_urls.insert((workspace.clone(), id.clone()), url.clone());
                        }
                        let item = match super::kinds::persistence::decode(
                            state,
                            workspace,
                            decoded,
                            &mut placements.unopened_files,
                        )? {
                            Some(item) => item,
                            None => continue,
                        };
                        if destination.items.contains(&item) {
                            return Err("duplicate saved desktop tab".into());
                        }
                        if let Some(request) = item.as_terminal() {
                            placements.resources.insert(
                                ResourcePlacementId {
                                    workspace: workspace.clone(),
                                    identity: ResourceIdentity::Terminal {
                                        binding_request: request,
                                    },
                                },
                                LeafId(*id as usize),
                            );
                        }
                        kept.push(item);
                        origins.push(index);
                    }
                    destination.items.extend(kept);
                    destination.selected = selected
                        .and_then(|index| origins.iter().position(|origin| *origin == index))
                        .and_then(|index| destination.items.get(index).cloned());
                }
            }
            Ok(())
        }
        decode(
            self,
            workspace,
            &layout.root,
            &mut placements,
            &mut browser_urls,
        )?;
        let mut seen = Vec::new();
        for ((key, _), tabs) in &placements.destinations {
            if key != workspace {
                continue;
            }
            for item in &tabs.items {
                if seen.contains(item) {
                    return Err("duplicate saved desktop tab".into());
                }
                seen.push(item.clone());
            }
        }
        let count = tree.leaves().iter().map(|id| id.0 + 1).max().unwrap_or(1);
        while self.leaves.with_untracked(Vec::len) < count {
            self.append_leaf(LeafId(self.leaves.with_untracked(Vec::len)));
        }
        // Rebind observed identities to the restored logical owners. Keep parked
        // workspace custody intact; never synthesize runtime identities from disk.
        let destinations = placements.destinations.clone();
        placements.resources.retain(|resource, leaf| {
            if &resource.workspace != workspace {
                return true;
            }
            let Some(item) = super::kinds::pane::item(&resource.identity) else {
                // Dock-local placement is rebuilt from the decoded tabs below.
                return false;
            };
            if let Some(((_, owner), _)) = destinations
                .iter()
                .find(|((key, _), tabs)| key == workspace && tabs.items.contains(&item))
            {
                *leaf = *owner;
                true
            } else {
                false
            }
        });
        for ((key, leaf), tabs) in &destinations {
            if key == workspace {
                for id in tabs.items.iter().filter_map(PaneItem::as_browser) {
                    placements.resources.insert(
                        ResourcePlacementId {
                            workspace: workspace.clone(),
                            identity: ResourceIdentity::Dock {
                                kind: "browser",
                                key: id.as_str().to_owned(),
                            },
                        },
                        *leaf,
                    );
                }
            }
        }
        placements
            .canonical
            .retain(|_, resource| placements.resources.contains_key(resource));
        placements.bodies = placements
            .canonical
            .iter()
            .filter_map(|(body, resource)| {
                placements
                    .resources
                    .get(resource)
                    .map(|leaf| (*body, *leaf))
            })
            .collect();
        // Never recycle retired registry indices when restoring a smaller tree.
        tree.reserve_leaf_ids(self.leaves.with_untracked(Vec::len));
        batch(|| {
            self.browser_urls.set(browser_urls);
            super::kinds::persistence::restore_closed_tabs(
                self,
                workspace,
                &layout.closed_session_tab_ids,
            );
            super::kinds::persistence::remember_labels(self, workspace, &layout.session_tab_labels);
            self.placements.set(placements);
            self.topology.set(tree);
            self.restore_leaf_selections(workspace);
        });
        // Restore is an explicit logical open, not a native mount. Admit only
        // after the complete validated layout has been published. The controller
        // retains original launch/attach custody across hydration/reconciliation.
        for tab in seen {
            if let Some(request) = tab.as_terminal()
                && let Some(binding) = self
                    .connection
                    .as_ref()
                    .and_then(|c| c.retained_terminal(request))
                && let Err(error) =
                    binding
                        .controller
                        .launch_once(binding.request, binding.scope, binding.opener)
            {
                // The logical dock has already been restored. A terminal
                // launch failure must not replay it or delay session demand.
                self.model.update(|m| m.error = Some(error));
            }
        }
        Ok(())
    }

    pub(crate) fn collapse_empty_panes(&self, only: Option<LeafId>) {
        let Some(workspace) = self.model.with_untracked(|m| m.selected.clone()) else {
            return;
        };
        let mut tree = self.topology.get_untracked();
        let mut placements = self.placements.get_untracked();
        for id in tree
            .leaves()
            .into_iter()
            .filter(|id| only.is_none_or(|leaf| leaf == *id))
        {
            if tree.leaves().len() <= 1 {
                break;
            }
            if placements
                .destinations
                .get(&(workspace.clone(), id))
                .is_none_or(|tabs| tabs.items.is_empty())
            {
                tree.retire(id);
                placements.destinations.remove(&(workspace.clone(), id));
            }
        }
        batch(|| {
            self.topology.set(tree);
            self.placements.set(placements);
            self.restore_leaf_selections(&workspace);
        });
    }

    fn restore_leaf_selections(&self, workspace: &WorkspaceKey) {
        for id in self.topology.with_untracked(Tiling::leaves) {
            let owner = self.for_leaf(id.0);
            let item = self.placements.with_untracked(|p| {
                p.destinations
                    .get(&(workspace.clone(), id))
                    .and_then(|d| d.selected.clone())
            });
            let restored = item
                .as_ref()
                .is_some_and(|item| super::kinds::restore_selection(&owner, item));
            if !restored {
                owner.selected.set(None);
                owner.primary_surface.set(false);
            }
        }
    }

    /// Pick an existing logical tab without adopting a row, receipt or host.
    /// The ordinary reconciliation path submits the fenced Open when this tab
    /// is selected, including when a later pass retries mailbox pressure.
    pub(super) fn select_unobserved_session_tab(&self, key: &SessionKey) -> bool {
        let leaf = self.leaf_id();
        let workspace = &key.workspace;
        let item = PaneItem::session(key.clone());
        if self.navigation_blocked()
            || self.leaf_close_locked()
            || !self.topology.with_untracked(|tree| tree.contains(leaf))
            || self.dock_session_closed(workspace, key)
            || !self.model.with_untracked(|model| {
                Self::session_restore_service(model, workspace).is_some()
                    && !model.sessions.iter().any(|row| &row.key == key)
            })
        {
            return false;
        }
        let address = (workspace.clone(), leaf);
        if !self.placements.with_untracked(|placements| {
            placements
                .destinations
                .get(&address)
                .is_some_and(|tabs| tabs.items.contains(&item))
        }) {
            return false;
        }
        batch(|| {
            self.placements.update(|placements| {
                placements.destinations.get_mut(&address).unwrap().selected = Some(item);
            });
            self.activate();
            self.selected.set(None);
            self.primary_surface.set(true);
            self.selection_revision.update(|revision| *revision += 1);
        });
        self.reconcile_dock_tabs();
        true
    }

    /// Reconcile logical tabs. Only selected missing sessions need an Open;
    /// native host admission still waits for an observed row.
    pub(crate) fn reconcile_dock_tabs(&self) {
        if self.navigation_blocked() || !self.closes.with_untracked(|q| q.requests.is_empty()) {
            return;
        }
        self.model.with_untracked(|model| {
            if matches!(model.status, Status::Observing)
                && let Some(workspace) = model.selected.as_ref()
            {
                self.reconcile_observed_dock_tabs(model, workspace);
            }
        });
    }

    fn reconcile_observed_dock_tabs(&self, model: &Model, workspace: &WorkspaceKey) {
        let tree = self.topology.get_untracked();
        let (active, leaves) = (tree.active(), tree.leaves());
        let next = self.placements.with_untracked(|current| {
            if let Some(connection) = &self.connection {
                self.request_selected_session_restores(
                    model,
                    workspace,
                    &leaves,
                    current,
                    |request, service, key| {
                        // Full mailbox: retry on the next pass. The mailbox
                        // and worker deduplicate admitted attempts.
                        let _ =
                            connection
                                .sessions()
                                .restore(request, service.clone(), key.clone());
                    },
                );
            }
            self.stage_dock_placements(model, workspace, active, &leaves, current)
        });
        if let Some(next) = next {
            batch(|| {
                self.placements.set(next);
                self.restore_leaf_selections(workspace);
            });
        }
        self.restore_selected_hosts(workspace, leaves);
    }

    fn session_restore_service<'a>(
        model: &'a Model,
        workspace: &WorkspaceKey,
    ) -> Option<&'a ServiceId> {
        let (service, selected) = model.observed_scope()?;
        (matches!(model.status, Status::Observing)
            && selected == workspace
            && service.backend == workspace.backend
            && service.epoch != 0)
            .then_some(service)
    }

    fn request_selected_session_restores(
        &self,
        model: &Model,
        workspace: &WorkspaceKey,
        leaves: &[LeafId],
        placements: &Placements,
        mut request: impl FnMut(u64, &ServiceId, &SessionKey),
    ) {
        let Some(service) = Self::session_restore_service(model, workspace) else {
            return;
        };
        for ((owner, leaf), tabs) in &placements.destinations {
            if owner == workspace
                && leaves.contains(leaf)
                && let Some(key) = tabs.selected.as_ref().and_then(PaneItem::as_session)
                && &key.workspace == workspace
                && !model.sessions.iter().any(|row| &row.key == key)
                && !self.dock_session_closed(workspace, key)
            {
                request(model.request, service, key);
            }
        }
    }

    fn stage_dock_placements(
        &self,
        model: &Model,
        workspace: &WorkspaceKey,
        active: LeafId,
        leaves: &[LeafId],
        current: &Placements,
    ) -> Option<Placements> {
        let mut next = Cow::Borrowed(current);
        let mut changed = false;
        // Use borrowed identity keys on the steady path. If this pass changes
        // placement, use the staged map for subsequent exact lookups instead.
        let mut current_receipts = None;
        // During the first send, the correlated creation receipt, not the
        // first observed row, chooses which session owns the handoff.
        let select_default = !self.first_send_waiting_for_session(model);
        for row in &model.sessions {
            let is_tab = |item: &PaneItem| item.as_session() == Some(&row.key);
            // Only the adapter's exact-source verdict can remove a stale tab.
            // NotOpen, a missing snapshot, disconnect and read failures cannot.
            if &row.key.workspace == workspace
                && model.service.is_some()
                && row.incarnation.is_some()
                && row.generation.is_none()
                && matches!(row.state, octarium_domain::RuntimeState::Dormant)
                && row.composer.durable_revision.is_some()
                && row.composer.all_drafts_empty
                && row.composer.text.is_empty()
                && row.composer.attachments.is_empty()
                && row.composer.images.is_empty()
                && !row.composer.pending
                && !self
                    .session_hosts()
                    .iter()
                    .any(|host| host.id.key == row.key && host.composer.retention_pending())
                && row.history_error.as_ref().is_some_and(|error| {
                    error.code == octarium_api::ErrorCode::SourceMissing
                        && matches!(error.resource.as_deref(),
                            Some(octarium_api::identity::ResourceKey::Session(key)) if key == &row.key)
                })
            {
                let matches_resource = |resource: &ResourcePlacementId| {
                    matches!(&resource.identity, ResourceIdentity::Session { key, .. } if key == &row.key)
                };
                let has_tab = next.destinations.iter().any(|((key, _), tabs)| {
                    key == workspace && (tabs.items.iter().any(is_tab) || tabs.selected.as_ref().is_some_and(is_tab))
                });
                if has_tab || next.resources.keys().any(matches_resource) {
                    let next = next.to_mut();
                    for ((key, _), tabs) in &mut next.destinations {
                        if key != workspace {
                            continue;
                        }
                        let before = tabs.items.len();
                        tabs.items.retain(|known| !is_tab(known));
                        changed |= before != tabs.items.len();
                        if tabs.selected.as_ref().is_some_and(is_tab) {
                            tabs.selected = tabs.items.first().cloned();
                        }
                    }
                    next.resources.retain(|resource, _| !matches_resource(resource));
                }
                if !self.dock_session_closed(workspace, &row.key) {
                    self.closed_tabs.update(|closed| {
                        closed.push((workspace.clone(), PaneItem::session(row.key.clone())));
                    });
                }
                self.close_session_host(&row.key, row.incarnation);
                continue;
            }
            if self.dock_session_closed(workspace, &row.key) {
                continue;
            }
            let located = next.destinations.iter().find_map(|((key, leaf), tabs)| {
                (key == workspace && leaves.contains(leaf) && tabs.items.iter().any(is_tab))
                    .then_some((*leaf, tabs.selected.is_none()))
            });
            let leaf = located.map_or(active, |(leaf, _)| leaf);
            let exact_in_current = matches!(next, Cow::Borrowed(_))
                && current_receipts
                    .get_or_insert_with(|| dock_receipts(current, workspace, model))
                    .contains(&(
                        &row.key,
                        row.incarnation,
                        row.generation,
                        row.revision,
                        leaf,
                    ));
            if located.is_none() || (select_default && located.is_some_and(|(_, empty)| empty)) {
                let tabs = next
                    .to_mut()
                    .destinations
                    .entry((workspace.clone(), leaf))
                    .or_default();
                if !tabs.items.iter().any(is_tab) {
                    tabs.items.push(PaneItem::session(row.key.clone()));
                    changed = true;
                }
                if select_default && tabs.selected.is_none() {
                    tabs.selected = Some(PaneItem::session(row.key.clone()));
                    changed = true;
                }
            }
            if !exact_in_current {
                let resource = ResourcePlacementId {
                    workspace: workspace.clone(),
                    identity: ResourceIdentity::Session {
                        authority_request: model.request,
                        key: row.key.clone(),
                        service: model.service.clone(),
                        incarnation: row.incarnation,
                        generation: row.generation,
                        revision: row.revision,
                    },
                };
                if next.resources.get(&resource) != Some(&leaf) {
                    next.to_mut().place_resource(resource, leaf);
                    changed = true;
                }
            }
        }
        changed.then(|| next.into_owned())
    }

    pub(super) fn dock_session_closed(
        &self,
        workspace: &WorkspaceKey,
        session: &SessionKey,
    ) -> bool {
        self.closed_tabs.with_untracked(|closed| {
            closed
                .iter()
                .any(|(key, item)| key == workspace && item.as_session() == Some(session))
        })
    }

    fn restore_selected_hosts(&self, workspace: &WorkspaceKey, leaves: Vec<LeafId>) {
        // Only the selected tab needs a native host; background tabs stay logical.
        for id in leaves {
            let owner = self.for_leaf(id.0);
            if let Some(item) = Pane::snapshot_selection(&owner) {
                super::kinds::restore_host(&owner, &item, workspace);
            }
        }
    }
}
