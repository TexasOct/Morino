//! Leaf-local navigation with shared canonical placement and real-close custody.
use nsh_core::prelude::*;
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_surface::window::close::{CloseKind, ClosePhase, ClosePrompt};

use super::placement::{Destinations, Placements, ResourceIdentity, ResourcePlacementId};
pub(crate) use crate::nsh::window::pane::item::PaneItem;
use crate::nsh::window::{ViewState, closing::CloseCapture, kinds};

/// Evaluates all tabs in a pane to decide whether closing the whole pane needs confirmation.
fn assess_leaf_close(state: &ViewState, items: &[PaneItem]) -> CloseKind {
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
    items: Memo<Vec<PaneItem>>,
    selected: Memo<Option<PaneItem>>,
    #[cfg(test)]
    evaluations: std::rc::Rc<std::cell::Cell<(usize, usize)>>,
}
#[cfg(test)]
thread_local! {
    static PANE_CONSTRUCTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Pane {
    #[cfg(test)]
    pub(in crate::nsh::window) fn constructions() -> usize {
        PANE_CONSTRUCTIONS.get()
    }

    pub(crate) fn new(state: &ViewState) -> Self {
        #[cfg(test)]
        PANE_CONSTRUCTIONS.set(PANE_CONSTRUCTIONS.get() + 1);
        let placements = state.placements;
        let workspace = state.selected_workspace;
        let id = state.leaf_id();
        let surface = state.primary_surface;
        let primaries = state.clone();
        let primary_selection = state.clone();
        #[cfg(test)]
        let evaluations = std::rc::Rc::new(std::cell::Cell::new((0, 0)));
        #[cfg(test)]
        let item_evaluations = evaluations.clone();
        #[cfg(test)]
        let selection_evaluations = evaluations.clone();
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
            let items =
                destination.with(|d| d.as_ref().map(|d| d.items.clone()).unwrap_or_default());
            let primary = kinds::primary(&primaries, workspace.get().as_ref());
            Self::tab_items(items, primary)
        });
        let selected = computed(move || {
            #[cfg(test)]
            {
                let (items, selected) = selection_evaluations.get();
                selection_evaluations.set((items, selected + 1));
            }
            let logical = || destination.with(|d| d.as_ref().and_then(|d| d.selected.clone()));
            if surface.get() {
                return kinds::primary(&primary_selection, None)
                    .or_else(|| logical().filter(|item| kinds::is_primary(item.kind())));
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
    fn tab_items(mut items: Vec<PaneItem>, primary: Option<PaneItem>) -> Vec<PaneItem> {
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
    ) -> (Vec<PaneItem>, Option<PaneItem>) {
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
        let mut items = Self::tab_items(items, primary.clone());
        // Transient kinds are never stored and never restored against an
        // older controller incarnation. The remaining tabs keep the layout.
        items.retain(|item| kinds::persisted(item.kind()));
        let mut selected = if state.primary_surface.get_untracked() {
            primary
                .clone()
                .filter(|item| items.contains(item))
                .or_else(|| selected.filter(|item| kinds::is_primary(item.kind())))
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
    pub(in crate::nsh::window) fn snapshot_selection(state: &ViewState) -> Option<PaneItem> {
        let primary_surface = state.primary_surface.get_untracked();
        let workspace = state.selected_workspace.get_untracked()?;
        if primary_surface && let Some(item) = kinds::primary(state, Some(&workspace)) {
            return Some(item);
        }
        state.placements.with_untracked(|p| {
            p.destinations
                .get(&(workspace, state.leaf_id()))
                .and_then(|d| d.selected.clone())
                .filter(|item| !primary_surface || kinds::is_primary(item.kind()))
        })
    }

    pub(crate) fn items(&self) -> Memo<Vec<PaneItem>> {
        self.items
    }
    pub(crate) fn selected(&self) -> Memo<Option<PaneItem>> {
        self.selected
    }
    pub(crate) fn select(&self, item: PaneItem) {
        if self.state.navigation_blocked() || !self.items.with(|items| items.contains(&item)) {
            return;
        }
        // Selecting a tab runs its kind's registered side effect; kinds with
        // none simply become the leaf selection.
        if let Some(select) = kinds::selection(item.kind()) {
            select(&self.state, &item);
        } else if let Some(next) = self.plan_navigation(item.clone()) {
            self.publish_navigation(next);
        }
    }
    #[cfg(test)]
    pub(crate) fn open_file(&self, item: PaneItem) {
        if item.kind() == "file" {
            self.open(item);
        }
    }
    #[cfg(test)]
    pub(crate) fn open_terminal_binding(&self, request: u64) {
        self.open(PaneItem::terminal(request));
    }
    pub(crate) fn open_browser(&self) {
        self.open_browser_at(None);
    }

    pub(crate) fn open_browser_at(&self, url: Option<octarium_domain::workspace::BrowserUrl>) {
        let Some(workspace) = self
            .state
            .selected_workspace
            .get_untracked()
            .filter(|key| self.state.is_current_workspace(key))
        else {
            return;
        };
        let id = octarium_domain::workspace::BrowserTabId::new();
        if let Some(next) = self.plan_navigation(PaneItem::browser(id.clone())) {
            batch(|| {
                if let Some(url) = url {
                    self.state.browser_urls.update(|urls| {
                        urls.insert((workspace, id), url);
                    });
                }
                self.publish_navigation(next);
            });
        }
    }

    pub(crate) fn open_terminal(&self) {
        if self.state.navigation_blocked() || self.state.leaf_close_locked() {
            return;
        }
        let Some(connection) = &self.state.connection else {
            return;
        };
        if !self.terminal_creation_ready(connection) {
            return;
        }
        match connection.create_terminal() {
            Ok(binding) => self.open_new_terminal(binding),
            Err(error) => self.state.model.update(|m| m.error = Some(error)),
        }
    }
    pub(crate) fn open_agent(&self, kind: octarium_api::terminal_agents::TerminalAgentKind) {
        if self.state.navigation_blocked() || self.state.leaf_close_locked() {
            return;
        }
        let Some(connection) = &self.state.connection else {
            return;
        };
        if !self.terminal_creation_ready(connection) {
            return;
        }
        match connection.create_agent_terminal(kind, None) {
            Ok(binding) => self.open_new_terminal(binding),
            Err(error) => self.state.model.update(|m| m.error = Some(error)),
        }
    }
    fn open_new_terminal(&self, binding: crate::runtime::TerminalBinding) {
        let item = PaneItem::terminal(binding.request);
        let Some(next) = self.plan_navigation(item) else {
            return;
        };
        self.publish_navigation(next);
        self.state.request_terminal_focus(binding.request);
        // Logical opens share one-shot admission with restored tabs. Native
        // mounts remain observation-only.
        if let Err(error) =
            binding
                .controller
                .launch_once(binding.request, binding.scope, binding.opener)
        {
            self.state.model.update(|m| m.error = Some(error));
        }
    }
    pub(in crate::nsh::window) fn launch_idle_terminal(&self, request: u64) {
        use octarium_ui_terminal::{controller::TerminalState, view::TerminalTabState};
        if let Some(binding) = self
            .state
            .connection
            .as_ref()
            .and_then(|c| c.retained_terminal(request))
        {
            if binding
                .controller
                .latest()
                .is_some_and(|view| view.state == TerminalState::Idle)
                && let Err(error) =
                    binding
                        .controller
                        .launch_once(binding.request, binding.scope, binding.opener)
            {
                self.state.model.update(|m| m.error = Some(error));
            }
        } else if let Some(projection) = self
            .state
            .terminal_projection
            .with_untracked(|p| p.get(&request).cloned())
            && projection.state.get_untracked() == TerminalTabState::NotStarted
            && projection.actions.can_launch.get_untracked()
        {
            (projection.actions.launch)();
        }
    }
    fn terminal_creation_ready(&self, connection: &crate::runtime::Connection) -> bool {
        let model = self.state.model.get_untracked();
        self.state
            .topology
            .with_untracked(|tree| tree.contains(self.state.leaf_id()))
            && matches!(model.status, crate::nsh::window::model::Status::Observing)
            && connection.terminal().is_some_and(|binding| {
                model.selected.as_ref() == Some(binding.scope.workspace())
                    && model.request == binding.authority_request
            })
    }
    #[cfg(test)]
    pub(crate) fn open(&self, item: PaneItem) {
        self.state.restore_pane_item(item);
    }
    pub(crate) fn publish_navigation(&self, next: Placements) {
        self.state.publish_pane_navigation(next);
    }
    pub(crate) fn plan_navigation(&self, item: PaneItem) -> Option<Placements> {
        self.state.plan_pane_navigation(item)
    }
}

impl ViewState {
    /// Reconcile retained placement without launching or requesting native focus.
    pub(in crate::nsh::window) fn restore_pane_item(&self, item: PaneItem) {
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
    pub(in crate::nsh::window) fn plan_pane_navigation(
        &self,
        item: PaneItem,
    ) -> Option<Placements> {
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
        let host = kinds::native_body(item.kind());
        // A merge key makes an open retarget the existing window instead of
        // duplicating it (one Git window per scope).
        let merge = kinds::merge_key(item.kind(), item.identity());
        // File bodies are independently retained. Move only this logical file,
        // including stale incarnations, rather than its workspace's other tabs.
        let moves_item = |candidate: &PaneItem| {
            if let Some(key) = &merge {
                candidate.kind() == item.kind()
                    && kinds::merge_key(candidate.kind(), candidate.identity()).as_ref()
                        == Some(key)
            } else if super::kinds::pane::is_resource_tab(&item) {
                candidate == &item
            } else {
                host.is_some_and(|host| kinds::native_body(candidate.kind()) == Some(host))
            }
        };
        let moves_resource =
            |identity: &ResourceIdentity| super::kinds::pane::item_owns_resource(&item, identity);
        // Plan the complete workspace-local transfer before changing anything.
        let mut next = self.placements.get_untracked();
        let mut origins = Vec::new();
        for ((known_workspace, leaf), known) in &next.destinations {
            if known_workspace == &workspace && known.items.iter().any(moves_item) {
                origins.push(*leaf);
            }
        }
        for (resource, leaf) in &next.resources {
            if resource.workspace == workspace && moves_resource(&resource.identity) {
                origins.push(*leaf);
            }
        }
        if origins
            .iter()
            .any(|leaf| self.for_leaf(leaf.0).leaf_close_locked())
            || self.closes.with_untracked(|q| {
                q.requests.iter().any(|r| {
                    r.capture.background.iter().any(|resource| {
                        resource.workspace == workspace && moves_resource(&resource.identity)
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
            .with_untracked(|m| super::kinds::pane::identity(self, m, &item))
            .map(|identity| ResourcePlacementId {
                workspace: workspace.clone(),
                identity,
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
            if resource.workspace == workspace && moves_resource(&resource.identity) {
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
        let retired = known
            .items
            .iter()
            .position(|candidate| candidate != &item && moves_item(candidate));
        if let Some(index) = retired {
            known.items[index] = item.clone();
        }
        moved.push(item.clone());
        for candidate in moved {
            if !known.items.contains(&candidate) {
                known.items.push(candidate);
            }
        }
        known.selected = Some(item);
        Some(next)
    }
}

impl Pane {
    /// Shared ×, menu and keyboard entry. Evaluates each tab's own state to
    /// decide whether secondary confirmation is required.
    pub(crate) fn close(&self, item: &PaneItem) {
        if self.close_local(item) {
            return;
        }
        if kinds::pre_close(&self.state, item) {
            return;
        }
        self.dispatch_close(Some(item), kinds::close_requirement(&self.state, item));
    }

    /// Closes a tab with caller-supplied confirmation policy and injected copy.
    pub(crate) fn close_with(&self, item: &PaneItem, requirement: CloseKind) {
        if self.close_local(item) {
            return;
        }
        if kinds::pre_close(&self.state, item) {
            return;
        }
        self.dispatch_close(Some(item), requirement);
    }

    /// A local tab owns no backend job: close it now, never through the queue.
    fn close_local(&self, item: &PaneItem) -> bool {
        if kinds::requires_backend(item.kind()) || !self.items.with(|items| items.contains(item)) {
            return false;
        }
        if self.state.navigation_blocked() || self.state.leaf_close_locked() {
            return true;
        }
        let Some(workspace) = self.state.selected_workspace.get_untracked() else {
            return true;
        };
        let leaf = self.state.leaf_id();
        batch(|| {
            self.state.placements.update(|placements| {
                if let Some(destinations) =
                    placements.destinations.get_mut(&(workspace.clone(), leaf))
                {
                    destinations.items.retain(|known| known != item);
                    if destinations.selected.as_ref() == Some(item) {
                        destinations.selected = destinations.items.last().cloned();
                    }
                }
                if let Some(identity) = self
                    .state
                    .model
                    .with_untracked(|model| kinds::pane::identity(&self.state, model, item))
                {
                    placements.resources.remove(&ResourcePlacementId {
                        workspace: workspace.clone(),
                        identity,
                    });
                }
            });
            if let Some(id) = item.as_browser() {
                self.state.browser_urls.update(|urls| {
                    urls.remove(&(workspace.clone(), id.clone()));
                });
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
    pub(crate) fn close_settled(&self, item: &PaneItem) {
        self.close_with(item, CloseKind::Direct);
    }

    fn dispatch_close(&self, item: Option<&PaneItem>, requirement: CloseKind) {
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
        item: Option<&PaneItem>,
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
                if !kinds::requires_backend(item.kind()) {
                    continue;
                }
                let identity = super::kinds::pane::identity(&self.state, m, &item)?;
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
        if !self.state.model.with_untracked(|m| {
            m.request == capture.request
                && m.selected == capture.workspace
                && m.service == capture.service
                && capture
                    .resources
                    .iter()
                    .all(|(_, identity)| match identity {
                        ResourceIdentity::Session {
                            authority_request,
                            key,
                            incarnation,
                            generation,
                            revision,
                            service,
                        } => {
                            *authority_request == m.request
                                && service == &m.service
                                && m.sessions.iter().any(|r| {
                                    &r.key == key
                                        && &r.incarnation == incarnation
                                        && &r.generation == generation
                                        && &r.revision == revision
                                })
                        }
                        ResourceIdentity::File { file, incarnation } => self
                            .state
                            .model
                            .with_untracked(|_| {
                                capture
                                    .workspace
                                    .as_ref()
                                    .and_then(|w| self.state.file_editor(w))
                            })
                            .is_some_and(|e| {
                                e.view()
                                    .documents
                                    .iter()
                                    .any(|d| &d.file == file && &d.incarnation == incarnation)
                            }),
                        ResourceIdentity::Terminal { binding_request } => {
                            self.state
                                .connection
                                .as_ref()
                                .and_then(|c| c.retained_terminal(*binding_request))
                                .map(|b| b.request)
                                .or_else(|| {
                                    self.state.terminal_projection.with_untracked(|p| {
                                        p.get(binding_request).map(|p| p.request)
                                    })
                                })
                                .as_ref()
                                == Some(binding_request)
                        }
                        // A dock-local window owns nothing a backend could
                        // confirm.
                        ResourceIdentity::Dock { .. } => false,
                    })
        }) || !self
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
                .any(|(item, _)| kinds::requires_backend(item.kind()));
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
                    .any(|(_, identity)| identity == &resource.identity));
        if !owned {
            return false;
        }
        let item = super::kinds::pane::item(&resource.identity);
        batch(|| {
            self.state.placements.update(|p| {
                // A transcript revision can advance after placement without
                // changing the resource. Remove that original owner only; a
                // different authority/incarnation/generation must survive.
                p.resources
                    .retain(|known, _| !known.same_close_owner(resource));
                p.canonical
                    .retain(|_, known| !known.same_close_owner(resource));
                // Any remaining same-key placement really is a replacement.
                let replacement = p.resources.keys().any(|known| {
                    known.workspace == resource.workspace
                        && match (&known.identity, &resource.identity) {
                            (
                                ResourceIdentity::Session { key: a, .. },
                                ResourceIdentity::Session { key: b, .. },
                            ) => a == b,
                            (
                                ResourceIdentity::File { file: a, .. },
                                ResourceIdentity::File { file: b, .. },
                            ) => a == b,
                            (
                                ResourceIdentity::Terminal { binding_request: a },
                                ResourceIdentity::Terminal { binding_request: b },
                            ) => a == b,
                            _ => false,
                        }
                });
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
            let leaf = self.state.for_leaf(capture.leaf.0);
            if let ResourceIdentity::Session {
                key,
                authority_request,
                service,
                incarnation,
                generation,
                ..
            } = &resource.identity
                && self.state.model.with_untracked(|m| {
                    m.selected.as_ref() != Some(&key.workspace)
                        || (m.request == *authority_request
                            && m.service == *service
                            && !m.sessions.iter().any(|row| {
                                row.key == *key
                                    && (row.incarnation != *incarnation
                                        || row.generation != *generation)
                            }))
                })
                && leaf.selected.get_untracked().as_ref() == Some(key)
            {
                leaf.selected.set(None);
                leaf.primary_surface.set(true);
            }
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
                        identity: identity.clone(),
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
            let ids = self.state.placements.with_untracked(|p| {
                p.destinations
                    .get(&key)
                    .into_iter()
                    .flat_map(|tabs| &tabs.items)
                    .filter_map(|item| item.as_browser().cloned())
                    .collect::<Vec<_>>()
            });
            self.state.browser_urls.update(|urls| {
                for id in ids {
                    urls.remove(&(workspace.clone(), id));
                }
            });
            self.state.placements.update(|p| {
                p.resources.retain(|resource, leaf| {
                    *leaf != capture.leaf
                        || &resource.workspace != workspace
                        || !matches!(resource.identity, ResourceIdentity::Dock { .. })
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
}
#[cfg(test)]
mod tests;
