//! Leaf-local navigation with shared canonical placement and real-close custody.
use nsh_core::prelude::*;
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_window::plugin::TabItem;
use octarium_ui_window::window::close::{CloseKind, ClosePhase, ClosePrompt};

use super::placement::{Destinations, Placements, ResourcePlacementId};
use crate::nsh::window::feature_states;
use crate::nsh::window::{ViewState, closing::CloseCapture, kinds};

/// Evaluates all tabs in a pane to decide whether closing the whole pane needs confirmation.
fn assess_leaf_close(state: &ViewState, items: &[TabItem]) -> CloseKind {
    if items.is_empty() {
        return CloseKind::Direct;
    }
    if items.len() == 1 {
        return kinds::close_requirement(state, &items[0]);
    }
    let summary = kinds::close_rows(state, Some(items));
    if summary.is_empty() {
        return CloseKind::Direct;
    }
    CloseKind::Confirm(
        ClosePrompt::new(
            UiText::message(MessageId::WorkspaceClosePaneConfirm),
            UiText::message(MessageId::WorkspaceCloseExplanation),
        )
        .with_confirm_label(UiText::message(MessageId::WorkspaceClosePaneConfirm))
        .with_danger(true)
        .with_icon("triangle-alert")
        .with_items(summary),
    )
}

#[derive(Clone)]
pub(crate) struct Pane {
    state: ViewState,
    items: Memo<Vec<TabItem>>,
    selected: Memo<Option<TabItem>>,
    #[cfg(test)]
    evaluations: std::rc::Rc<std::cell::Cell<(usize, usize)>>,
}

impl Pane {
    pub(crate) fn new(state: &ViewState) -> Self {
        #[cfg(test)]
        let evaluations = std::rc::Rc::new(std::cell::Cell::new((0, 0)));
        #[cfg(test)]
        let item_evaluations = evaluations.clone();
        #[cfg(test)]
        let selection_evaluations = evaluations.clone();
        #[cfg(test)]
        PANE_CONSTRUCTIONS.set(PANE_CONSTRUCTIONS.get() + 1);

        let placements = state.placements;
        let workspace = state.selected_workspace;
        let id = state.leaf_id();
        let surface = state.primary_surface;
        let primaries = state.clone();
        let primary_selection = state.clone();
        // Receipt revisions update resource placement without changing logical tabs.
        let destination = computed(move || {
            let workspace = workspace.get()?;
            placements.with(|p| p.destinations.get(&(workspace, id)).cloned())
        });
        let items = computed(move || {
            #[cfg(test)]
            {
                let (items, selected) = item_evaluations.get();
                item_evaluations.set((items + 1, selected));
            }
            let items: Vec<TabItem> = destination.with(|d| {
                d.as_ref()
                    .map(|d| d.items.iter().filter_map(kinds::pane_item).collect())
                    .unwrap_or_default()
            });
            let primary = kinds::primary(&primaries, workspace.get().as_ref());
            Self::tab_items(items, primary)
        });
        let selected = computed(move || {
            #[cfg(test)]
            {
                let (items, selected) = selection_evaluations.get();
                selection_evaluations.set((items, selected + 1));
            }
            let logical = || {
                destination.with(|d| {
                    d.as_ref()
                        .and_then(|d| d.selected.as_ref())
                        .and_then(kinds::pane_item)
                })
            };
            if surface.get() {
                return kinds::primary(&primary_selection, None).or_else(|| {
                    logical().filter(|item| kinds::is_primary(&primary_selection, &item.kind()))
                });
            }
            logical()
        });
        Self {
            state: state.clone(),
            items,
            selected,
            #[cfg(test)]
            evaluations,
        }
    }
    /// The primary tab is always present in its leaf; which tab that is comes
    /// from the registered primary kind.
    fn tab_items(mut items: Vec<TabItem>, primary: Option<TabItem>) -> Vec<TabItem> {
        if let Some(item) = primary
            && !items.contains(&item)
        {
            items.insert(0, item);
        }
        items
    }

