//! Runtime custody is independent of BackendOwner and foreground selection.
//! The host revalidates its workspace observation and supplies the acquired lane
//! to Files, which owns preparation, dispatch admission and settlement.
use octarium_api::BackendError;
#[cfg(test)]
use octarium_sync::PoisonExt;

use crate::runtime::*;

#[cfg(test)]
pub(crate) use octarium_ui_files::create::coordinator;
use octarium_ui_files::create::coordinator::{
    AcquiredDirectory, Admission, Admissions, Coordinator, QueuedPreparation, RootTicket,
};
#[cfg(test)]
pub(crate) mod tests;

#[derive(Clone, Default)]
pub(in crate::runtime) struct Owner {
    coordinator: Coordinator,
    pub(in crate::runtime) admissions: Admissions,
    #[cfg(test)]
    pub(super) refresh_attempts: Arc<Mutex<Option<Vec<FilesIntent>>>>,
}

#[derive(Clone)]
pub(crate) struct Capture {
    pub(crate) scope: FilesScope,
    /// Acquired workspace service, not the daemon control epoch.
    pub(crate) service: ServiceId,
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct Ticket(Arc<Mutex<State>>, Admission);
#[cfg(test)]
enum State {
    Queued,
    Started(coordinator::Ticket),
    Refused(BackendError),
}
#[cfg(test)]
impl Ticket {
    /// Explicit form dismissal may withdraw only this unsent preparation. A
    /// false result is not proof of dispatch or completion. Dropping an observer
    /// never withdraws an already-admitted original or abandons its receipt.
    pub(crate) fn withdraw(&self) -> bool {
        self.1.withdraw()
    }

    /// None is mailbox admission only; started work reports the original and its observation.
    pub(crate) fn progress(&self) -> Result<Option<coordinator::Progress>, BackendError> {
        let state = self.0.lock_or_recover();
        match &*state {
            State::Queued => Ok(None),
            State::Started(ticket) => Ok(Some(ticket.progress())),
            State::Refused(error) => Err(error.clone()),
        }
    }
}

#[cfg(test)]
pub(in crate::runtime) struct Queued(Option<(Capture, String, String, Admission, Ticket)>);
#[cfg(test)]
impl Queued {
    pub(in crate::runtime) fn dispatch(mut self, worker: &mut Worker) {
        let (capture, parent, name, admission, ticket) =
            self.0.take().expect("consume queued create once");
        let result = worker.begin_file_create(capture, parent, name, admission.clone());
        *ticket.0.lock_or_recover() = match result {
            Ok(started) => State::Started(started),
            Err(error) => {
                admission.withdraw();
                State::Refused(error)
            }
        };
    }
}

#[cfg(test)]
impl Drop for Queued {
    fn drop(&mut self) {
        if let Some((_, _, _, admission, ticket)) = self.0.take() {
            admission.withdraw();
            *ticket.0.lock_or_recover() =
                State::Refused(refused("The connection closed before file-create dispatch"));
        }
    }
}

#[cfg(test)]
impl Connection {
    /// Delay the real authenticated Execute result at the UI-facing ticket boundary.
    pub(crate) fn probe_file_create_reply(
        &self,
        probe: impl FnOnce(&octarium_api::files::operations::FileCreateObservation) + Send + 'static,
    ) {
        self.file_creates
            .coordinator
            .probe_execute_reply(Box::new(probe));
    }
}

impl Connection {
    #[cfg(test)]
    pub(crate) fn create_file(
        &self,
        capture: Capture,
        parent: String,
        name: String,
    ) -> Result<Ticket, BackendError> {
        self.admit_file_create(capture.scope.request, |admission| {
            let ticket = Ticket(Arc::new(Mutex::new(State::Queued)), admission.clone());
            let queued = Queued(Some((capture, parent, name, admission, ticket.clone())));
            (PaneIntent::CreateFile(queued), ticket)
        })
    }

