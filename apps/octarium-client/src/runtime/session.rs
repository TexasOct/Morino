//! Session mailbox wiring, creation receipts and retired observer custody.

pub(crate) mod closing;
pub(super) mod details;
#[cfg(test)]
pub(crate) use details::INITIAL_DETAIL_TIMELINE_LIMIT;
pub(crate) mod history;
pub(crate) mod lane;

use octarium_api::commands::{PromptMode, SessionInitialState};
use octarium_domain::session::PromptImage;
use octarium_sync::PoisonExt;

use crate::runtime::*;

pub(crate) type FirstPromptReceipt = Arc<Mutex<Option<bool>>>;

#[derive(Clone, Debug)]
pub(crate) struct FirstSession {
    pub(crate) initial: SessionInitialState,
    pub(crate) text: String,
    pub(crate) images: Vec<PromptImage>,
    pub(crate) receipt: FirstPromptReceipt,
}

impl Connection {
    /// The session mailbox: the composer's `SessionPort`, and focus,
    /// inspection and created-session receipts for the App.
    pub(crate) fn sessions(&self) -> &Rc<SessionMailbox> {
        &self.sessions
    }

    /// Ask the daemon for one new session in `workspace`. `submission` is the
    /// App's sequence; the outcome is published as `Snapshot::{creating, created}`
    /// and the original request is never replayed.
    pub(crate) fn create_session(
        &self,
        workspace: WorkspaceKey,
        submission: u64,
        first: Option<FirstSession>,
    ) -> Result<(), String> {
        if self.stop.load(Ordering::Acquire) {
            return Err("The connection worker has stopped".into());
        }
        self.creations
            .try_send((workspace, submission, first))
            .map_err(|_| "A session is already being created; try again shortly".into())
    }
}

impl Worker {
    pub(super) fn withdraw_sessions(&mut self) {
        self.file_creates.admissions.withdraw();
        self.model.viewport_previews.clear();
        self.model.viewport_handoffs.clear();
        self.viewport_handoffs.clear();
        self.inbox.clear_detail_readings();
        if let Some(observation) = &mut self.observation {
            observation.details.clear();
            observation.sessions.withdraw_workspace_observation();
        }
    }

    pub(super) fn retire_sessions(&mut self) {
        self.file_creates.admissions.withdraw();
        self.model.viewport_previews.clear();
        self.model.viewport_handoffs.clear();
        self.viewport_handoffs.clear();
        self.inbox.clear_detail_readings();
        if let Some(mut observation) = self.observation.take() {
            observation.sessions.withdraw_workspace_observation();
            if observation.sessions.has_permission_receipts() || observation.sessions.has_custody()
            {
                self.retired_sessions.push(observation.sessions);
            }
        }
    }

    pub(super) fn poll_retired_sessions(&mut self) -> bool {
        let mut changed = false;
        for owner in &mut self.retired_sessions {
            let polled = owner.poll();
            for key in polled.dirty_sessions {
                self.inbox.mark_dirty(key);
            }
            changed |= polled.needs_frame;
        }
        // Settled unknown/accepted tombstones still fence a later revisit.
        self.retired_sessions
            .retain(|owner| owner.has_permission_receipts() || owner.has_custody());
        changed
    }

    /// Adopt one session pass's App-level effect.
    fn adopt(&mut self, outcome: Outcome) -> bool {
        let mut changed = outcome.changed;
        if let Some(error) = outcome.error {
            changed |= self.model.error.as_ref() != Some(&error);
            self.model.error = Some(error);
        }
        changed
    }

    pub(super) fn apply_edits(&mut self) -> bool {
        let outcome = self.inbox.apply_edits(&mut self.session);
        self.adopt(outcome)
    }

    pub(super) fn commands(&mut self) -> bool {
        let mut changed = self.pane_commands();
        let workspaces = &self.model.workspaces;
        let project = |workspace: &WorkspaceKey| {
            workspaces
                .iter()
                .find(|row| &row.key == workspace)
                .map(|row| row.project_id.clone())
        };
        let (backend, owner) = match self.observation.as_mut() {
            Some(observation) => (Some(&observation.backend), Some(&mut observation.sessions)),
            None => (None, None),
        };
        let request = self.request.load(Ordering::Acquire);
        let outcome = self.inbox.dispatch_with_visible_viewports(
            &mut self.session,
            Admission {
                request,
                published: self.model.request,
                backend,
                owner,
                snapshots: &self.snapshots,
                project: &project,
            },
            |key, measured_at| {
                self.reading_demand
                    .lock_or_recover()
                    .as_ref()
                    .is_some_and(|demand| {
                        demand.viewport_visible(
                            request,
                            self.model.service.as_ref(),
                            key,
                            measured_at,
                        )
                    })
            },
        );
        changed |= self.adopt(outcome);
        let visible = self
            .reading_demand
            .lock_or_recover()
            .as_ref()
            .map(|demand| demand.visible_keys(request, self.model.service.as_ref()))
            .unwrap_or_default();
        self.remember_viewports(visible);
        changed
    }