    /// A checkpoint can run after the source tab has unmounted during its own
    /// drag listener. Read retained state without allocating owner-scoped memos.
    pub(in crate::nsh::window) fn snapshot_tabs(
        state: &ViewState,
    ) -> (Vec<TabItem>, Option<TabItem>) {
        let workspace = state.selected_workspace.get_untracked();
        let Destinations { items, selected } = state.placements.with_untracked(|p| {
            workspace
                .as_ref()
                .and_then(|workspace| {
                    p.destinations
                        .get(&(workspace.clone(), state.leaf_id()))
                        .cloned()
                })
                .unwrap_or_default()
        });
        let primary = kinds::primary(state, workspace.as_ref());
        let items: Vec<TabItem> = items.iter().filter_map(kinds::pane_item).collect();
        let selected = selected.as_ref().and_then(kinds::pane_item);
        let items = Self::tab_items(items, primary.clone());
        let mut selected = if state.primary_surface.get_untracked() {
            primary
                .clone()
                .filter(|item| items.contains(item))
                .or_else(|| selected.filter(|item| kinds::is_primary(state, &item.kind())))
        } else {
            selected
        };
        // A transient tab must not become the restored selection: fall back to
        // the primary tab, then to the last tab.
        if selected.as_ref().is_some_and(|item| !items.contains(item)) {
            selected = primary
                .filter(|item| items.contains(item))
                .or_else(|| items.last().cloned());
        }
        (items, selected)
    }

    /// Read the selection for reconciliation without creating memos or cloning the tab list.
    pub(in crate::nsh::window) fn snapshot_selection(state: &ViewState) -> Option<TabItem> {
        let primary_surface = state.primary_surface.get_untracked();
        let workspace = state.selected_workspace.get_untracked()?;
        if primary_surface && let Some(item) = kinds::primary(state, Some(&workspace)) {
            return Some(item);
        }
        state.placements.with_untracked(|p| {
            p.destinations
                .get(&(workspace, state.leaf_id()))
                .and_then(|d| d.selected.as_ref())
                .and_then(kinds::pane_item)
                .filter(|item| !primary_surface || kinds::is_primary(state, &item.kind()))
        })
    }

    pub(crate) fn items(&self) -> Memo<Vec<TabItem>> {
        self.items
    }

    pub(crate) fn selected(&self) -> Memo<Option<TabItem>> {
        self.selected
    }

    pub(crate) fn select(&self, item: TabItem) {
        if self.state.navigation_blocked() || !self.items.with(|items| items.contains(&item)) {
            return;
        }
        // Selecting a tab runs its feature's own hook; features with none keep
        // the window's generic navigation.
        if !kinds::select(&self.state, &item)
            && let Some(next) = self.plan_navigation(item.clone())
        {
            self.publish_navigation(next);
        }
    }

    pub(crate) fn open_terminal(&self) {
        self.open_terminal_kind(None);
    }

    /// Bring one retained terminal tab to this leaf and focus it.
    pub(crate) fn select_terminal_binding(&self, request: u64) {
        let item = octarium_ui_terminal::kernel::TerminalTabs::item(request, None);
        if let Some(next) = self.plan_navigation(item) {
            self.publish_navigation(next);
            self.launch_idle_terminal(request);
            self.state.request_terminal_focus(request);
        }
    }

    pub(crate) fn open_agent(&self, kind: octarium_domain::workspace::TerminalAgentKind) {
        self.open_terminal_kind(Some(kind));
    }

    pub(crate) fn open_terminal_kind(
        &self,
        agent: Option<octarium_domain::workspace::TerminalAgentKind>,
    ) {
        if self.state.navigation_blocked() || self.state.leaf_close_locked() {
            return;
        }
        let Some(connection) = &self.state.connection else {
            return;
        };
        let model = self.state.model.get_untracked();
        if !self
            .state
            .topology
            .with_untracked(|tree| tree.contains(self.state.leaf_id()))
            || !matches!(model.status, crate::nsh::window::model::Status::Observing)
        {
            return;
        }
        let Some(terminal) = connection.feature::<crate::nsh::window::TerminalHandle>() else {
            return;
        };
        if let Err(error) =
            terminal
                .admission()
                .open(model.request, model.selected.as_ref(), agent, |request| {
                    let Some(next) = self.plan_navigation(
                        octarium_ui_terminal::kernel::TerminalTabs::item(request, None),
                    ) else {
                        return false;
                    };
                    self.publish_navigation(next);
                    self.state.request_terminal_focus(request);
                    true
                })
        {
            self.state.model.update(|m| m.error = Some(error));
        }
    }

