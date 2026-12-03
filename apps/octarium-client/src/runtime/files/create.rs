//! Runtime custody is independent of BackendOwner and foreground selection.
//! The mounted Files controller uses a preparation ticket. Runtime owns the
//! captured lease and the final admission fence, not the form or receipt policy.
use octarium_api::{BackendError, files::operations::FileOperationIntent};
use octarium_sync::PoisonExt;

use crate::runtime::*;

pub(crate) mod coordinator;

use coordinator::{Admission, AdmissionFence, Coordinator, PreparationProgress, PreparationTicket};
#[cfg(test)]
pub(crate) mod tests;

const MAX_WAITING: usize = 8;

#[derive(Clone)]
pub(in crate::runtime) struct Owner {
    coordinator: Coordinator,
    fence: AdmissionFence,
    // Only atomics live here. Never hold this gate over IO, thread spawning,
    // workspace destruction or the action-slot lock.
    waiting: Arc<Mutex<Vec<Admission>>>,
    #[cfg(test)]
    pub(super) refresh_attempts: Arc<Mutex<Option<Vec<FilesIntent>>>>,
}

impl Owner {
    pub(in crate::runtime) fn new() -> Self {
        Self {
            coordinator: Coordinator::new(),
            fence: AdmissionFence::default(),
            waiting: Arc::default(),
            #[cfg(test)]
            refresh_attempts: Arc::default(),
        }
    }

    /// Navigation/stop and registration share this gate. Withdrawal only wins
    /// before the coordinator's final Admission CAS; dispatched originals live on.
    pub(in crate::runtime) fn withdraw(&self) {
        let mut waiting = self.waiting.lock_or_recover();
        let _ = self.fence.invalidate();
        Self::withdraw_waiting(&mut waiting);
    }

    pub(in crate::runtime) fn advance(
        &self,
        request: &AtomicU64,
        stop: &AtomicBool,
        next: u64,
    ) -> Result<(), String> {
        let mut waiting = self
            .waiting
            .try_lock()
            .map_err(|_| "File-create admission is busy; try navigation again".to_owned())?;
        if stop.load(Ordering::Acquire) {
            return Err("The connection worker has stopped".into());
        }
        self.fence.invalidate().map_err(|error| error.to_string())?;
        Self::withdraw_waiting(&mut waiting);
        request.store(next, Ordering::Release);
        Ok(())
    }

    pub(in crate::runtime) fn stop(&self, stop: &AtomicBool) {
        // Revocation and final dispatch admission share this atomic order, even
        // when registration holds the bookkeeping mutex. No UI-side wait.
        self.fence.close();
        stop.store(true, Ordering::Release);
        if let Ok(mut waiting) = self.waiting.try_lock() {
            Self::withdraw_waiting(&mut waiting);
        }
    }

    pub(in crate::runtime) fn withdraw_waiting(waiting: &mut Vec<Admission>) {
        for admission in waiting.drain(..) {
            admission.withdraw();
        }
    }
}

#[derive(Clone)]
#[allow(dead_code)] // Captured UI entry is intentionally not exposed yet.
pub(crate) struct Capture {
    pub(crate) scope: FilesScope,
    /// Acquired workspace service, not the daemon control epoch.
    pub(crate) service: ServiceId,
}

#[derive(Clone)]
pub(crate) struct Ticket(Arc<Mutex<State>>, Admission);
enum State {
    Queued,
    Started(coordinator::Ticket),
    Refused(BackendError),
}
impl Ticket {
    /// Explicit form dismissal may withdraw only this unsent preparation. A
    /// false result is not proof of dispatch or completion. Dropping an observer
    /// never withdraws an already-admitted original or abandons its receipt.
    #[allow(dead_code)] // The captured naming form is not exposed yet.
    pub(crate) fn withdraw(&self) -> bool {
        self.1.withdraw()
    }

    /// None is mailbox admission only; started work reports the original and its observation.
    #[allow(dead_code)] // Used by the future dialog, not a polling/replay owner.
    pub(crate) fn progress(&self) -> Result<Option<coordinator::Progress>, BackendError> {
        let state = self.0.lock_or_recover();
        match &*state {
            State::Queued => Ok(None),
            State::Started(ticket) => Ok(Some(ticket.progress())),
            State::Refused(error) => Err(error.clone()),
        }
    }
}

