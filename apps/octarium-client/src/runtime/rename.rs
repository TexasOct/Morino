//! Captured workspace/session rename, original request custody and non-replaying probes.
use octarium_sync::PoisonExt;
pub(crate) use octarium_ui_sessions::controller::naming::SessionCapture;
use octarium_ui_sessions::controller::naming::SessionTicket;
pub(crate) use octarium_ui_surface::window::rename::RenamePhase as Phase;

use super::*;
use crate::ipc::{RegistryCommandObservation, RegistryCommandOutcome};

#[cfg(test)]
pub(crate) mod tests;

pub(crate) use super::{
    project::ProjectCapture,
    workspace::controller::naming::{Capture, validate_name},
};

#[derive(Clone)]
enum RegistryCapture {
    Workspace(Capture),
    Project(ProjectCapture),
}

impl RegistryCapture {
    fn scope(&self) -> (u64, &ServiceId) {
        match self {
            Self::Workspace(capture) => (capture.request, &capture.service),
            Self::Project(capture) => (capture.request, &capture.service),
        }
    }

    fn command(&self, model: &Snapshot, name: &str) -> Result<Command, String> {
        match self {
            Self::Workspace(c) => c.command(
                model.matches_registry(c.request, &c.service),
                &model.workspaces,
                name,
            ),
            Self::Project(c) => c.rename(
                model.matches_registry(c.request, &c.service),
                &model.projects,
                name,
            ),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Ticket(Arc<Mutex<State>>);
struct State {
    phase: Phase,
    observation: Option<RegistryCommandObservation>,
    checking: bool,
    expected: Option<(RegistryCapture, String)>,
    results: Arc<Mutex<Option<RegistryCommandOutcome>>>,
}

impl Ticket {
    fn pending() -> Self {
        Self(Arc::new(Mutex::new(State {
            phase: Phase::Pending,
            observation: None,
            checking: false,
            expected: None,
            results: Arc::new(Mutex::new(None)),
        })))
    }
    pub(crate) fn phase(&self) -> Phase {
        self.0.lock_or_recover().phase.clone()
    }
    /// Completion belongs to the original ticket, not the currently connected
    /// backend or the runtime polling loop. Shutdown cannot strand its receipt.
    fn deliver(&self, result: RegistryCommandOutcome) {
        let mut state = self.0.lock_or_recover();
        if let Some((capture, name)) = &state.expected {
            state.phase = receipt_phase(capture, name, &result);
        }
        state.checking = false;
        *state.results.lock_or_recover() = Some(result);
    }
    /// Only observes the original lane; never submits the mutation again.
    pub(crate) fn check(&self) -> Result<(), String> {
        let mut state = self.0.lock_or_recover();
        if !matches!(state.phase, Phase::Unknown(_)) || state.checking {
            return Err("The original rename is not available for observation".into());
        }
        let observation = state
            .observation
            .clone()
            .ok_or("No original rename receipt is available")?;
        state.checking = true;
        let ticket = self.clone();
        crate::async_runtime::spawn(async move {
            // The worker validates the exact receipt before publishing success.
            let result = observation.observe_async().await;
            ticket.deliver(result);
        });
        Ok(())
    }
}

// Results live with the operation job, including after navigation. A ticket has
// no cancellation behavior; dropping the window cannot cancel an admitted RPC.
fn ticket_results(ticket: &Ticket) -> Arc<Mutex<Option<RegistryCommandOutcome>>> {
    ticket.0.lock_or_recover().results.clone()
}

/// A mailbox admission is not RPC admission. If the receiver disappears, the
/// queued owner must finish its unsent ticket without inventing an unknown RPC.
pub(super) struct Queued(Option<(RegistryCapture, String, Ticket)>);
impl Queued {
    pub(super) fn dispatch(mut self, worker: &mut Worker) {
        let (capture, name, ticket) = self.0.take().expect("queued rename consumed once");
        worker.begin_registry_rename(capture, name, ticket);
    }
}
impl Drop for Queued {
    fn drop(&mut self) {
        if let Some((_, _, ticket)) = self.0.take() {
            ticket.0.lock_or_recover().phase =
                Phase::Failed("The connection closed before the rename was sent".into());
        }
    }
}

pub(super) struct Job {
    capture: RegistryCapture,
    name: String,
    ticket: Ticket,
}

impl Connection {
    pub(crate) fn rename_workspace(
        &self,
        capture: Capture,
        name: String,
    ) -> Result<Ticket, String> {
        self.rename_registry(RegistryCapture::Workspace(capture), name)
    }

    pub(crate) fn rename_project(
        &self,
        capture: ProjectCapture,
        name: String,
    ) -> Result<Ticket, String> {
        self.rename_registry(RegistryCapture::Project(capture), name)
    }

    fn rename_registry(&self, capture: RegistryCapture, name: String) -> Result<Ticket, String> {
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != capture.scope().0
        {
            return Err("The captured registry observation changed".into());
        }
        let ticket = Ticket::pending();
        self.panes
            .try_send(PaneIntent::RenameRegistry(Queued(Some((
                capture,
                name,
                ticket.clone(),
            )))))
            .map_err(|_| "The rename command mailbox is busy or unavailable".to_owned())?;
        Ok(ticket)
    }
}

const MAX_UNRESOLVED_RENAMES: usize = 8;

impl Worker {
    fn project_rename_already_projected(
        &self,
        capture: &ProjectCapture,
        result: &RegistryCommandOutcome,
    ) -> bool {
        let RegistryCommandOutcome::Completed(result) = result else {
            return false;
        };
        let CommandResult::ProjectRenamed {
            generation,
            revision,
            name,
            ..
        } = result.as_ref()
        else {
            return false;
        };
        let mut rows = self
            .model
            .projects
            .iter()
            .filter(|row| row.id == capture.project);
        self.current_registry(capture.request, &capture.service)
            && rows.next().is_some_and(|row| {
                row.version.as_ref().is_some_and(|version| {
                    version.generation == *generation
                        && (version.revision > *revision
                            || (version.revision == *revision && row.title == *name))
                })
            })
            && rows.next().is_none()
    }

    pub(super) fn poll_workspace_rename(&mut self) -> bool {
        let jobs = std::mem::take(&mut self.renames);
        let mut changed = false;
        for (backend, job) in jobs {
            let Some(result) = ticket_results(&job.ticket).lock_or_recover().take() else {
                self.renames.insert(backend, job);
                continue;
            };
            changed = true;
            let phase = receipt_phase(&job.capture, &job.name, &result);
            if let RegistryCapture::Project(capture) = &job.capture
                && ((phase == Phase::Completed
                    && !self.project_rename_already_projected(capture, &result))
                    || matches!(
                        &result, RegistryCommandOutcome::Failed(error)
                            if matches!(error.code, octarium_api::ErrorCode::StaleRevision | octarium_api::ErrorCode::StaleService | octarium_api::ErrorCode::NotFound)
                    ))
            {
                self.refresh_registry(capture.request, &capture.service);
            }
            if phase == Phase::Completed
                && let RegistryCapture::Workspace(capture) = &job.capture
                && let RegistryCommandOutcome::Completed(result) = result
                && let CommandResult::WorkspaceRenamed {
                    workspace,
                    name,
                    naming,
                    ..
                } = *result
                && self.model.registry_service.as_ref() == Some(&capture.service)
                && let Some(row) = self
                    .model
                    .workspaces
                    .iter_mut()
                    .find(|row| row.key == workspace)
                && row
                    .naming
                    .as_ref()
                    .is_some_and(|current| current.revision <= naming.revision)
            {
                // Publish only a proven original receipt, never through a replaced
                // backend owner or over a newer naming revision.
                row.title = name;
                row.naming = Some(naming);
            }
            let settled = matches!(phase, Phase::Completed | Phase::Failed(_));
            {
                let mut state = job.ticket.0.lock_or_recover();
                // Production tickets advance when their original executor delivers.
                // A later probe may already have delivered a stronger receipt while
                // this poll was publishing an earlier observation.
                if state.expected.is_none() {
                    state.phase = phase;
                    state.checking = false;
                }
            }
            if !settled {
                self.renames.insert(backend, job);
            }
        }
        changed
    }

    #[cfg(test)]
    pub(super) fn begin_workspace_rename(
        &mut self,
        capture: Capture,
        name: String,
        ticket: Ticket,
    ) {
        self.begin_registry_rename(RegistryCapture::Workspace(capture), name, ticket);
    }

    fn begin_registry_rename(&mut self, capture: RegistryCapture, name: String, ticket: Ticket) {
        let (request, service) = capture.scope();
        let admitted = (|| {
            if self.stop.load(Ordering::Acquire) {
                return Err("The connection closed before the rename was sent".to_owned());
            }
            if self.renames.contains_key(&service.backend) {
                return Err("An original registry rename is still unresolved".to_owned());
            }
            if self.renames.len() >= MAX_UNRESOLVED_RENAMES {
                return Err("Original registry rename custody is at capacity".to_owned());
            }
            if !self.current_registry(request, service) {
                return Err("The captured registry authority changed".into());
            }
            let prepared = self
                .daemons
                .control_for_service(&self.backend, service)?
                .prepare_registry_command(service, &capture.command(&self.model, &name)?)
                .map_err(|e| e.to_string())?;
            // Preparation can block on a new control-lane handshake. It has
            // reserved an identity, not sent a mutation. Fence shutdown and
            // navigation again before admitting the independent executor.
            if self.stop.load(Ordering::Acquire) {
                return Err("The connection closed before the rename was sent".to_owned());
            }
            if self.request.load(Ordering::Acquire) != request {
                return Err("The captured registry observation changed".to_owned());
            }
            {
                let mut state = ticket.0.lock_or_recover();
                state.observation = Some(prepared.observation());
                state.expected = Some((capture.clone(), name.clone()));
            }
            let original = ticket.clone();
            crate::async_runtime::spawn(async move {
                let result = prepared.execute_async().await;
                original.deliver(result);
            });
            Ok(())
        })();
        if let Err(error) = admitted {
            ticket.0.lock_or_recover().phase = Phase::Failed(error);
            return;
        }
        self.renames.insert(
            service.backend.clone(),
            Job {
                capture,
                name,
                ticket,
            },
        );
    }
}

fn receipt_phase(capture: &RegistryCapture, name: &str, result: &RegistryCommandOutcome) -> Phase {
    match result {
        RegistryCommandOutcome::Completed(result) => match (capture, result.as_ref()) {
            (
                RegistryCapture::Workspace(capture),
                CommandResult::WorkspaceRenamed {
                    workspace,
                    name: received,
                    naming,
                    revision,
                },
            ) if workspace == &capture.workspace
                && received == name
                && Some(naming.revision) == capture.naming.revision.checked_add(1)
                && naming.auto_name_settled
                && naming.provenance
                    == octarium_domain::workspace::WorkspaceNameProvenance::User
                && *revision >= naming.revision =>
            {
                Phase::Completed
            }
            (
                RegistryCapture::Project(capture),
                CommandResult::ProjectRenamed {
                    backend,
                    project,
                    generation,
                    revision,
                    name: received,
                },
            ) if backend == &capture.service.backend
                && project == &capture.project
                && generation == &capture.version.generation
                && Some(*revision) == capture.version.revision.checked_add(1)
                && received == name =>
            {
                Phase::Completed
            }
            _ => Phase::Unknown("The original reply does not prove this exact rename".into()),
        },
        RegistryCommandOutcome::Failed(error) => Phase::Failed(error.to_string()),
        RegistryCommandOutcome::Pending => Phase::Unknown(
            "The original rename is still pending; check its receipt without resending".into(),
        ),
        RegistryCommandOutcome::Unknown(reason) => Phase::Unknown(reason.clone()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameError {
    Invalid,
    Duplicate,
    Unavailable,
}

impl std::fmt::Display for NameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Invalid => "Use a trimmed name of 1–256 bytes without control characters",
            Self::Duplicate => "A workspace in this project already has that name",
            Self::Unavailable => "Workspace unavailable",
        })
    }
}

pub(crate) fn validate_registry_name(name: &str) -> Result<(), NameError> {
    if name.trim().is_empty()
        || name.trim() != name
        || name.len() > 256
        || name.chars().any(char::is_control)
    {
        return Err(NameError::Invalid);
    }
    Ok(())
}

fn session_current(capture: &SessionCapture, model: &Snapshot) -> bool {
    capture.current(model.request, model.observed_scope(), &model.sessions)
}

pub(super) struct SessionQueued(Option<(SessionCapture, String, SessionTicket)>);

impl Drop for SessionQueued {
    fn drop(&mut self) {
        if let Some((_, _, ticket)) = self.0.take() {
            ticket.fail_before_dispatch("The connection closed before the rename was sent".into());
        }
    }
}

impl SessionQueued {
    pub(super) fn dispatch(mut self, worker: &mut Worker) {
        let (capture, name, ticket) = self.0.take().expect("queued rename consumed once");
        if worker.stop.load(Ordering::Acquire)
            || worker.request.load(Ordering::Acquire) != capture.request
            || !session_current(&capture, &worker.model)
        {
            ticket.fail_before_dispatch("The captured session observation changed".into());
            return;
        }
        let workspace = capture.session.workspace.clone();
        let service = capture.service.clone();
        if let Err(error) = worker.session_renames.start(
            crate::async_runtime::runtime(),
            capture,
            name,
            ticket.clone(),
            || {
                let observation = worker.observation.as_ref()?;
                (observation.service == service && observation.workspace.key() == &workspace).then(
                    || {
                        let owner: Arc<dyn Send + Sync> = observation.workspace.clone();
                        (observation.backend.clone(), owner)
                    },
                )
            },
        ) {
            ticket.fail_before_dispatch(error);
        }
    }
}

impl Connection {
    pub(crate) fn rename_session(
        &self,
        capture: SessionCapture,
        name: String,
    ) -> Result<SessionTicket, String> {
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != capture.request
        {
            return Err("The captured session observation changed".into());
        }
        let ticket = SessionTicket::default();
        self.panes
            .try_send(PaneIntent::RenameSession(SessionQueued(Some((
                capture,
                name,
                ticket.clone(),
            )))))
            .map_err(|_| "The rename command mailbox is busy or unavailable".to_owned())?;
        Ok(ticket)
    }
}