    pub(in crate::nsh::window) fn launch_idle_terminal(&self, request: u64) {
        use octarium_ui_terminal::view::TerminalTabState;
        if let Some(binding) = self
            .state
            .connection
            .as_ref()
            .and_then(|c| c.feature::<crate::nsh::window::TerminalHandle>())
            .and_then(|t| t.retained(request))
        {
            if let Err(error) = binding.launch_if_idle() {
                self.state.model.update(|m| m.error = Some(error));
            }
        } else if let Some(projection) = feature_states()
            .terminal()
            .mounts()
            .projections()
            .with_untracked(|p| p.get(&request).cloned())
            && projection.state.get_untracked() == TerminalTabState::NotStarted
            && projection.actions.can_launch.get_untracked()
        {
            (projection.actions.launch)();
        }
    }

    #[cfg(test)]
    pub(crate) fn open(&self, item: TabItem) {
        self.state.restore_pane_item(item);
    }

    pub(crate) fn publish_navigation(&self, next: Placements) {
        self.state.publish_pane_navigation(next);
    }
    pub(crate) fn plan_navigation(&self, item: TabItem) -> Option<Placements> {
        self.state.plan_pane_navigation(item)
    }

    #[cfg(test)]
    pub(crate) fn open_file(&self, item: TabItem) {
        if item.kind() == "file" {
            self.open(item);
        }
    }

    #[cfg(test)]
    pub(crate) fn open_terminal_binding(&self, request: u64) {
        self.open(octarium_ui_terminal::kernel::TerminalTabs::item(
            request, None,
        ));
    }
}

impl ViewState {
    /// Reconcile retained placement without launching or requesting native focus.
    pub(in crate::nsh::window) fn restore_pane_item(&self, item: TabItem) {
        if let Some(next) = self.plan_pane_navigation(item) {
            self.publish_pane_navigation(next);
        }
    }
    pub(in crate::nsh::window) fn publish_pane_navigation(&self, next: Placements) {
        batch(|| {
            self.placements.set(next);
            self.activate();
            self.primary_surface.set(false);
        });
    }
    /// Pure preflight/plan. No editor command or placement mutation precedes it.
    pub(in crate::nsh::window) fn plan_pane_navigation(&self, item: TabItem) -> Option<Placements> {
        if self.navigation_blocked() || self.leaf_close_locked() {
            return None;
        }
        let workspace = self.model.with_untracked(|m| m.selected.clone())?;
        let id = self.leaf_id();
        if !self.topology.with_untracked(|t| t.contains(id)) {
            return None;
        }
        // A native body id is a client mechanism; the kind only names which
        // body it grows into. Kinds without one render inside the dock.
        let host = kinds::native_body(self, &item.kind());
        // A merge key makes an open retarget the existing window instead of
        // duplicating it (one Git window per scope).
        let merge = kinds::merge_key(self, &item);
        // File bodies are independently retained. Move only this logical file,
        // including stale incarnations, rather than its workspace's other tabs.
        let kernel_item = item.clone();
        let moves_item = |candidate: &TabItem| {
            let Some(known) = kinds::pane_item(candidate) else {
                return false;
            };
            if let Some(key) = &merge {
                known.kind() == item.kind() && kinds::merge_key(self, &known).as_ref() == Some(key)
            } else if super::tabs::pane::is_resource_tab(self, &kernel_item) {
                candidate == &kernel_item
            } else {
                host.is_some_and(|host| kinds::native_body(self, &known.kind()) == Some(host))
            }
        };
        let moves_resource = |resource: &octarium_ui_window::plugin::ResourceId| {
            super::tabs::pane::item_owns_resource(self, &kernel_item, resource)
        };
        // Plan the complete workspace-local transfer before changing anything.
        let mut next = self.placements.get_untracked();
        let mut origins = Vec::new();
        for ((known_workspace, leaf), known) in &next.destinations {
            if known_workspace == &workspace && known.items.iter().any(moves_item) {
                origins.push(*leaf);
            }
        }
        for (resource, leaf) in &next.resources {
            if resource.workspace == workspace && moves_resource(&resource.resource) {
                origins.push(*leaf);
            }
        }
        if origins
            .iter()
            .any(|leaf| self.for_leaf(leaf.0).leaf_close_locked())
            || self.closes.with_untracked(|q| {
                q.requests.iter().any(|r| {
                    r.capture.background.iter().any(|resource| {
                        resource.workspace == workspace && moves_resource(&resource.resource)
                    }) || r.capture.workspace.as_ref() == Some(&workspace)
                        && r.capture
                            .resources
                            .iter()
                            .any(|(_, identity)| moves_resource(identity))
                })
            })
        {
            return None;
        }
        let resource = self
            .model
            .with_untracked(|_| super::tabs::pane::identity(self, &item))
            .map(|resource| ResourcePlacementId {
                workspace: workspace.clone(),
                resource,
            });
        // Move tabs/resources atomically, but never reparent the mounted native body.
        let mut moved = Vec::new();
        for ((known_workspace, leaf), known) in &mut next.destinations {
            if known_workspace != &workspace || *leaf == id {
                continue;
            }
            known.items.retain(|candidate| {
                if moves_item(candidate) {
                    moved.push(candidate.clone());
                    false
                } else {
                    true
                }
            });
            if known
                .selected
                .as_ref()
                .is_some_and(|s| !known.items.contains(s))
            {
                known.selected = None;
            }
        }
        for (resource, owner) in &mut next.resources {
            if resource.workspace == workspace && moves_resource(&resource.resource) {
                *owner = id;
            }
        }
        if let Some(resource) = resource {
            next.place_resource(resource.clone(), id);
            if let Some(host) = host {
                next.canonical.insert(host, resource);
            }
        }
        if let Some(host) = host {
            next.bodies.insert(host, id);
        }
        let known = next.destinations.entry((workspace, id)).or_default();
        // A merge-retarget also supersedes the tab it replaces in this leaf, so
        // showing another commit of the same Git window switches that window in
        // place instead of appending a second tab. A tab that is already placed
        // is never reordered by opening it again.
        let kernel_item = item.clone();
        let retired = known
            .items
            .iter()
            .position(|candidate| candidate != &kernel_item && moves_item(candidate));
        if let Some(index) = retired {
            known.items[index] = kernel_item.clone();
        }
        moved.push(kernel_item.clone());
        for candidate in moved {
            if !known.items.contains(&candidate) {
                known.items.push(candidate);
            }
        }
        known.selected = Some(kernel_item);
        Some(next)
    }
}

