//! Window-retained close operations, independent of the mounted pane body.
use super::kinds as tab_kinds;

impl super::ViewState {
    pub(crate) fn close_confirmation_open(&self) -> bool {
        self.window_close.pending().with(Option::is_some)
            || self.close_decisions.with(|ids| {
                self.closes
                    .with(|q| q.unavailable || q.foreground(ids).is_some())
            })
            || self.terminal_mounts.projections().with(|projections| {
                projections
                    .values()
                    .any(|terminal| terminal.actions.confirmation_open.get())
            })
    }
}

use std::rc::Rc;

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_files::editor::EditorAction;
pub(crate) use octarium_ui_surface::window::close::{CloseKind, ClosePhase, ClosePrompt};
use octarium_ui_surface::{
    dock::tiling::LeafId,
    window::{
        close::{CloseDecision, CloseHandle, CloseOrder},
        close_execution::{CloseHost, CloseJobs},
    },
};

use super::{
    ViewState,
    pane::{
        item::PaneItem,
        placement::{ResourceIdentity, ResourcePlacementId},
        projection::Pane,
    },
};

pub(crate) type CloseQueue = octarium_ui_surface::window::close::CloseQueue<CloseCapture>;

fn close_order(identity: &ResourceIdentity) -> CloseOrder {
    tab_kinds::closer(identity.kind()).map_or(CloseOrder::Process, |closer| closer.order)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CloseCapture {
    pub(crate) leaf: LeafId,
    pub(crate) workspace: Option<WorkspaceKey>,
    pub(crate) request: u64,
    pub(crate) service: Option<ServiceId>,
    pub(crate) resources: Vec<(PaneItem, ResourceIdentity)>,
    /// Whole-dock close also owns parked resources from other workspaces.
    /// Backend must independently prepare/revalidate these exact identities.
    pub(crate) background: Vec<ResourcePlacementId>,
    pub(crate) whole_leaf: bool,
}

/// Origin of a window-level close request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowCloseKind {
    CloseWindow,
    /// Close the client only: the local service and its terminals keep running.
    QuitApp,
    /// Quit the client and stop the local service it launched.
    QuitService,
}

impl WindowCloseKind {
    fn prompt(self) -> ClosePrompt {
        let (title, detail, action) = match self {
            Self::CloseWindow => (
                MessageId::WindowConfirmCloseTitle,
                MessageId::WindowConfirmCloseDetail,
                MessageId::WindowConfirmCloseAction,
            ),
            Self::QuitApp => (
                MessageId::WindowConfirmQuitTitle,
                MessageId::WindowConfirmQuitDetail,
                MessageId::WindowConfirmQuitAction,
            ),
            Self::QuitService => (
                MessageId::WindowConfirmQuitServiceTitle,
                MessageId::WindowConfirmQuitServiceDetail,
                MessageId::WindowConfirmQuitServiceAction,
            ),
        };
        ClosePrompt::new(UiText::message(title), UiText::message(detail))
            .with_confirm_label(UiText::message(action))
    }
}

pub(super) type Jobs = Rc<CloseJobs<CloseCapture, ResourcePlacementId>>;

fn captured_resources(capture: &CloseCapture) -> Vec<(CloseOrder, ResourcePlacementId)> {
    let mut resources = Vec::new();
    if let Some(workspace) = &capture.workspace {
        resources.extend(
            capture
                .resources
                .iter()
                .map(|(_, identity)| ResourcePlacementId {
                    workspace: workspace.clone(),
                    identity: identity.clone(),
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
        .map(|resource| (close_order(&resource.identity), resource))
        .collect()
}

#[cfg(test)]
mod queue_tests;
#[cfg(test)]
mod tests;
impl ViewState {
    pub(crate) fn start_close(&self, id: u64, capture: CloseCapture) {
        if self.close_jobs.start(id, capture, captured_resources) {
            self.poll_close_jobs();
        }
    }
    pub(crate) fn decide_file_close(&self, id: u64, action: EditorAction) {
        let decision = match action {
            EditorAction::SaveAndClose => CloseDecision::Save,
            EditorAction::DiscardAndClose => CloseDecision::Discard,
            EditorAction::CancelClose => CloseDecision::KeepOpen,
            _ => return,
        };
        if self.close_jobs.decide(id, decision, |capture, error| {
            Pane::new(&self.for_leaf(capture.leaf.0)).fail_close(id, capture, error, false);
        }) {
            self.close_decisions
                .update(|waiting| waiting.retain(|job| *job != id));
        }
    }
    pub(super) fn poll_close_jobs(&self) {
        let Some(connection) = &self.connection else {
            return;
        };
        let waiting = self.close_jobs.poll(|id, capture, execution| {
            let host = CapturedCloseHost {
                view: self,
                pane: Pane::new(&self.for_leaf(capture.leaf.0)),
                connection,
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
    connection: &'a crate::runtime::Connection,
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
        match tab_kinds::closer(resource.identity.kind()) {
            Some(closer) => (closer.admit)(
                self.connection,
                self.id,
                &resource.workspace,
                &resource.identity,
            ),
            None => Err("Unsupported close kind".into()),
        }
    }

    fn settle(&self, resource: &ResourcePlacementId) -> bool {
        self.pane
            .settle_close_resource(self.id, self.capture, resource)
    }

    fn settle_host(&self, resource: &ResourcePlacementId) {
        if let Some(settle) =
            tab_kinds::closer(resource.identity.kind()).and_then(|closer| closer.settle_host)
        {
            settle(self.view, resource);
        }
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
            && completed.iter().any(|resource| {
                tab_kinds::closer(resource.identity.kind()).is_some_and(|closer| closer.checkpoint)
            })
        {
            self.view.checkpoint_layout();
        }
        resolved
    }
}

#[cfg(test)]
mod order_tests {
    use octarium_domain::workspace::WorkspaceFileId;

    use super::*;

    #[test]
    fn files_and_processes_supply_distinct_close_ranks() {
        let file = ResourceIdentity::File {
            file: WorkspaceFileId::new("notes.md").unwrap(),
            incarnation: 0,
        };
        assert_eq!(close_order(&file), CloseOrder::Decision);
        assert_eq!(
            close_order(&ResourceIdentity::Terminal { binding_request: 1 }),
            CloseOrder::Process
        );
        assert!(
            close_order(&file) < close_order(&ResourceIdentity::Terminal { binding_request: 1 })
        );
    }
}
