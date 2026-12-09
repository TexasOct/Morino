//! Window-owned workspace layouts. Disk contains logical tabs, never runtime receipts.
#[cfg(test)]
mod tests;
use std::{
    borrow::Cow,
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

use nsh_core::prelude::*;
use octarium_api::{SessionKey, WorkspaceKey};
use octarium_domain::workspace::{
    DesktopLayout, FocusTarget, LayoutFocus, LayoutNode, SessionTabLabels, WorkspacePanelPayload,
    encode_panel_snapshot, encode_panel_snapshot_raw,
};
use octarium_ui_plugin_wire::ExternalPayload;
use octarium_ui_window::window::tab::SavedPayload;

use octarium_ui_sessions::{
    reading::row::SessionRow,
    window::tab::saved::{RestoreAction, SavedTabRestore},
};

use octarium_ui_settings::preferences::LocalStateHandle;
use octarium_ui_store::ClientStore;
use octarium_ui_window::window::layout as topology;

use super::{
    LeafId, Status, Tiling, ViewState,
    model::Model,
    pane::{
        item::PaneItem,
        placement::{Placements, ResourceIdentity, ResourcePlacementId},
        projection::Pane,
    },
};
use octarium_ui_workspace::controller::{WorkspaceController, content::ContentLayout};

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

#[derive(Default)]
struct Retained {
    publication: topology::RestorePublication<WorkspaceKey>,
    content: Option<ContentLayout>,
    controller: WorkspaceController,
    saves: topology::LayoutSaveSchedule,
    startup: octarium_ui_workspace::selection::StartupSelection,
    terminal_hints_loaded: bool,
}
impl Retained {
    fn restore_observed(
        &mut self,
        state: &ViewState,
        store: &ClientStore,
        workspace: &WorkspaceKey,
        request: u64,
    ) -> Result<(), String> {
        if self.publication.matches(workspace, request) {
            return Ok(());
        }
        if let Err(error) = self.capture(store) {
            // A stale layout CAS must not block workspace navigation.
            state.model.update(|m| m.error = Some(error));
            self.saves.discard_pending();
        }
        let content = ContentLayout::read(store, workspace);
        let layout = content.desktop()?;
        state.restore_dock(workspace, &layout)?;
        state.focused_content.set(None);
        self.publication.applied(workspace, request, &layout);
        self.saves.restored(layout);
        self.content = Some(content);
        Ok(())
    }

    fn snapshot(&self, state: &ViewState, workspace: &WorkspaceKey) -> Option<DesktopLayout> {
        let mut layout = state.try_dock_snapshot(workspace)?;
        // Retain the latest labels across row-less publications, even before
        // the debounced checkpoint reaches disk.
        super::tabs::persistence::remember_labels(state, workspace, &layout.session_tab_labels);
        // Mounting a native target and its focus acknowledgement are asynchronous.
        // A temporary pane fallback must not overwrite the saved content target.
        self.publication.preserve_focus(
            &mut layout,
            state.focused_content.with_untracked(Option::is_some),
        );
        Some(layout)
    }

    fn capture(&mut self, store: &ClientStore) -> Result<(), String> {
        let Some(_) = self.publication.workspace() else {
            return Ok(());
        };
        self.saves.commit(|layout| {
            self.content
                .as_mut()
                .ok_or("No restored workspace layout")?
                .commit(&mut self.controller, store, layout)
        })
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

    #[cfg(all(
        target_os = "macos",
        any(feature = "ota-preview", target_arch = "aarch64")
    ))]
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
        if let Some(local) = &local {
            self.install_file_tree_preferences(local.clone());
        }
        let retained = Rc::new(RefCell::new(Retained::default()));
        let checkpoint_state = self.clone();
        let checkpoint_retained = retained.clone();
        let checkpoint_local = store.clone();
        *self.layout_checkpoint.borrow_mut() = Some(Rc::new(move |for_install| {
            let mut retained = checkpoint_retained.borrow_mut();
            let selected_matches = checkpoint_state.model.with_untracked(|model| {
                model.selected.as_ref() == retained.publication.workspace()
            });
            if !selected_matches {
                return if for_install {
                    Err("Workspace layout is still being restored".into())
                } else {
                    Ok(())
                };
            }
            if let Some(workspace) = retained.publication.workspace() {
                if let Some(layout) = retained.snapshot(&checkpoint_state, workspace) {
                    retained.saves.checkpoint(layout, Instant::now());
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
            if let Some(workspace) = retained.publication.workspace()
                && final_state
                    .model
                    .with_untracked(|model| model.selected.as_ref() == Some(workspace))
                && let Some(layout) = retained.snapshot(&final_state, workspace)
            {
                retained.saves.checkpoint(layout, Instant::now());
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
        // Restore in the accepted observation frame so selected leaves can
        // request detail before the save tick.
        *self.restore_observed_layout.borrow_mut() = Some(Rc::new(move |state| {
            if state.navigation_blocked() || !state.closes.with_untracked(|q| q.requests.is_empty())
            {
                return;
            }
            let Some((workspace, request)) = state.model.with_untracked(|model| {
                model
                    .workspace_observation()
                    .map(|(request, workspace, _)| (workspace.clone(), request))
            }) else {
                return;
            };
            let mut retained = restoring.borrow_mut();
            if retained.publication.matches(&workspace, request) {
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
            let (selected, observation_request, startup_selection) =
                state.model.with_untracked(|model| {
                    if !retained.terminal_hints_loaded && !model.workspaces.is_empty() {
                        if let Some(terminal) = state
                            .connection
                            .as_ref()
                            .and_then(|c| c.feature::<crate::nsh::window::TerminalHandle>())
                        {
                            for row in &model.workspaces {
                                terminal.restore_saved_binding(
                                    row.key.clone(),
                                    ContentLayout::read(&store, &row.key).panes(),
                                );
                            }
                        }
                        retained.terminal_hints_loaded = true;
                    }
                    let startup_selection = retained.startup.observe(
                        model.selected.is_some()
                            || state.explicit_workspace_navigation.get_untracked(),
                        navigation
                            .as_ref()
                            .map(|navigation| navigation.active_workspace.as_ref()),
                        |saved| startup_workspace_present(model, saved),
                    );
                    (
                        model.selected.clone(),
                        model.workspace_observation().map(|(request, _, _)| request),
                        startup_selection,
                    )
                });
            if let Some(saved) = startup_selection {
                drop(retained);
                if let Some(terminal) = state
                    .connection
                    .as_ref()
                    .and_then(|c| c.feature::<crate::nsh::window::TerminalHandle>())
                {
                    terminal.restore_saved_binding(
                        saved.clone(),
                        ContentLayout::read(&store, &saved).panes(),
                    );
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
            if retained.publication.workspace() != selected.as_ref()
                && let Err(error) = retained.capture(&store)
            {
                // A superseded window must not retry its stale CAS forever or block navigation.
                state.model.update(|m| m.error = Some(error));
                retained.saves.discard_pending();
            }
            let (Some(workspace), Some(request)) = (selected, observation_request) else {
                return;
            };
            if let Err(error) = retained.restore_observed(&state, &store, &workspace, request) {
                state.model.update(|m| m.error = Some(error));
                return;
            }
            if navigation.is_some()
                && let Some(local) = &local
                && let Err(error) = retained
                    .publication
                    .save_navigation(|workspace| local.save_active_workspace(workspace.clone()))
            {
                state.model.update(|m| m.error = Some(error));
            }
            state.reconcile_dock_tabs();
            retained.publication.restore_focus(
                state.topology.with_untracked(|tree| tree.active().0 as u32),
                state.focused_content.with_untracked(Option::is_some),
                |focus| state.restore_content_focus(&workspace, focus),
            );
            let Some(layout) = retained.snapshot(&state, &workspace) else {
                return;
            };
            if retained.saves.observe(layout, Instant::now())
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
            workspace: &WorkspaceKey,
            labels: &mut SessionTabLabels,
        ) -> Option<()> {
            match node {
                LayoutNode::Split { first, second, .. } => {
                    fill(state, first, workspace, labels)?;
                    fill(state, second, workspace, labels)?;
                }
                LayoutNode::Leaf { id, tabs, selected } => {
                    let (items, active_tab) = Pane::snapshot_tabs(&state.for_leaf(*id as usize));
                    *selected = active_tab
                        .and_then(|item| items.iter().position(|i| i == &item))
                        .or_else(|| (!items.is_empty()).then_some(0));
                    *tabs = items
                        .iter()
                        .map(|item| {
                            match super::tabs::persistence::encode(state, workspace, item, labels)?
                            {
                                SavedPayload::Known(payload) => {
                                    Some(encode_panel_snapshot(&payload))
                                }
                                SavedPayload::Raw { kind, payload } => {
                                    // Refuse an envelope the restore path would reject,
                                    // so a plugin cannot grow the layout file.
                                    serde_json::from_value::<ExternalPayload>(payload.clone())
                                        .ok()
                                        .filter(|envelope| envelope.validate().is_ok())
                                        .map(|_| encode_panel_snapshot_raw(&kind, payload))
                                }
                            }
                        })
                        .collect::<Option<Vec<_>>>()?;
                }
            }
            Some(())
        }
        fill(
            self,
            &mut layout.root,
            workspace,
            &mut layout.session_tab_labels,
        )?;
        layout.closed_session_tab_ids =
            super::tabs::persistence::closed_session_tab_ids(self, workspace);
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
        let mut placements = self.placements.get_untracked();
        placements
            .destinations
            .retain(|(key, _), _| key != workspace);
        placements
            .unopened_files
            .retain(|(key, _)| key != workspace);
        let mut browser_urls = self.browser_window().urls.get_untracked();
        browser_urls.retain(|(key, _), _| key != workspace);
        let topology::DockRestore { mut tree, leaves } =
            topology::restore_for_dock(layout, |panel| match panel {
                topology::SavedPanel::Known(payload) => {
                    if let WorkspacePanelPayload::Browser { id, url: Some(url) } = &payload {
                        browser_urls.insert((workspace.clone(), id.clone()), url.clone());
                    }
                    super::tabs::persistence::decode(
                        self,
                        workspace,
                        payload,
                        &mut placements.unopened_files,
                    )
                }
                // A plugin's tab: the window keeps the envelope and mounts it
                // through the kind registered for its id.
                topology::SavedPanel::External(payload) => Ok(PaneItem::external(payload)),
            })?;
        let mut restored_terminals = Vec::new();
        for (leaf, tabs) in leaves {
            for request in tabs.items.iter().filter_map(PaneItem::as_terminal) {
                placements.resources.insert(
                    ResourcePlacementId {
                        workspace: workspace.clone(),
                        identity: ResourceIdentity::Terminal {
                            binding_request: request,
                        },
                    },
                    leaf,
                );
                restored_terminals.push(request);
            }
            placements
                .destinations
                .insert((workspace.clone(), leaf), tabs);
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
            let Some(item) = super::tabs::pane::item(&resource.identity) else {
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
                                kind: octarium_ui_plugin_wire::KindId::from_static("browser"),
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
            self.browser_window().urls.set(browser_urls);
            super::tabs::persistence::restore_closed_tabs(
                self,
                workspace,
                &layout.closed_session_tab_ids,
            );
            super::tabs::persistence::remember_labels(self, workspace, &layout.session_tab_labels);
            self.placements.set(placements);
            self.topology.set(tree);
            self.restore_leaf_selections(workspace);
        });
        // Restore is an explicit logical open, not a native mount. Admit only
        // after the complete validated layout has been published. The controller
        // retains original launch/attach custody across hydration/reconciliation.
        for request in restored_terminals {
            if let Some(binding) = self
                .connection
                .as_ref()
                .and_then(|c| c.feature::<crate::nsh::window::TerminalHandle>())
                .and_then(|t| t.retained(request))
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
        let rows = octarium_ui_sessions::store::rows(&self.stores);
        if self.navigation_blocked()
            || self.leaf_close_locked()
            || !self.topology.with_untracked(|tree| tree.contains(leaf))
            || !self.model.with_untracked(|model| {
                Self::register_saved_tab_restore(model, workspace, &rows).is_some_and(|restore| {
                    restore
                        .selected(key, || self.dock_session_closed(workspace, key))
                        .is_some()
                })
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
        let rows = octarium_ui_sessions::store::rows(&self.stores);
        self.model.with_untracked(|model| {
            if matches!(model.status, Status::Observing)
                && let Some(workspace) = model.selected.as_ref()
            {
                self.reconcile_observed_dock_tabs(model, workspace, &rows);
            }
        });
    }

    fn reconcile_observed_dock_tabs(
        &self,
        model: &Model,
        workspace: &WorkspaceKey,
        rows: &[SessionRow],
    ) {
        let tree = self.topology.get_untracked();
        let (active, leaves) = (tree.active(), tree.leaves());
        let next = self.placements.with_untracked(|current| {
            if let Some(sessions) = self
                .connection
                .as_ref()
                .and_then(|connection| connection.feature::<super::SessionsHandle>())
            {
                self.request_selected_session_restores(
                    model,
                    workspace,
                    &leaves,
                    current,
                    rows,
                    |action| {
                        // Full mailbox: retry on the next pass. The mailbox
                        // and worker deduplicate admitted attempts.
                        let _ = action.submit(sessions.mailbox());
                    },
                );
            }
            self.stage_dock_placements(model, workspace, active, &leaves, current, rows)
        });
        if let Some(next) = next {
            batch(|| {
                self.placements.set(next);
                self.restore_leaf_selections(workspace);
            });
        }
        self.restore_selected_hosts(workspace, leaves);
    }

    fn register_saved_tab_restore<'a>(
        model: &'a Model,
        workspace: &'a WorkspaceKey,
        rows: &'a [SessionRow],
    ) -> Option<SavedTabRestore<'a>> {
        SavedTabRestore::register(
            workspace,
            model.request,
            matches!(model.status, Status::Observing)
                .then(|| model.observed_scope())
                .flatten(),
            rows,
        )
    }

    fn request_selected_session_restores(
        &self,
        model: &Model,
        workspace: &WorkspaceKey,
        leaves: &[LeafId],
        placements: &Placements,
        rows: &[SessionRow],
        mut request: impl FnMut(RestoreAction<'_, '_>),
    ) {
        let Some(restore) = Self::register_saved_tab_restore(model, workspace, rows) else {
            return;
        };
        for ((owner, leaf), tabs) in &placements.destinations {
            if owner == workspace
                && leaves.contains(leaf)
                && let Some(key) = tabs.selected.as_ref().and_then(PaneItem::as_session)
                && let Some(action) =
                    restore.selected(key, || self.dock_session_closed(workspace, key))
            {
                request(action);
            }
        }
    }

    fn stage_dock_placements(
        &self,
        _model: &Model,
        workspace: &WorkspaceKey,
        active: LeafId,
        leaves: &[LeafId],
        current: &Placements,
        rows: &[SessionRow],
    ) -> Option<Placements> {
        // During the first send, the correlated creation receipt, not the
        // first observed row, chooses which session owns the handoff.
        let _ = rows;
        let select_default = !self.first_send_waiting_for_session();
        let mut next = Cow::Borrowed(current);
        let changed = octarium_ui_window::window::reconcile::stage(
            &mut next,
            workspace,
            active,
            leaves,
            select_default,
            crate::nsh::window::kinds::observed(self, workspace),
            |item| {
                self.closed_tabs
                    .update(|closed| closed.push((workspace.clone(), item)))
            },
        );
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