impl Pane {
    /// Shared ×, menu and keyboard entry. Evaluates each tab's own state to
    /// decide whether secondary confirmation is required.
    pub(crate) fn close(&self, item: &TabItem) {
        if self.close_local(item) {
            return;
        }
        if kinds::pre_close(&self.state, item) {
            return;
        }
        self.dispatch_close(Some(item), kinds::close_requirement(&self.state, item));
    }

    /// Closes a tab with caller-supplied confirmation policy and injected copy.
    pub(crate) fn close_with(&self, item: &TabItem, requirement: CloseKind) {
        if self.close_local(item) {
            return;
        }
        if kinds::pre_close(&self.state, item) {
            return;
        }
        self.dispatch_close(Some(item), requirement);
    }

    /// A local tab owns no backend job: close it now, never through the queue.
    fn close_local(&self, item: &TabItem) -> bool {
        if kinds::requires_backend(&self.state, &item.kind())
            || !self.items.with(|items| items.contains(item))
        {
            return false;
        }
        if self.state.navigation_blocked() || self.state.leaf_close_locked() {
            return true;
        }
        let Some(workspace) = self.state.selected_workspace.get_untracked() else {
            return true;
        };
        let leaf = self.state.leaf_id();
        let kernel_item = item.clone();
        batch(|| {
            self.state.placements.update(|placements| {
                if let Some(destinations) =
                    placements.destinations.get_mut(&(workspace.clone(), leaf))
                {
                    destinations.items.retain(|known| known != &kernel_item);
                    if destinations.selected.as_ref() == Some(&kernel_item) {
                        destinations.selected = destinations.items.last().cloned();
                    }
                }
                if let Some(resource) = self
                    .state
                    .model
                    .with_untracked(|_| super::tabs::pane::identity(&self.state, item))
                {
                    placements.resources.remove(&ResourcePlacementId {
                        workspace: workspace.clone(),
                        resource,
                    });
                }
            });
            kinds::settle_local_close(&self.state, item, &workspace);
            // The surviving selection decides which surface this leaf shows. A
            // leaf that was showing a secondary surface keeps the flag otherwise,
            // and its new primary tab would render into the surface it is not.
            let chosen = self.state.placements.with_untracked(|placements| {
                placements
                    .destinations
                    .get(&(workspace.clone(), leaf))
                    .and_then(|destinations| destinations.selected.clone())
            });
            if let Some(chosen) = chosen {
                let primary = kinds::is_primary(&self.state, &chosen.kind());
                self.state.for_leaf(leaf.0).primary_surface.set(primary);
            }
            let empty = self.state.placements.with_untracked(|placements| {
                placements
                    .destinations
                    .get(&(workspace, leaf))
                    .is_none_or(|destinations| destinations.items.is_empty())
            });
            if empty {
                let split = self
                    .state
                    .topology
                    .with_untracked(|tree| tree.leaves().len() > 1);
                if split {
                    self.state.collapse_empty_panes(Some(leaf));
                } else {
                    self.state.primary_surface.set(true);
                }
            }
        });
        true
    }

