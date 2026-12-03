//! Window-retained close operations, independent of the mounted pane body.
mod kinds;
pub(crate) use kinds::{CloseBehavior, FILE_CLOSE, SESSION_CLOSE, TERMINAL_CLOSE};

use super::kinds as tab_kinds;

use std::{cell::RefCell, rc::Rc};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_files::editor::EditorAction;
pub(crate) use octarium_ui_surface::window::close::{CloseKind, ClosePhase, ClosePrompt};
use octarium_ui_surface::{
    dock::tiling::LeafId,
    window::close::{CloseDecision, CloseHandle, CloseOrder, CloseProgress, ClosePromptItem},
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

/// Pending window-level close decision presented by the global confirmation dialog.
#[derive(Clone)]
pub(crate) struct WindowCloseRequest {
    pub(crate) id: u64,
    pub(crate) prompt: ClosePrompt,
    pub(crate) on_confirm: Rc<dyn Fn()>,
    pub(crate) on_cancel: Rc<dyn Fn()>,
}

impl PartialEq for WindowCloseRequest {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.prompt == other.prompt
    }
}

impl WindowCloseKind {
    fn copy(self) -> WindowCloseCopy {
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
        WindowCloseCopy {
            title: UiText::message(title),
            detail: UiText::message(detail),
            action: UiText::message(action),
        }
    }
}

/// The copy for a window-scoped close, supplied by the caller.
struct WindowCloseCopy {
    pub(crate) title: UiText,
    pub(crate) detail: UiText,
    pub(crate) action: UiText,
}

/// Assesses a window-wide close without knowing which window action asked:
/// the caller supplies the prompt copy, the tabs supply the live state.
fn assess_window_close(state: &ViewState, copy: WindowCloseCopy) -> CloseKind {
    let pending_close = state.closes.with_untracked(|q| {
        q.requests
            .iter()
            .any(|r| matches!(r.phase, ClosePhase::Pending | ClosePhase::Unknown(_)))
    });
    let creating_workspace =
        state.first_send_pending() || state.workspace_creation.with_untracked(|c| c.is_some());

    let mut items = tab_kinds::close_rows(state, None);
    if creating_workspace {
        items.push(ClosePromptItem {
            icon: "loader-circle",
            label: UiText::message(MessageId::WindowCloseWorkspacePending),
            danger: false,
        });
    }
    if pending_close {
        items.push(ClosePromptItem {
            icon: "clock",
            label: UiText::message(MessageId::WindowCloseClosingPending),
            danger: false,
        });
    }

    if items.is_empty() {
        return CloseKind::Direct;
    }

    CloseKind::Confirm(
        ClosePrompt::new(copy.title, copy.detail)
            .with_confirm_label(copy.action)
            .with_danger(true)
            .with_icon("triangle-alert")
            .with_items(items),
    )
}