    fn admit_file_create<T>(
        &self,
        request: u64,
        build: impl FnOnce(Admission) -> (PaneIntent, T),
    ) -> Result<T, BackendError> {
        self.file_creates
            .admissions
            .register(request, &self.request, &self.stop, |admission| {
                let (intent, ticket) = build(admission);
                self.panes.try_send(intent).map_err(|_| {
                    BackendError::new(ErrorCode::Busy, "File-create mailbox is unavailable")
                })?;
                Ok(ticket)
            })
    }
}

impl Worker {
    #[cfg(test)]
    fn begin_file_create(
        &self,
        capture: Capture,
        parent: String,
        name: String,
        admission: Admission,
    ) -> Result<coordinator::Ticket, BackendError> {
        let (workspace, daemon) = self.file_create_workspace(&capture)?;
        self.file_creates.coordinator.create(
            acquired_directory(workspace),
            daemon,
            parent,
            name,
            admission,
        )
    }

    /// Revalidate the captured observation once, before acquiring a live grant.
    /// Later confirmation uses only that grant plus the shared atomic fence.
    fn file_create_workspace(
        &self,
        capture: &Capture,
    ) -> Result<(Arc<RemoteWorkspace>, ServiceId), BackendError> {
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != capture.scope.request
            || self.model.request != capture.scope.request
            || !self.model.connected
            || self.model.selected.as_ref() != Some(&capture.scope.workspace)
            || self.model.files.scope.as_ref() != Some(&capture.scope)
            || self.model.service.as_ref() != Some(&capture.service)
        {
            return Err(refused(
                "The captured file-create scope is no longer current",
            ));
        }
        let observation = self
            .observation
            .as_ref()
            .filter(|owner| {
                owner.workspace.key() == &capture.scope.workspace
                    && owner.service == capture.service
            })
            .ok_or_else(|| refused("The captured workspace observation is unavailable"))?;
        let state = observation.sessions.workspace_observation();
        if state.closed || state.released || state.refreshing || state.error.is_some() {
            return Err(refused("The captured workspace observation was withdrawn"));
        }
        let workspace = observation.workspace.clone();
        // This pure bootstrap reading is the acquired lane's daemon identity.
        // observation.service belongs to the workspace and has a different epoch.
        let daemon = workspace
            .daemon_service_id()
            .map_err(|_| refused("The acquired daemon identity is unavailable"))?;
        Ok((workspace, daemon))
    }
}

fn refused(detail: &str) -> BackendError {
    BackendError::new(ErrorCode::StaleRevision, detail)
}

pub(in crate::runtime) fn register_create_target(
    workspace: &RemoteWorkspace,
) -> octarium_client_ipc::file_create::FileCreateTarget {
    octarium_client_ipc::file_create::FileCreateTarget::new(
        workspace.requests().clone(),
        workspace.key().clone(),
        &workspace.bootstrap(),
    )
}

fn acquired_directory(workspace: Arc<RemoteWorkspace>) -> AcquiredDirectory {
    AcquiredDirectory::new(register_create_target(&workspace), workspace)
}

pub(in crate::runtime) struct PreparationQueued(Capture, QueuedPreparation);
impl PreparationQueued {
    pub(in crate::runtime) fn dispatch(self, worker: &Worker) {
        let Self(capture, queued) = self;
        queued.start(&worker.file_creates.coordinator, || {
            let (workspace, daemon) = worker.file_create_workspace(&capture)?;
            Ok((acquired_directory(workspace), daemon))
        });
    }
}

impl Connection {
    #[cfg(test)]
    pub(crate) fn prepare_file_root(&self, capture: Capture) -> Result<RootTicket, BackendError> {
        self.prepare_file_directory(capture, String::new())
    }

    pub(crate) fn prepare_file_directory(
        &self,
        capture: Capture,
        parent_relative: String,
    ) -> Result<RootTicket, BackendError> {
        self.admit_file_create(capture.scope.request, |admission| {
            let (queued, ticket) = QueuedPreparation::new(parent_relative, admission);
            (
                PaneIntent::PrepareFileRoot(PreparationQueued(capture, queued)),
                ticket,
            )
        })
    }
}