    pub(crate) fn close_leaf(&self) {
        let id = self.state.leaf_id();
        if !self.state.topology.with_untracked(|t| t.contains(id)) {
            return;
        }
        let items = self.items.get_untracked();
        let requirement = assess_leaf_close(&self.state, &items);
        self.dispatch_close(None, requirement);
    }

    /// Closes the entire pane with caller-supplied confirmation policy and copy.
    pub(crate) fn close_leaf_with(&self, requirement: CloseKind) {
        self.dispatch_close(None, requirement);
    }

    /// Close a tab whose process already ended with success.
    ///
    /// The same capture the × queues is confirmed at once: nothing can be lost
    /// by a process that is gone, so a decision dialog would only ask again.
    pub(crate) fn close_settled(&self, item: &TabItem) {
        self.close_with(item, CloseKind::Direct);
    }

    fn dispatch_close(&self, item: Option<&TabItem>, requirement: CloseKind) {
        let (prompt, needs_consent) = match requirement {
            CloseKind::Direct => (ClosePrompt::default(), false),
            CloseKind::Decide(prompt) => (prompt, false),
            CloseKind::Confirm(prompt) => (prompt, true),
        };
        batch(|| {
            if let Some(id) = self.request_close(item, prompt, needs_consent)
                && !needs_consent
            {
                let _ = self.confirm_close(id);
            }
        });
    }

    fn request_close(
        &self,
        item: Option<&TabItem>,
        prompt: ClosePrompt,
        show_progress: bool,
    ) -> Option<u64> {
        if self.state.navigation_blocked() {
            return None;
        }
        let id = self.state.leaf_id();
        if self.state.leaf_close_locked() || !self.state.topology.with_untracked(|t| t.contains(id))
        {
            return None;
        }
        let items = match item {
            Some(item) if self.items.with_untracked(|items| items.contains(item)) => {
                vec![item.clone()]
            }
            Some(_) => return None,
            None => self.items.get_untracked(),
        };
        let capture = self.state.model.with_untracked(|m| {
            let mut resources = Vec::new();
            for item in items {
                // Local tabs close directly; they own no resource to capture.
                if !kinds::requires_backend(&self.state, &item.kind()) {
                    continue;
                }
                let identity = super::tabs::pane::identity(&self.state, &item)?;
                resources.push((item, identity));
            }
            // Leaf IDs are workspace-local topology addresses, not custody of
            // parked workspaces that happen to use the same numeric address.
            let background = Vec::new();
            let capture = CloseCapture {
                leaf: id,
                workspace: m.selected.clone(),
                request: m.request,
                service: m.service.clone(),
                resources,
                background,
                whole_leaf: item.is_none(),
            };
            self.state
                .placements
                .with_untracked(|p| p.owns_capture(&capture))
                .then_some(capture)
        });
        if let Some(capture) = capture {
            // A close decision supersedes pending navigation permanently, even
            // if it is cancelled before the next frame observes the receipt.
            self.state.cancel_file_preparation();
            let mut queue = self.state.closes.get_untracked();
            let id = queue.enqueue(capture.leaf.0 as u64, capture, prompt, show_progress);
            self.state.closes.set(queue);
            id
        } else {
            self.state.closes.update(|q| q.unavailable = true);
            // Missing identity is not empty/success: leave the original tab intact.
            None
        }
    }
    pub(crate) fn cancel_close(&self, id: u64) {
        if self.state.navigation_blocked() {
            return;
        }
        let leaf = self.state.closes.with_untracked(|q| {
            q.requests
                .iter()
                .find(|r| {
                    r.id == id && matches!(r.phase, ClosePhase::Confirming | ClosePhase::Failed(_))
                })
                .map(|r| r.capture.leaf)
        });
        self.state.closes.update(|q| q.cancel(id));
        if let Some(leaf) = leaf
            && let Some(target) = self
                .state
                .leaf_focus
                .with_untracked(|refs| refs.get(&leaf).copied())
        {
            target.focus();
        }
    }