pub(in crate::runtime) struct Queued(Option<(Capture, String, String, Admission, Ticket)>);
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
    #[allow(dead_code)] // No New file control is enabled by this integration.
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

    /// Register only atomics and bounded mailbox work under the admission gate.
    /// Both immediate and capture-before-name commands share this revocation.
    fn admit_file_create<T>(
        &self,
        request: u64,
        build: impl FnOnce(Admission) -> (PaneIntent, T),
    ) -> Result<T, BackendError> {
        let mut waiting = self
            .file_creates
            .waiting
            .try_lock()
            .map_err(|_| BackendError::new(ErrorCode::Busy, "File-create admission is busy"))?;
        if self.stop.load(Ordering::Acquire) || self.request.load(Ordering::Acquire) != request {
            return Err(refused("The captured file-create scope was withdrawn"));
        }
        waiting.retain(Admission::is_waiting);
        if waiting.len() == MAX_WAITING {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "File-create preparation capacity is exhausted",
            ));
        }
        let admission = self.file_creates.fence.admission()?;
        let (intent, ticket) = build(admission.clone());
        self.panes.try_send(intent).map_err(|_| {
            BackendError::new(ErrorCode::Busy, "File-create mailbox is unavailable")
        })?;
        // Opportunistic bookkeeping only: the shared fence already prevents a
        // final admission after stop, including after this last stop read.
        if self.stop.load(Ordering::Acquire) {
            admission.withdraw();
        }
        waiting.push(admission);
        Ok(ticket)
    }
}

impl Worker {
    fn begin_file_create(
        &self,
        capture: Capture,
        parent: String,
        name: String,
        admission: Admission,
    ) -> Result<coordinator::Ticket, BackendError> {
        let (workspace, daemon) = self.file_create_workspace(&capture)?;
        self.file_creates
            .coordinator
            .create(workspace, daemon, parent, name, admission)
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

// Lexical parent preparation. The eventual form never supplies a new path or
// acquired owner on confirmation; queued teardown is definitely unsent.

#[derive(Clone)]
pub(crate) struct RootTicket {
    state: Arc<Mutex<PreparationState>>,
    admission: Admission,
}

enum PreparationState {
    Queued,
    Started(PreparationTicket),
    Refused(BackendError),
}

impl RootTicket {
    /// Mailbox admission is not a live grant or a durable original.
    pub(crate) fn progress(&self) -> Result<Option<PreparationProgress>, BackendError> {
        match &*self.state.lock_or_recover() {
            PreparationState::Queued => Ok(None),
            PreparationState::Started(ticket) => Ok(Some(ticket.progress())),
            PreparationState::Refused(error) => Err(error.clone()),
        }
    }
    #[cfg(test)]
    pub(crate) fn confirm(&self, name: String) -> Result<(), BackendError> {
        self.confirm_kind(name, octarium_api::files::operations::FileCreateKind::File)
    }

    pub(crate) fn confirm_kind(
        &self,
        name: String,
        kind: octarium_api::files::operations::FileCreateKind,
    ) -> Result<(), BackendError> {
        match &*self.state.lock_or_recover() {
            PreparationState::Queued => Err(BackendError::new(
                ErrorCode::Busy,
                "Directory capture has not started",
            )),
            PreparationState::Started(ticket) => ticket.confirm_kind(name, kind),
            PreparationState::Refused(error) => Err(error.clone()),
        }
    }
    #[allow(dead_code)] // Explicit dismissal only; observer Drop is not cancel.
    pub(crate) fn withdraw(&self) -> bool {
        match &*self.state.lock_or_recover() {
            PreparationState::Started(ticket) => ticket.withdraw(),
            _ => self.admission.withdraw(),
        }
    }
}

pub(in crate::runtime) struct PreparationQueued(Option<(Capture, String, RootTicket)>);
impl PreparationQueued {
    pub(in crate::runtime) fn dispatch(mut self, worker: &Worker) {
        let (capture, parent_relative, ticket) =
            self.0.take().expect("consume queued root capture once");
        let result = (|| {
            let (workspace, daemon) = worker.file_create_workspace(&capture)?;
            worker.file_creates.coordinator.prepare_directory(
                &workspace,
                daemon,
                parent_relative,
                ticket.admission.clone(),
            )
        })();
        *ticket.state.lock_or_recover() = match result {
            Ok(started) => PreparationState::Started(started),
            Err(error) => {
                ticket.admission.withdraw();
                PreparationState::Refused(error)
            }
        };
    }
}

impl Drop for PreparationQueued {
    fn drop(&mut self) {
        if let Some((_, _, ticket)) = self.0.take() {
            ticket.admission.withdraw();
            *ticket.state.lock_or_recover() = PreparationState::Refused(refused(
                "The connection closed before directory capture started",
            ));
        }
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
            let ticket = RootTicket {
                state: Arc::new(Mutex::new(PreparationState::Queued)),
                admission,
            };
            (
                PaneIntent::PrepareFileRoot(PreparationQueued(Some((
                    capture,
                    parent_relative,
                    ticket.clone(),
                )))),
                ticket,
            )
        })
    }
}

