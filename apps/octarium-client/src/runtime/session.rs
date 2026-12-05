//! Session mailbox wiring, creation receipts and retired observer custody.

pub(crate) mod closing;
#[cfg(test)]
mod creation_tests;
pub(super) mod details;
#[cfg(test)]
pub(crate) use details::INITIAL_DETAIL_TIMELINE_LIMIT;
pub(crate) mod history;
pub(crate) mod lane;

use octarium_sync::PoisonExt;
pub(crate) use octarium_ui_sessions::controller::creation::{FirstPromptReceipt, FirstSession};

use crate::runtime::*;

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
        let observed = self
            .observation
            .as_ref()
            .map(|observation| (observation.workspace.key(), &observation.backend));
        match self.creations.begin(
            workspace,
            submission,
            first,
            (self.request.load(Ordering::Acquire), self.model.request),
            self.model.selected.as_ref(),
            observed,
        ) {
            Ok(()) => self.model.creating = Some(submission),
            Err(error) => {
                self.model.creation_settled = submission;
                self.model.error = Some(error);
            }
        }
        true
    }

    pub(super) fn poll_creation(&mut self) -> bool {
        let Some(settled) = self.creations.poll_creation() else {
            return false;
        };
        self.model.creating = None;
        self.model.creation_settled = settled.submission;
        match settled.result {
            Ok((session, first)) => {
                self.model.created = Some((settled.submission, session));
                if let Some(first) = first
                    && let Some(error) = self.creations.send_first(first, self.model.request)
                {
                    self.model.error = Some(error);
                }
            }
            Err(error) => self.model.error = Some(error),
        }
        true
    }

    pub(super) fn poll_first_prompts(&mut self) -> bool {
        if let Some(error) = self.creations.poll_first_prompts(self.model.request) {
            self.model.error = Some(error);
            return true;
        }
        false
    }
}