    pub(crate) fn cancel_active_close(&self, id: u64, capture: &CloseCapture) -> bool {
        let mut queue = self.state.closes.get_untracked();
        let changed = queue.cancel_pending(id, capture);
        if changed {
            self.state.closes.set(queue);
            if let Some(target) = self
                .state
                .leaf_focus
                .with_untracked(|refs| refs.get(&capture.leaf).copied())
            {
                target.focus();
            }
        }
        changed
    }
    /// Backend owner consumes the captured target, never the current active tab.
    pub(crate) fn confirm_close(&self, id: u64) -> Option<CloseCapture> {
        if self.state.navigation_blocked() {
            return None;
        }
        let capture = self.state.closes.with_untracked(|q| {
            q.requests
                .iter()
                .find(|r| r.id == id && r.phase == ClosePhase::Confirming)
                .map(|r| r.capture.clone())
        })?;
        let current = self.state.model.with_untracked(|m| {
            m.request == capture.request
                && m.selected == capture.workspace
                && m.service == capture.service
        });
        // Each kind re-checks its own captured resource against the window it
        // still observes.
        let confirmed = current
            && capture
                .resources
                .iter()
                .all(|(_, identity)| kinds::confirms(&self.state, identity));
        if !confirmed
            || !self
                .state
                .topology
                .with_untracked(|t| t.contains(capture.leaf))
        {
            self.state.closes.update(|q| q.invalidate(id));
            return None;
        }
        if !self
            .state
            .placements
            .with_untracked(|p| p.owns_capture(&capture))
        {
            self.state.closes.update(|q| q.invalidate(id));
            return None;
        }
        let mut queue = self.state.closes.get_untracked();
        let capture = queue.confirm(id)?;
        self.state.closes.set(queue);
        // A Git tab owns no backend job: settle it as soon as the capture is
        // confirmed instead of waiting for a connection that does not exist.
        let backend_bound = !capture.background.is_empty()
            || capture
                .resources
                .iter()
                .any(|(item, _)| kinds::requires_backend(&self.state, &item.kind()));
        if !backend_bound {
            self.resolve_close(id, &capture);
        } else if self.state.connection.is_some() {
            self.state.start_close(id, capture.clone());
        }
        Some(capture)
    }
    /// Resource-owner result seam. Unknown retains the original, non-replayable
    /// operation; only definitive failure permits dismissal and a fresh intent.
    pub(crate) fn fail_close(
        &self,
        id: u64,
        capture: &CloseCapture,
        error: String,
        unknown: bool,
    ) -> bool {
        let mut queue = self.state.closes.get_untracked();
        let changed = queue.fail(id, capture, error, unknown);
        if changed {
            self.state.closes.set(queue);
        }
        changed
    }
    /// Settle one correlated success without resolving the immutable whole-dock
    /// capture. Later failure must not resurrect or re-admit this resource.
    pub(crate) fn settle_close_resource(
        &self,
        id: u64,
        capture: &CloseCapture,
        resource: &ResourcePlacementId,
    ) -> bool {
        if self.state.navigation_blocked() {
            return false;
        }
        if !self.state.closes.with_untracked(|q| {
            q.requests.iter().any(|r| {
                r.id == id
                    && &r.capture == capture
                    && matches!(r.phase, ClosePhase::Pending | ClosePhase::Unknown(_))
            })
        }) {
            return false;
        }
        let owned = capture.background.contains(resource)
            || (capture.workspace.as_ref() == Some(&resource.workspace)
                && capture
                    .resources
                    .iter()
                    .any(|(_, identity)| identity == &resource.resource));
        if !owned {
            return false;
        }
        // A resource key is not a tab key: Files and Sessions encode more in
        // the resource (incarnation, authority). The owning kind decides which
        // placed tab this resource belongs to.
        let placed = self.state.placements.with_untracked(|p| {
            p.destinations
                .get(&(resource.workspace.clone(), capture.leaf))
                .map(|tabs| tabs.items.clone())
                .unwrap_or_default()
        });
        let item = placed.into_iter().find(|item| {
            kinds::owns_resource(&self.state, item, &resource.resource)
                || item.key()
                    == &octarium_ui_window::plugin::TabKey::new(
                        resource.resource.kind.clone(),
                        resource.resource.key.clone(),
                    )
        });
        batch(|| {
            self.state.placements.update(|p| {
                // A transcript revision can advance after placement without
                // changing the resource. Remove that original owner only; a
                // different authority/incarnation/generation must survive.
                p.resources
                    .retain(|known, _| !kinds::same_close_owner(&self.state, known, resource));
                p.canonical
                    .retain(|_, known| !kinds::same_close_owner(&self.state, known, resource));
                // Any remaining same-key placement really is a replacement.
                let replacement = p.resources.keys().any(|known| p.replaces(resource, known));
                if !replacement
                    && let Some(item) = item.as_ref()
                    && let Some(known) = p
                        .destinations
                        .get_mut(&(resource.workspace.clone(), capture.leaf))
                {
                    known.items.retain(|known| known != item);
                    if known.selected.as_ref() == Some(item) {
                        known.selected = known.items.last().cloned();
                    }
                    self.state.closed_tabs.update(|closed| {
                        let entry = (resource.workspace.clone(), item.clone());
                        if !closed.contains(&entry) {
                            closed.push(entry);
                        }
                    });
                }
            });
            kinds::settle_close(
                &self.state.for_leaf(capture.leaf.0),
                resource,
                octarium_ui_window::window::tab::SettlePhase::Selection,
            );
        });
        true
    }
    /// Called ONLY after the backend owner has proved all exact resources closed.
    /// Pending, unknown, failed and admission-only outcomes must not call this.
    pub(crate) fn resolve_close(&self, id: u64, capture: &CloseCapture) -> bool {
        if self.state.navigation_blocked() {
            return false;
        }
        for resource in
            capture
                .background
                .iter()
                .cloned()
                .chain(capture.resources.iter().filter_map(|(_, identity)| {
                    Some(ResourcePlacementId {
                        workspace: capture.workspace.clone()?,
                        resource: identity.clone(),
                    })
                }))
        {
            if !self.settle_close_resource(id, capture, &resource) {
                return false;
            }
        }
        let mut queue = self.state.closes.get_untracked();
        if !queue.resolve(id, capture) {
            return false;
        }
        self.state.closes.set(queue);
        if !capture.whole_leaf {
            self.state.collapse_empty_panes(None);
        }
        if capture.whole_leaf
            && let Some(workspace) = capture.workspace.as_ref()
        {
            let key = (workspace.clone(), capture.leaf);
            let items = self.state.placements.with_untracked(|p| {
                p.destinations
                    .get(&key)
                    .map(|tabs| tabs.items.clone())
                    .unwrap_or_default()
            });
            batch(|| {
                for item in &items {
                    kinds::settle_local_close(&self.state, item, workspace);
                }
            });
            // A whole-leaf close retires the leaf's local tabs, but real backend
            // resources are settled one by one above; a surviving replacement
            // must keep the leaf alive.
            let backend_kinds: std::collections::HashSet<_> = {
                let kinds_at_leaf = self.state.placements.with_untracked(|p| {
                    p.resources
                        .keys()
                        .filter(|resource| {
                            resource.workspace == *workspace
                                && p.resources.get(*resource) == Some(&capture.leaf)
                        })
                        .map(|resource| resource.resource.kind.clone())
                        .collect::<Vec<_>>()
                });
                kinds_at_leaf
                    .into_iter()
                    .filter(|kind| kinds::carries_resource(&self.state, kind))
                    .collect()
            };
            self.state.placements.update(|p| {
                p.resources.retain(|resource, leaf| {
                    *leaf != capture.leaf
                        || &resource.workspace != workspace
                        || backend_kinds.contains(&resource.resource.kind)
                });
            });
        }
        if capture.whole_leaf
            && !self.state.placements.with_untracked(|p| {
                p.resources.iter().any(|(resource, leaf)| {
                    *leaf == capture.leaf && Some(&resource.workspace) == capture.workspace.as_ref()
                })
            })
        {
            self.state.placements.update(|p| {
                p.destinations.retain(|(workspace, leaf), _| {
                    *leaf != capture.leaf || Some(workspace) != capture.workspace.as_ref()
                })
            });
            self.state.retire_closed_leaf(capture.leaf);
        }
        true
    }

    #[cfg(test)]
    pub(in crate::nsh::window) fn constructions() -> usize {
        PANE_CONSTRUCTIONS.get()
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
thread_local! {
    static PANE_CONSTRUCTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