// Explicit inspection of an in-memory original. No Execute path or binding
// to foreground selection.

#[derive(Clone)]
pub(crate) struct RecoveryTicket {
    intent: FileOperationIntent,
    state: Arc<Mutex<RecoveryState>>,
}
enum RecoveryState {
    Queued,
    Inspecting(coordinator::Ticket),
    Refused(BackendError),
}
pub(crate) use octarium_ui_files::create_receipts::InspectProgress as RecoveryProgress;
impl RecoveryTicket {
    pub(crate) fn progress(&self) -> RecoveryProgress {
        match &*self.state.lock_or_recover() {
            RecoveryState::Queued => RecoveryProgress::Queued,
            RecoveryState::Inspecting(ticket) => {
                RecoveryProgress::Inspecting(Box::new(ticket.progress()))
            }
            RecoveryState::Refused(error) => RecoveryProgress::Refused(error.clone()),
        }
    }
}

pub(in crate::runtime) struct RecoveryQueued(Option<RecoveryTicket>);
impl RecoveryQueued {
    pub(in crate::runtime) fn dispatch(mut self, worker: &Worker) {
        let ticket = self.0.take().expect("consume queued recovery once");
        let result = (|| {
            if worker.stop.load(Ordering::Acquire) {
                return Err(refused(
                    "The connection closed before original recovery started",
                ));
            }
            let control = worker.backend.control().map_err(|_| {
                refused("Connect to the original backend before inspecting its receipt")
            })?;
            let service = control
                .daemon_service_id()
                .map_err(|_| refused("The original backend connection identity is unavailable"))?;
            if service.backend != ticket.intent.key.backend {
                return Err(BackendError::new(
                    ErrorCode::WrongBackend,
                    "The connected backend does not own this original file operation",
                ));
            }
            // Capture this control once. Later foreground navigation or
            // BackendOwner replacement cannot retarget an admitted probe.
            worker
                .file_creates
                .coordinator
                .inspect(ticket.intent.clone(), control.clone())
                .map(RecoveryState::Inspecting)
        })();
        *ticket.state.lock_or_recover() = match result {
            Ok(state) => state,
            Err(error) => RecoveryState::Refused(error),
        };
    }
}
impl Drop for RecoveryQueued {
    fn drop(&mut self) {
        if let Some(ticket) = self.0.take() {
            *ticket.state.lock_or_recover() = RecoveryState::Refused(refused(
                "The connection closed before original recovery started",
            ));
        }
    }
}

impl Connection {
    pub(crate) fn inspect_file_create(
        &self,
        intent: FileOperationIntent,
    ) -> Result<RecoveryTicket, BackendError> {
        if self.stop.load(Ordering::Acquire) {
            return Err(refused("The connection worker has stopped"));
        }
        let ticket = RecoveryTicket {
            intent,
            state: Arc::new(Mutex::new(RecoveryState::Queued)),
        };
        self.panes
            .try_send(PaneIntent::RecoverFileCreate(RecoveryQueued(Some(
                ticket.clone(),
            ))))
            .map_err(|_| {
                BackendError::new(ErrorCode::Busy, "Original recovery mailbox is unavailable")
            })?;
        Ok(ticket)
    }
}
