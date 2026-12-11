//! Window-retained close operations, independent of the mounted pane body.
use super::kinds as tab_kinds;
use crate::nsh::window::feature_states;

impl super::ViewState {
    pub(crate) fn close_confirmation_open(&self) -> bool {
        self.window_close.pending().with(Option::is_some)
            || self.close_decisions.with(|ids| {
                self.closes
                    .with(|q| q.unavailable || q.foreground(ids).is_some())
            })
            || feature_states()
                .terminal()
                .mounts()
                .projections()
                .with(|projections| {
                    projections
                        .values()
                        .any(|terminal| terminal.actions.confirmation_open.get())
                })
    }
}

use std::rc::Rc;

pub(crate) use octarium_ui_window::closing::{
    CloseCapture, CloseKind, ClosePhase, CloseQueue, WindowCloseKind,
};
use octarium_ui_window::window::{
    close::{CloseDecision, CloseHandle, CloseOrder},
    close::{CloseHost, CloseJobs},
};

use super::{
    ViewState,
    pane::{
        placement::{ResourceId, ResourcePlacementId},
        projection::Pane,
    },
};

fn close_order(state: &ViewState, identity: &ResourceId) -> CloseOrder {
    tab_kinds::close_order(state, identity)
}

pub(super) type Jobs = Rc<CloseJobs<CloseCapture, ResourcePlacementId>>;

fn captured_resources(
    state: &ViewState,
    capture: &CloseCapture,
) -> Vec<(CloseOrder, ResourcePlacementId)> {
    let mut resources = Vec::new();
    if let Some(workspace) = &capture.workspace {
        resources.extend(
            capture
                .resources
                .iter()
                .map(|(_, identity)| ResourcePlacementId {
                    workspace: workspace.clone(),
                    resource: identity.clone(),
                }),
        );
    }
    for resource in &capture.background {
        if !resources.contains(resource) {
            resources.push(resource.clone());
        }
    }
    resources
        .into_iter()
        .map(|resource| (close_order(state, &resource.resource), resource))
        .collect()
}

#[cfg(test)]
mod queue_tests;
#[cfg(test)]
mod tests;
impl ViewState {
    pub(crate) fn start_close(&self, id: u64, capture: CloseCapture) {
        if self
            .close_jobs
            .start(id, capture, |capture| captured_resources(self, capture))
        {
            self.poll_close_jobs();
        }
    }

    /// Record a user's save/discard/keep-open decision on an awaiting close job.
    pub(crate) fn decide_close(&self, id: u64, decision: CloseDecision) {
        if self.close_jobs.decide(id, decision, |capture, error| {
            Pane::new(&self.for_leaf(capture.leaf.0)).fail_close(id, capture, error, false);
        }) {
            self.close_decisions
                .update(|waiting| waiting.retain(|job| *job != id));
            self.poll_close_jobs();
        }
    }

    #[cfg(test)]
    pub(crate) fn decide_file_close(
        &self,
        id: u64,
        action: octarium_ui_files::editor::EditorAction,
    ) {
        if let Some(decision) = octarium_ui_files::window::editor_close_decision(action) {
            self.decide_close(id, decision);
        }
    }

    pub(super) fn poll_close_jobs(&self) {
        if self.connection.is_none() {
            return;
        }
        let waiting = self.close_jobs.poll(|id, capture, execution| {
            let host = CapturedCloseHost {
                view: self,
                pane: Pane::new(&self.for_leaf(capture.leaf.0)),
                id,
                capture,
            };
            execution.poll(&host)
        });
        // Publish only the decision flag, not an entire operation on every tick.
        if self.close_decisions.get_untracked() != waiting {
            self.close_decisions.set(waiting);
        }
    }

    /// Evaluates window-level state and either closes immediately or opens confirmation.
    pub(crate) fn request_window_close(
        &self,
        kind: WindowCloseKind,
        on_confirm: Rc<dyn Fn()>,
        on_cancel: Rc<dyn Fn()>,
    ) {
        let rows = tab_kinds::window_close_rows(self);
        let requirement = self
            .closes
            .with_untracked(|queue| queue.window_requirement(kind.prompt(), rows));
        self.request_window_close_with(requirement, on_confirm, on_cancel);
    }

    /// Presents or bypasses window close confirmation using caller-supplied policy and copy.
    pub(crate) fn request_window_close_with(
        &self,
        requirement: CloseKind,
        on_confirm: Rc<dyn Fn()>,
        on_cancel: Rc<dyn Fn()>,
    ) {
        self.window_close
            .request(requirement, on_confirm, on_cancel);
    }

    pub(crate) fn cancel_window_close(&self) {
        self.window_close.cancel();
    }

    pub(crate) fn confirm_window_close(&self) {
        self.window_close.confirm();
    }
}

struct CapturedCloseHost<'a> {
    view: &'a ViewState,
    pane: Pane,
    id: u64,
    capture: &'a CloseCapture,
}

impl CloseHost<ResourcePlacementId> for CapturedCloseHost<'_> {
    fn retained(&self) -> bool {
        self.view
            .closes
            .with_untracked(|q| q.requests.iter().any(|r| r.id == self.id))
    }

    fn admit(&self, resource: &ResourcePlacementId) -> Result<Option<CloseHandle>, String> {
        tab_kinds::admit(self.view, self.id, &resource.workspace, &resource.resource)
    }

    fn settle(&self, resource: &ResourcePlacementId) -> bool {
        self.pane
            .settle_close_resource(self.id, self.capture, resource)
    }

    fn settle_host(&self, resource: &ResourcePlacementId) {
        tab_kinds::settle_close(
            self.view,
            resource,
            octarium_ui_window::window::tab::SettlePhase::Host,
        );
    }

    fn cancel(&self) -> bool {
        self.pane.cancel_active_close(self.id, self.capture)
    }

    fn fail(&self, error: String, unknown: bool) {
        self.pane.fail_close(self.id, self.capture, error, unknown);
    }

    fn resolve(&self, completed: &[ResourcePlacementId]) -> bool {
        let resolved = self.pane.resolve_close(self.id, self.capture);
        if resolved
            && completed
                .iter()
                .any(|resource| tab_kinds::checkpoints(self.view, &resource.resource))
        {
            self.view.checkpoint_layout();
        }
        resolved
    }
}

#[cfg(test)]
mod order_tests {
    use nsh_core::element::reactive::{Runtime, create_root};
    use octarium_domain::workspace::WorkspaceFileId;

    use super::*;

    #[test]
    fn files_and_processes_supply_distinct_close_ranks() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let state = ViewState::fixture_unavailable();
            crate::nsh::window::states::mount_test_window(&state);
            let file = octarium_ui_files::plugin::kernel::FileResource::new(
                octarium_api::WorkspaceKey {
                    backend: octarium_api::BackendId::parse("closing-test").unwrap(),
                    workspace: octarium_domain::workspace::WorkspaceId::parse("workspace").unwrap(),
                },
                WorkspaceFileId::new("notes.md").unwrap(),
                0,
            )
            .id();
            assert_eq!(close_order(&state, &file), CloseOrder::Decision);
            assert_eq!(
                close_order(
                    &state,
                    &octarium_ui_terminal::kernel::TerminalTabs::resource(1)
                ),
                CloseOrder::Process
            );
            assert!(
                close_order(&state, &file)
                    < close_order(
                        &state,
                        &octarium_ui_terminal::kernel::TerminalTabs::resource(1)
                    )
            );
        });
        owner.dispose();
    }
}