    /// Admit at most one explicit creation, and only for the workspace this
    /// worker observes at the App's current request.
    pub(super) fn create_sessions(&mut self) -> bool {
        let Ok((workspace, submission, first)) = self.creation_intents.try_recv() else {
            return false;
        };
        let result = if self.creation.is_some() {
            Err("A session is already being created".to_owned())
        } else if self.request.load(Ordering::Acquire) != self.model.request
            || self.model.selected.as_ref() != Some(&workspace)
        {
            Err("The workspace changed before the session was requested".to_owned())
        } else {
            match self.observation.as_ref() {
                Some(observation) if observation.workspace.key() == &workspace => {
                    let command = match &first {
                        Some(first) => Command::CreateSessionInitialized {
                            workspace: workspace.clone(),
                            initial: first.initial.clone(),
                        },
                        None => Command::CreateSession {
                            workspace: workspace.clone(),
                        },
                    };
                    observation
                        .backend
                        .command(command)
                        .map(|handle| (handle, observation.backend.clone()))
                        .map_err(|error| error.to_string())
                }
                _ => Err("This workspace is not observed yet".to_owned()),
            }
        };
        match result {
            Ok((handle, backend)) => {
                self.model.creating = Some(submission);
                self.creation = Some(Creation {
                    request: self.model.request,
                    submission,
                    workspace,
                    handle,
                    first,
                    backend,
                });
            }
            Err(error) => {
                if let Some(first) = first {
                    *first.receipt.lock_or_recover() = Some(false);
                }
                self.model.creation_settled = submission;
                self.model.error = Some(format!("Could not create a session: {error}"));
            }
        }
        true
    }

    /// Settle the original creation once: a correlated receipt names the new
    /// session; any other outcome is reported and never replayed.
    pub(super) fn poll_creation(&mut self) -> bool {
        let Some(creation) = &self.creation else {
            return false;
        };
        let result = match creation.handle.try_poll() {
            Ok(RequestPoll::Pending) => return false,
            Err(error) if error.code == ErrorCode::Busy => return false,
            Err(error) => Err(format!("its outcome could not be observed ({error})")),
            Ok(RequestPoll::Ready(Ok(CommandResult::SessionCreated(session))))
                if session.workspace == creation.workspace =>
            {
                Ok(session)
            }
            Ok(RequestPoll::Ready(Err(error))) => Err(error.to_string()),
            Ok(RequestPoll::Ready(Ok(_))) => Err("the daemon returned an unexpected result".into()),
        };
        let Some(creation) = self.creation.take() else {
            return false;
        };
        self.model.creating = None;
        self.model.creation_settled = creation.submission;
        match result {
            Ok(session) => {
                // Publish ordinary tab creation independently of prompt delivery.
                self.model.created = Some((creation.submission, session.clone()));
                if let Some(first) = creation.first {
                    let command = if first.images.is_empty() {
                        Command::Prompt {
                            session,
                            text: first.text,
                            mode: PromptMode::Prompt,
                        }
                    } else {
                        Command::PromptWithImages {
                            session,
                            text: first.text,
                            images: first.images,
                            mode: PromptMode::Prompt,
                        }
                    };
                    // Keep each admitted outcome, but never replay an uncertain send.
                    match creation.backend.command(command) {
                        Ok(handle) => {
                            self.first_prompts
                                .push((creation.request, handle, first.receipt))
                        }
                        Err(error) => {
                            *first.receipt.lock_or_recover() = Some(false);
                            if self.model.request == creation.request {
                                self.model.error =
                                    Some(format!("Could not send the first message: {error}"));
                            }
                        }
                    }
                }
            }
            Err(error) => {
                if let Some(first) = creation.first {
                    *first.receipt.lock_or_recover() = Some(false);
                }
                self.model.error = Some(format!(
                    "Could not create a session: {error}. It was not retried."
                ))
            }
        }
        true
    }

    pub(super) fn poll_first_prompts(&mut self) -> bool {
        let mut changed = false;
        self.first_prompts.retain(|(request, handle, receipt)| {
            let error = match handle.try_poll() {
                Ok(RequestPoll::Pending) => return true,
                Err(error) if error.code == ErrorCode::Busy => return true,
                Ok(RequestPoll::Ready(Ok(CommandResult::Delivered(_)))) => None,
                Ok(RequestPoll::Ready(Err(error))) | Err(error) => Some(error.to_string()),
                Ok(RequestPoll::Ready(Ok(_))) => Some("unexpected prompt result".into()),
            };
            *receipt.lock_or_recover() = Some(error.is_none());
            if *request == self.model.request
                && let Some(error) = error
            {
                self.model.error = Some(format!(
                    "First message not confirmed: {error}. It was not retried."
                ));
                changed = true;
            }
            false
        });
        changed
    }
}