/// Unsaved-file decisions settle before any session or process stops; the
/// order is a surface contract, not a client-local ranking.
pub(super) type Jobs = Rc<RefCell<Vec<Job>>>;
pub(super) struct Job {
    id: u64,
    capture: CloseCapture,
    remaining: Vec<(WorkspaceKey, ResourceIdentity)>,
    active: Option<CloseHandle>,
    active_identity: Option<ResourcePlacementId>,
    completed: Vec<ResourcePlacementId>,
    terminal: bool,
}
#[cfg(test)]
mod queue_tests;
#[cfg(test)]
mod tests;
impl ViewState {
    pub(crate) fn start_close(&self, id: u64, capture: CloseCapture) {
        if self.close_jobs.borrow().iter().any(|job| job.id == id) {
            return;
        }
        let mut remaining = Vec::new();
        if let Some(workspace) = &capture.workspace {
            remaining.extend(
                capture
                    .resources
                    .iter()
                    .map(|(_, resource)| (workspace.clone(), resource.clone())),
            );
        }
        for resource in &capture.background {
            let resource = (resource.workspace.clone(), resource.identity.clone());
            if !remaining.contains(&resource) {
                remaining.push(resource);
            }
        }
        remaining.sort_by_key(|(_, r)| close_order(r));
        self.close_jobs.borrow_mut().push(Job {
            id,
            capture,
            remaining,
            active: None,
            active_identity: None,
            completed: Vec::new(),
            terminal: false,
        });
        self.poll_close_jobs();
    }
    pub(crate) fn close_needs_decision(&self, id: u64) -> bool {
        self.close_jobs
            .borrow()
            .iter()
            .any(|job| job.id == id && job.active.as_ref().is_some_and(CloseHandle::needs_decision))
    }
    pub(crate) fn decide_file_close(&self, id: u64, action: EditorAction) {
        let decision = match action {
            EditorAction::SaveAndClose => CloseDecision::Save,
            EditorAction::DiscardAndClose => CloseDecision::Discard,
            EditorAction::CancelClose => CloseDecision::KeepOpen,
            _ => return,
        };
        let mut failed = false;
        for job in self.close_jobs.borrow().iter().filter(|job| job.id == id) {
            if let Some(active) = &job.active
                && active.needs_decision()
                && let Err(error) = active.decide(decision)
            {
                failed = true;
                Pane::new(&self.for_leaf(job.capture.leaf.0)).fail_close(
                    id,
                    &job.capture,
                    error,
                    false,
                );
            }
        }
        if failed {
            self.close_jobs.borrow_mut().retain(|job| job.id != id);
            self.close_decisions
                .update(|waiting| waiting.retain(|job| *job != id));
        }
    }
    pub(super) fn poll_close_jobs(&self) {
        let Some(connection) = &self.connection else {
            return;
        };
        let mut jobs = self.close_jobs.take();
        jobs.retain_mut(|job| {
            let pane = Pane::new(&self.for_leaf(job.capture.leaf.0));
            if job.terminal {
                return self
                    .closes
                    .with_untracked(|q| q.requests.iter().any(|r| r.id == job.id));
            }
            if let Some(active) = &job.active {
                match active.poll() {
                    CloseProgress::Pending => return true,
                    CloseProgress::Cancelled => {
                        if job.completed.is_empty()
                            && pane.cancel_active_close(job.id, &job.capture)
                        {
                            return false;
                        }
                        pane.fail_close(job.id, &job.capture, "File kept open".into(), false);
                        job.terminal = true;
                        return true;
                    }
                    CloseProgress::Failed { error, unknown } => {
                        pane.fail_close(job.id, &job.capture, error, unknown);
                        // Keep the original active receipt and completed/not-yet
                        // admitted ledger. Unknown is non-dismissible; definitive
                        // failure releases custody only after explicit dismissal.
                        job.terminal = true;
                        return true;
                    }
                    CloseProgress::Closed => {
                        let resource = job.active_identity.as_ref().expect("active close identity");
                        if !pane.settle_close_resource(job.id, &job.capture, resource) {
                            return true;
                        }
                        self.settle_session_host(resource);
                        job.completed
                            .push(job.active_identity.take().expect("active close identity"));
                        job.active = None;
                    }
                }
            }
            let Some((workspace, identity)) = job.remaining.pop() else {
                let resolved = pane.resolve_close(job.id, &job.capture);
                if resolved
                    && job.completed.iter().any(|resource| {
                        tab_kinds::closer(resource.identity.kind())
                            .is_some_and(|closer| closer.checkpoint)
                    })
                {
                    self.checkpoint_layout();
                }
                return !resolved;
            };
            let resource = ResourcePlacementId {
                workspace: workspace.clone(),
                identity: identity.clone(),
            };
            let admitted: Result<Option<CloseHandle>, String> =
                match tab_kinds::closer(identity.kind()) {
                    Some(closer) => (closer.admit)(connection, job.id, &workspace, &identity),
                    None => Err("Unsupported close kind".to_owned()),
                };
            match admitted {
                Ok(Some(operation)) => {
                    job.active = Some(operation);
                    job.active_identity = Some(resource);
                    true
                }
                Ok(None) => {
                    if pane.settle_close_resource(job.id, &job.capture, &resource) {
                        job.completed.push(resource);
                    } else {
                        job.remaining.push((resource.workspace, resource.identity));
                    }
                    true
                }
                Err(error) => {
                    job.remaining.push((resource.workspace, resource.identity));
                    pane.fail_close(job.id, &job.capture, error, false);
                    job.terminal = true;
                    true
                }
            }
        });
        *self.close_jobs.borrow_mut() = jobs;
        // Publish only the decision flag, not an entire operation on every tick.
        let waiting = self
            .close_jobs
            .borrow()
            .iter()
            .filter_map(|job| self.close_needs_decision(job.id).then_some(job.id))
            .collect::<Vec<_>>();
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
        let requirement = assess_window_close(self, kind.copy());
        self.request_window_close_with(requirement, on_confirm, on_cancel);
    }

    /// Presents or bypasses window close confirmation using caller-supplied policy and copy.
    pub(crate) fn request_window_close_with(
        &self,
        requirement: CloseKind,
        on_confirm: Rc<dyn Fn()>,
        on_cancel: Rc<dyn Fn()>,
    ) {
        match requirement {
            CloseKind::Direct | CloseKind::Decide(_) => {
                self.window_close.set(None);
                on_confirm();
            }
            CloseKind::Confirm(prompt) => {
                if self.window_close.with_untracked(|w| w.is_some()) {
                    return;
                }
                let id = self.window_close_sequence.get().wrapping_add(1);
                self.window_close_sequence.set(id);
                self.window_close.set(Some(WindowCloseRequest {
                    id,
                    prompt,
                    on_confirm,
                    on_cancel,
                }));
            }
        }
    }

    pub(crate) fn cancel_window_close(&self) {
        if let Some(request) = self.window_close.with_untracked(|w| w.clone()) {
            self.window_close.set(None);
            (request.on_cancel)();
        }
    }

    pub(crate) fn confirm_window_close(&self) {
        if let Some(request) = self.window_close.with_untracked(|w| w.clone()) {
            self.window_close.set(None);
            (request.on_confirm)();
        }
    }
}

#[cfg(test)]
mod order_tests {
    use octarium_domain::workspace::WorkspaceFileId;

    use super::*;

    /// A window close must offer unsaved-file decisions before it stops any
    /// session or terminal process.
    #[test]
    fn unsaved_files_settle_before_processes() {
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
