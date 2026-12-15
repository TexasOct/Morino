//! Process admission shared by every workspace retained by one application.

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context as _, Result, bail};
use octarium_api::ServiceId;

use crate::domain::SessionId;
use crate::runtime::EventReadyWake;
use crate::runtime::RuntimeCommandError;
use crate::runtime::RuntimeEvent;
use crate::runtime::RuntimeStatus;
use crate::runtime::RuntimeStopOutcome;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

const MAX_HEADER_BYTES: u64 = 8192;
const MAX_RESERVATIONS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ExecutionKey {
    Session {
        root: PathBuf,
        id: SessionId,
    },
    File(PathBuf),
    Native {
        namespace: String,
        key: String,
    },
    WorkspaceSession {
        workspace: PathBuf,
        id: SessionId,
    },
    #[cfg(unix)]
    FileIdentity {
        device: u64,
        inode: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Claim {
    sequence: u64,
    service: ServiceId,
    session: SessionId,
    keys: Vec<ExecutionKey>,
    generation: Option<u64>,
    ready: bool,
}

#[derive(Default)]
struct State {
    sequence: u64,
    keys: HashMap<ExecutionKey, u64>,
    claims: HashMap<u64, (ServiceId, SessionId)>,
}

#[derive(Clone)]
pub(super) struct ExecutionReservations(
    Arc<Mutex<State>>,
    Arc<dyn octarium_agent_protocol::AgentCatalog>,
);
#[cfg(test)]
impl Default for ExecutionReservations {
    fn default() -> Self {
        Self::with_catalog(Arc::new(crate::pi::agent::catalog::PiCatalog::default()))
    }
}

impl ExecutionReservations {
    pub(crate) fn with_policy(
        mut self,
        catalog: Arc<dyn octarium_agent_protocol::AgentCatalog>,
    ) -> Self {
        self.1 = catalog;
        self
    }

    pub(super) fn with_catalog(catalog: Arc<dyn octarium_agent_protocol::AgentCatalog>) -> Self {
        Self(Arc::new(Mutex::new(State::default())), catalog)
    }
    fn reserve(
        &self,
        service: &ServiceId,
        session: &SessionId,
        keys: Vec<ExecutionKey>,
    ) -> Result<Claim> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("execution reservations poisoned"))?;
        if keys.iter().any(|key| state.keys.contains_key(key)) {
            bail!("session execution is already reserved");
        }
        if state.claims.len() >= MAX_RESERVATIONS {
            bail!("session execution reservation capacity reached");
        }
        let sequence = state
            .sequence
            .checked_add(1)
            .context("execution reservation identity exhausted")?;
        state.sequence = sequence;
        for key in &keys {
            state.keys.insert(key.clone(), sequence);
        }
        state
            .claims
            .insert(sequence, (service.clone(), session.clone()));
        Ok(Claim {
            sequence,
            service: service.clone(),
            session: session.clone(),
            keys,
            generation: None,
            ready: false,
        })
    }

    fn owns(&self, claim: &Claim) -> bool {
        self.0.lock().is_ok_and(|state| {
            state.claims.get(&claim.sequence)
                == Some(&(claim.service.clone(), claim.session.clone()))
                && claim
                    .keys
                    .iter()
                    .all(|key| state.keys.get(key) == Some(&claim.sequence))
        })
    }

    fn release(&self, claim: &Claim) {
        let Ok(mut state) = self.0.lock() else {
            return;
        };
        if state.claims.get(&claim.sequence)
            != Some(&(claim.service.clone(), claim.session.clone()))
        {
            return;
        }
        state.claims.remove(&claim.sequence);
        for key in &claim.keys {
            if state.keys.get(key) == Some(&claim.sequence) {
                state.keys.remove(key);
            }
        }
    }
}

/// Existing ancestors are canonicalized without creating an unsaved directory.
/// Raw process arguments are retained by the caller.
fn canonical_directory(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        bail!("session directory must be absolute");
    }
    let mut parent = path.to_path_buf();
    let mut suffix = Vec::new();
    let mut canonical = loop {
        match parent.canonicalize() {
            Ok(canonical) => break canonical,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if std::fs::symlink_metadata(&parent).is_ok() {
                    bail!("session directory contains an unavailable alias");
                }
                let Some(component) = parent.components().next_back() else {
                    return Err(error.into());
                };
                suffix.push(component.as_os_str().to_owned());
                if !parent.pop() {
                    return Err(error.into());
                }
            }
            Err(error) => return Err(error).context("session directory cannot be canonicalized"),
        }
    };
    if !canonical.is_dir() {
        bail!("session directory ancestor is not a directory");
    }
    for component in suffix.into_iter().rev() {
        match Path::new(&component).components().next() {
            Some(Component::CurDir) => {}
            Some(Component::ParentDir) => {
                canonical.pop();
            }
            Some(Component::Normal(value)) => canonical.push(value),
            _ => bail!("invalid session directory component"),
        }
    }
    Ok(canonical)
}

fn execution_keys(
    session: &SessionId,
    workspace: &Path,
    root: Option<&Path>,
    source: Option<&octarium_agent_protocol::catalog::ExecutionSource>,
    catalog: &dyn octarium_agent_protocol::AgentCatalog,
) -> Result<Vec<ExecutionKey>> {
    if session.0.is_empty() {
        bail!("empty session execution identity");
    }
    let workspace = workspace
        .canonicalize()
        .context("execution workspace is unavailable")?;
    let mut keys = if let Some(root) = root {
        let root = if root.is_absolute() {
            root.to_path_buf()
        } else {
            workspace.join(root)
        };
        vec![ExecutionKey::Session {
            root: canonical_directory(&root)?,
            id: session.clone(),
        }]
    } else {
        vec![ExecutionKey::WorkspaceSession {
            workspace: workspace.clone(),
            id: session.clone(),
        }]
    };
    if let Some(octarium_agent_protocol::catalog::ExecutionSource::Opaque { namespace, key }) =
        source
    {
        if namespace.is_empty() || key.is_empty() {
            bail!("empty native execution identity");
        }
        keys.push(ExecutionKey::Native {
            namespace: namespace.clone(),
            key: key.clone(),
        });
    }
    if let Some(octarium_agent_protocol::catalog::ExecutionSource::File(file)) = source {
        let file = file
            .canonicalize()
            .context("saved session is unavailable")?;
        let source = std::fs::File::open(&file).context("saved session cannot be read")?;
        let metadata = source.metadata()?;
        if !metadata.is_file() {
            bail!("saved session is not a regular file");
        }
        let mut header = String::new();
        BufReader::new(source)
            .take(MAX_HEADER_BYTES + 1)
            .read_line(&mut header)?;
        if header.len() as u64 > MAX_HEADER_BYTES {
            bail!("saved session header exceeds its bound");
        }
        let header = catalog.source_identity_for(session, header.as_bytes())?;
        if header.session != *session {
            bail!("saved session header identity changed");
        }
        if header.workspace.canonicalize().ok().as_ref() != Some(&workspace) {
            bail!("saved session belongs to another workspace");
        }
        let source_root = ExecutionKey::Session {
            root: file
                .parent()
                .context("saved session has no directory")?
                .to_path_buf(),
            id: session.clone(),
        };
        if !keys.contains(&source_root) {
            keys.push(source_root);
        }
        keys.push(ExecutionKey::File(file));
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            keys.push(ExecutionKey::FileIdentity {
                device: metadata.dev(),
                inode: metadata.ino(),
            });
        }
    }
    Ok(keys)
}

pub(super) struct ReservedRuntime {
    runtime: Box<dyn RuntimeAdapter>,
    reservations: ExecutionReservations,
    service: ServiceId,
    claims: HashMap<SessionId, Claim>,
    bounded_envelope_limit: usize,
    accounted_envelope_limit: usize,
}

impl ReservedRuntime {
    pub(super) fn new(
        runtime: Box<dyn RuntimeAdapter>,
        reservations: ExecutionReservations,
        service: ServiceId,
    ) -> Self {
        Self {
            runtime,
            reservations,
            service,
            claims: HashMap::new(),
            bounded_envelope_limit: 1,
            accounted_envelope_limit: 1,
        }
    }

    fn can_deliver(&self, session: &SessionId) -> bool {
        self.claims.get(session).is_some_and(|claim| {
            claim.ready && self.reservations.owns(claim) && matches!(self.runtime.status(session), RuntimeStatus::Running { generation } if Some(generation) == claim.generation)
        })
    }

    fn release_drained(&mut self) {
        self.claims.retain(|session, claim| {
            if matches!(self.runtime.status(session), RuntimeStatus::NotRunning) {
                self.reservations.release(claim);
                false
            } else {
                true
            }
        });
    }
}

impl ReservedRuntime {
    fn start_common(
        &mut self,
        request: octarium_agent_protocol::AgentLaunchRequest,
        prepared: Option<octarium_agent_protocol::PreparedStart>,
    ) -> std::result::Result<
        octarium_agent_protocol::AgentStartResult,
        octarium_agent_protocol::AgentStartError,
    > {
        let source = self
            .reservations
            .1
            .execution_source(&request)
            .map_err(
                |error| octarium_agent_protocol::AgentStartError::InvalidResume {
                    detail: error.to_string(),
                },
            )?;
        if request.resume.is_some() && source.is_none() {
            return Err(octarium_agent_protocol::AgentStartError::InvalidResume {
                detail: "catalog did not authorize the requested native source".into(),
            });
        }
        let session = request.session.clone();
        let keys = execution_keys(
            &session,
            &request.workspace,
            request.storage_root.as_deref(),
            source.as_ref(),
            self.reservations.1.as_ref(),
        )
        .map_err(
            |error| octarium_agent_protocol::AgentStartError::InvalidResume {
                detail: error.to_string(),
            },
        )?;
        self.release_drained();
        if let Some(claim) = self.claims.get(&session) {
            if request.fresh_membership_epoch.is_some() {
                return Err(octarium_agent_protocol::AgentStartError::InvalidResume {
                    detail: "fresh launch cannot join a retained execution claim".into(),
                });
            }
            if claim.keys != keys || !self.reservations.owns(claim) {
                return Err(octarium_agent_protocol::AgentStartError::InvalidResume {
                    detail: "session execution source changed".into(),
                });
            }
            if !claim.ready
                || !matches!(self.runtime.status(&session), RuntimeStatus::Running { generation } if Some(generation) == claim.generation)
            {
                return Err(octarium_agent_protocol::AgentStartError::Stopping {
                    session_id: session,
                    generation: claim.generation.unwrap_or(0),
                });
            }
        } else {
            let claim = self
                .reservations
                .reserve(&self.service, &session, keys)
                .map_err(
                    |e| octarium_agent_protocol::AgentStartError::InvalidResume {
                        detail: e.to_string(),
                    },
                )?;
            self.claims.insert(session.clone(), claim);
        }
        let result = match prepared {
            Some(prepared) => self.runtime.install_start(request, prepared),
            None => self.runtime.start(request),
        };
        let generation = match &result {
            Ok(started) => Some(started.generation),
            Err(_) => match self.runtime.status(&session) {
                RuntimeStatus::Running { generation } | RuntimeStatus::Stopping { generation } => {
                    Some(generation)
                }
                RuntimeStatus::NotRunning => None,
            },
        };
        let claim = self.claims.get_mut(&session).expect("reserved startup");
        claim.generation = generation;
        claim.ready = result.is_ok();
        self.release_drained();
        result
    }
}

impl RuntimeAdapter for ReservedRuntime {
    fn has_pending_cleanup(&self) -> bool {
        self.runtime.has_pending_cleanup()
    }
    fn has_pending_exit(&self, session: &SessionId, generation: u64) -> bool {
        self.runtime.has_pending_exit(session, generation)
    }
    fn set_permission_consumer(
        &mut self,
        consumer: octarium_domain::session::permission::PermissionConsumer,
    ) {
        self.runtime.set_permission_consumer(consumer);
    }
    fn set_logger(&mut self, logger: Option<octarium_logging::Logger>) {
        self.runtime.set_logger(logger);
    }
    fn bind_session_identity(&mut self, id: &SessionId, context: octarium_logging::LogContext) {
        self.runtime.bind_session_identity(id, context);
    }
    fn subagents(&mut self) -> Option<&mut dyn octarium_agent_protocol::SubagentObserver> {
        self.runtime.subagents()?;
        Some(self)
    }
    fn queue_custody(&mut self) -> Option<&mut dyn octarium_agent_protocol::QueueCustody> {
        // Availability belongs to the source; claim loss must not hide custody
        // already reserved for an older generation.
        self.runtime.queue_custody()?;
        Some(self)
    }
    fn bounded_poll(&mut self) -> Option<&mut dyn octarium_agent_protocol::BoundedPoll> {
        // Availability and fanout are stable across the returned exclusive
        // borrow, so capture the fanout once and reacquire after lifecycle work.
        let max_envelopes_per_record = self.runtime.bounded_poll()?.max_envelopes_per_record();
        if max_envelopes_per_record == 0 {
            return None;
        }
        self.bounded_envelope_limit = max_envelopes_per_record;
        Some(self)
    }
    fn accounted_poll(&mut self) -> Option<&mut dyn octarium_agent_protocol::AccountedPoll> {
        // Availability and byte/record fanout are independent of the count-only
        // port and equally stable across the returned exclusive borrow.
        let max_envelopes_per_record = self.runtime.accounted_poll()?.max_envelopes_per_record();
        if max_envelopes_per_record == 0 {
            return None;
        }
        self.accounted_envelope_limit = max_envelopes_per_record;
        Some(self)
    }

    fn set_event_ready_wake(&mut self, wake: Option<EventReadyWake>) {
        self.runtime.set_event_ready_wake(wake);
    }

    fn status(&self, session: &SessionId) -> RuntimeStatus {
        let status = self.runtime.status(session);
        match status {
            RuntimeStatus::Running { generation } => match self.claims.get(session) {
                Some(claim)
                    if claim.ready
                        && claim.generation == Some(generation)
                        && self.reservations.owns(claim) =>
                {
                    status
                }
                Some(claim) => RuntimeStatus::Stopping {
                    generation: claim.generation.unwrap_or(generation),
                },
                None => RuntimeStatus::NotRunning,
            },
            _ => status,
        }
    }

    fn start(
        &mut self,
        request: octarium_agent_protocol::AgentLaunchRequest,
    ) -> std::result::Result<
        octarium_agent_protocol::AgentStartResult,
        octarium_agent_protocol::AgentStartError,
    > {
        self.start_common(request, None)
    }

    fn install_start(
        &mut self,
        request: octarium_agent_protocol::AgentLaunchRequest,
        prepared: octarium_agent_protocol::PreparedStart,
    ) -> std::result::Result<
        octarium_agent_protocol::AgentStartResult,
        octarium_agent_protocol::AgentStartError,
    > {
        self.start_common(request, Some(prepared))
    }

    fn send(
        &mut self,
        session: &SessionId,
        command: octarium_agent_protocol::SessionIntent,
    ) -> std::result::Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        if !self.can_deliver(session) {
            return Err(RuntimeCommandError::NotRunning {
                session_id: session.clone(),
            });
        }
        self.runtime.send(session, command)
    }

    fn extension_response_typed(
        &mut self,
        session: &SessionId,
        response: octarium_agent_protocol::ExtensionReply,
    ) -> std::result::Result<(), RuntimeCommandError> {
        if !self.can_deliver(session) {
            return Err(RuntimeCommandError::NotRunning {
                session_id: session.clone(),
            });
        }
        self.runtime.extension_response_typed(session, response)
    }

    fn stop(&mut self, session: &SessionId, timeout: Duration) -> RuntimeStopOutcome {
        self.release_drained();
        let Some(claim) = self.claims.get(session) else {
            return RuntimeStopOutcome::NotRunning {
                session_id: session.clone(),
            };
        };
        if !self.reservations.owns(claim)
            || !matches!(self.runtime.status(session), RuntimeStatus::Running { generation } | RuntimeStatus::Stopping { generation } if Some(generation) == claim.generation)
        {
            return RuntimeStopOutcome::TimedOut {
                session_id: session.clone(),
                generation: claim.generation.unwrap_or(0),
            };
        }
        let outcome = self.runtime.stop(session, timeout);
        self.release_drained();
        outcome
    }

    fn take_history_response(
        &mut self,
        session: &SessionId,
        generation: u64,
        request: &str,
    ) -> Option<RuntimeEvent> {
        self.runtime
            .take_history_response(session, generation, request)
    }

    fn poll(&mut self) -> Vec<RuntimeEvent> {
        let events = self.runtime.poll();
        self.release_drained();
        events
    }
}

impl octarium_agent_protocol::BoundedPoll for ReservedRuntime {
    fn max_envelopes_per_record(&self) -> usize {
        self.bounded_envelope_limit
    }

    fn poll(&mut self, max_records: usize) -> Vec<crate::runtime::RuntimeEvent> {
        self.poll_with_status(max_records).envelopes
    }

    fn poll_with_status(
        &mut self,
        max_records: usize,
    ) -> octarium_agent_protocol::BoundedPollBatch {
        if max_records == 0 {
            return octarium_agent_protocol::BoundedPollBatch::default();
        }
        let batch = self
            .runtime
            .bounded_poll()
            .expect("bounded poll availability is stable across the returned borrow")
            .poll_with_status(max_records);
        // Ordinary poll releases drained reservations the same way.
        self.release_drained();
        batch
    }
}

impl octarium_agent_protocol::AccountedPoll for ReservedRuntime {
    fn max_envelopes_per_record(&self) -> usize {
        self.accounted_envelope_limit
    }

    fn poll_accounted(
        &mut self,
        max_records: usize,
        max_source_bytes: usize,
    ) -> octarium_agent_protocol::AccountedPollBatch {
        if max_records == 0 || max_source_bytes == 0 {
            return octarium_agent_protocol::AccountedPollBatch::default();
        }
        let batch = self
            .runtime
            .accounted_poll()
            .expect("accounted poll availability is stable across the returned borrow")
            .poll_accounted(max_records, max_source_bytes);
        // Forward the child's exact allowances and marker, then release stopped
        // reservations once. The release follows runtime status, not the batch
        // marker or its drain observation.
        self.release_drained();
        batch
    }
}

impl octarium_agent_protocol::QueueCustody for ReservedRuntime {
    fn dispatch_policy(
        &mut self,
        session: &SessionId,
        generation: u64,
    ) -> octarium_agent_protocol::QueueDispatchPolicy {
        self.runtime.queue_custody().map_or(
            octarium_agent_protocol::QueueDispatchPolicy::HostManaged,
            |port| port.dispatch_policy(session, generation),
        )
    }
    fn hold_dispatch(
        &mut self,
        session: &SessionId,
        generation: u64,
    ) -> Option<octarium_agent_protocol::QueueDispatchHold> {
        if !self.can_deliver(session)
            || !self
                .claims
                .get(session)
                .is_some_and(|claim| claim.generation == Some(generation))
        {
            return None;
        }
        self.runtime
            .queue_custody()?
            .hold_dispatch(session, generation)
    }
    fn dispatch_gate(
        &mut self,
        session: &SessionId,
        generation: u64,
    ) -> Option<octarium_agent_protocol::QueueDispatchGate> {
        if !self.can_deliver(session)
            || !self
                .claims
                .get(session)
                .is_some_and(|claim| claim.generation == Some(generation))
        {
            return None;
        }
        self.runtime
            .queue_custody()?
            .dispatch_gate(session, generation)
    }
    fn replay(
        &mut self,
        session: &SessionId,
        generation: u64,
        original: &octarium_agent_protocol::Receipt,
        intent: octarium_agent_protocol::SessionIntent,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        if !self.can_deliver(session)
            || !self
                .claims
                .get(session)
                .is_some_and(|claim| claim.generation == Some(generation))
        {
            return Err(RuntimeCommandError::NotRunning {
                session_id: session.clone(),
            });
        }
        self.runtime
            .queue_custody()
            .ok_or(RuntimeCommandError::InvalidCommand)?
            .replay(session, generation, original, intent)
    }
    fn reserve(&mut self, session: &SessionId, generation: u64) -> bool {
        self.can_deliver(session)
            && self
                .claims
                .get(session)
                .is_some_and(|claim| claim.generation == Some(generation))
            && self
                .runtime
                .queue_custody()
                .is_some_and(|custody| custody.reserve(session, generation))
    }

    fn drained(&mut self, session: &SessionId, generation: u64) -> bool {
        // The original custody record owns cleanup even after claim loss.
        self.runtime
            .queue_custody()
            .is_some_and(|custody| custody.drained(session, generation))
    }

    fn release(&mut self, session: &SessionId, generation: u64) {
        if let Some(custody) = self.runtime.queue_custody() {
            custody.release(session, generation);
        }
    }
}

impl octarium_agent_protocol::SubagentObserver for ReservedRuntime {
    fn validate(
        &mut self,
        session: &SessionId,
        action: &octarium_agent_protocol::SubagentAction,
    ) -> Result<(), RuntimeCommandError> {
        self.runtime
            .subagents()
            .ok_or(RuntimeCommandError::Unsupported {
                capability: octarium_agent_protocol::Capability::SubagentControl,
            })?
            .validate(session, action)
    }
    fn discover(
        &mut self,
        session: &SessionId,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        if !self.can_deliver(session) {
            return Err(RuntimeCommandError::NotRunning {
                session_id: session.clone(),
            });
        }
        self.runtime
            .subagents()
            .ok_or(RuntimeCommandError::Unsupported {
                capability: octarium_agent_protocol::Capability::SubagentControl,
            })?
            .discover(session)
    }
    fn refresh(
        &mut self,
        session: &SessionId,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        if !self.can_deliver(session) {
            return Err(RuntimeCommandError::NotRunning {
                session_id: session.clone(),
            });
        }
        self.runtime
            .subagents()
            .ok_or(RuntimeCommandError::Unsupported {
                capability: octarium_agent_protocol::Capability::SubagentControl,
            })?
            .refresh(session)
    }
    fn inspect(
        &mut self,
        session: &SessionId,
        request: octarium_domain::session::subagents::SubagentInspectionRequest,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        if !self.can_deliver(session) {
            return Err(RuntimeCommandError::NotRunning {
                session_id: session.clone(),
            });
        }
        self.runtime
            .subagents()
            .ok_or(RuntimeCommandError::Unsupported {
                capability: octarium_agent_protocol::Capability::SubagentControl,
            })?
            .inspect(session, request)
    }
    fn steer(
        &mut self,
        session: &SessionId,
        request: octarium_domain::session::subagents::observation::ObservationSteerRequest,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        if !self.can_deliver(session) {
            return Err(RuntimeCommandError::NotRunning {
                session_id: session.clone(),
            });
        }
        self.runtime
            .subagents()
            .ok_or(RuntimeCommandError::Unsupported {
                capability: octarium_agent_protocol::Capability::SubagentControl,
            })?
            .steer(session, request)
    }
}

#[cfg(test)]
mod tests {
    use octarium_agent_protocol::RecordedSelection;
    use octarium_api::BackendId;
    use serde_json::json;

    use super::*;

    mod bounded_poll {
        //! Bounded-poll forwarding through the actual reservation wrapper. The fixture
        //! is a deterministic neutral adapter: these controls prove forwarding,
        //! reservation parity and the zero guard, not physical Pi, reader or reap
        //! behavior and not the B5 intake issue.
        use std::{
            collections::VecDeque,
            path::Path,
            sync::{Arc, Mutex},
        };

        use octarium_agent_protocol::{AccountedPoll, AgentEvent, AgentObservation, BoundedPoll};

        use super::*;

        struct Trace {
            status: RuntimeStatus,
            available: bool,
            max_envelopes: usize,
            starts: u64,
            status_calls: usize,
            bounded_acquires: usize,
            bounded_polls: usize,
            accounted_acquires: usize,
            accounted_polls: usize,
            ordinary_polls: usize,
            max_records: Vec<usize>,
            accounted_max_records: Vec<usize>,
            accounted_max_bytes: Vec<usize>,
            set_not_running_on_bounded: bool,
            drained: bool,
            frames: VecDeque<crate::runtime::RuntimeEvent>,
        }

        impl Trace {
            fn new(
                available: bool,
                max_envelopes: usize,
                frames: Vec<crate::runtime::RuntimeEvent>,
            ) -> Self {
                Self {
                    status: RuntimeStatus::NotRunning,
                    available,
                    max_envelopes,
                    starts: 0,
                    status_calls: 0,
                    bounded_acquires: 0,
                    bounded_polls: 0,
                    accounted_acquires: 0,
                    accounted_polls: 0,
                    ordinary_polls: 0,
                    max_records: Vec::new(),
                    accounted_max_records: Vec::new(),
                    accounted_max_bytes: Vec::new(),
                    set_not_running_on_bounded: false,
                    drained: false,
                    frames: frames.into(),
                }
            }
        }

        struct BoundedRuntime(Arc<Mutex<Trace>>);

        impl BoundedRuntime {
            fn envelope(
                session: &SessionId,
                generation: u64,
                kind: AgentEvent,
            ) -> crate::runtime::RuntimeEvent {
                crate::runtime::RuntimeEvent {
                    session_id: session.clone(),
                    generation,
                    observation: AgentObservation::synthetic(),
                    kind,
                }
            }
        }

        impl RuntimeAdapter for BoundedRuntime {
            fn status(&self, _: &SessionId) -> RuntimeStatus {
                let mut trace = self.0.lock().unwrap();
                trace.status_calls += 1;
                trace.status
            }
            fn start(
                &mut self,
                request: octarium_agent_protocol::AgentLaunchRequest,
            ) -> std::result::Result<
                octarium_agent_protocol::AgentStartResult,
                octarium_agent_protocol::AgentStartError,
            > {
                let native = crate::test_support::native_identity(&request);
                let mut trace = self.0.lock().unwrap();
                trace.starts += 1;
                let generation = 40 + trace.starts;
                trace.status = RuntimeStatus::Running { generation };
                Ok(octarium_agent_protocol::AgentStartResult::new(
                    generation, native,
                ))
            }
            fn send(
                &mut self,
                _: &SessionId,
                _: octarium_agent_protocol::SessionIntent,
            ) -> std::result::Result<octarium_agent_protocol::Receipt, RuntimeCommandError>
            {
                unreachable!("bounded forwarding does not send")
            }
            fn extension_response_typed(
                &mut self,
                _: &SessionId,
                _: octarium_agent_protocol::ExtensionReply,
            ) -> std::result::Result<(), RuntimeCommandError> {
                unreachable!("bounded forwarding does not answer extensions")
            }
            fn stop(&mut self, _: &SessionId, _: Duration) -> RuntimeStopOutcome {
                unreachable!("bounded forwarding does not stop")
            }
            fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
                let mut trace = self.0.lock().unwrap();
                trace.ordinary_polls += 1;
                trace.frames.drain(..).collect()
            }
            fn bounded_poll(&mut self) -> Option<&mut dyn BoundedPoll> {
                let available = {
                    let mut trace = self.0.lock().unwrap();
                    trace.bounded_acquires += 1;
                    trace.available
                };
                if available { Some(self) } else { None }
            }
            fn accounted_poll(&mut self) -> Option<&mut dyn AccountedPoll> {
                let available = {
                    let mut trace = self.0.lock().unwrap();
                    trace.accounted_acquires += 1;
                    trace.available
                };
                if available { Some(self) } else { None }
            }
        }

        impl BoundedPoll for BoundedRuntime {
            fn max_envelopes_per_record(&self) -> usize {
                self.0.lock().unwrap().max_envelopes
            }

            fn poll(&mut self, max_records: usize) -> Vec<crate::runtime::RuntimeEvent> {
                self.poll_with_status(max_records).envelopes
            }

            fn poll_with_status(
                &mut self,
                max_records: usize,
            ) -> octarium_agent_protocol::BoundedPollBatch {
                let mut trace = self.0.lock().unwrap();
                trace.bounded_polls += 1;
                trace.max_records.push(max_records);
                assert!(max_records > 0, "the wrapper owns the zero guard");
                if trace.set_not_running_on_bounded {
                    trace.status = RuntimeStatus::NotRunning;
                }
                let take = max_records
                    .saturating_mul(trace.max_envelopes)
                    .min(trace.frames.len());
                octarium_agent_protocol::BoundedPollBatch {
                    envelopes: trace.frames.drain(..take).collect(),
                    drained: trace.drained,
                }
            }
        }

        impl AccountedPoll for BoundedRuntime {
            fn max_envelopes_per_record(&self) -> usize {
                self.0.lock().unwrap().max_envelopes
            }

            fn poll_accounted(
                &mut self,
                max_records: usize,
                max_source_bytes: usize,
            ) -> octarium_agent_protocol::AccountedPollBatch {
                let mut trace = self.0.lock().unwrap();
                trace.accounted_polls += 1;
                trace.accounted_max_records.push(max_records);
                trace.accounted_max_bytes.push(max_source_bytes);
                assert!(
                    max_records > 0 && max_source_bytes > 0,
                    "the wrapper owns the zero guard"
                );
                octarium_agent_protocol::AccountedPollBatch {
                    envelopes: trace.frames.drain(..).collect(),
                    examined_records: 1,
                    examined_source_bytes: 9,
                    drained: trace.drained,
                    contract_violation: false,
                    refused_head_source_bytes: None,
                }
            }
        }

        fn reserved(
            reservations: &ExecutionReservations,
            trace: Arc<Mutex<Trace>>,
        ) -> ReservedRuntime {
            let service = crate::backend::try_allocate_service_id(
                BackendId::parse("bounded-reservation").unwrap(),
            )
            .unwrap();
            ReservedRuntime::new(
                Box::new(BoundedRuntime(trace)),
                reservations.clone(),
                service,
            )
        }

        fn request(
            session: &SessionId,
            workspace: &Path,
        ) -> octarium_agent_protocol::AgentLaunchRequest {
            octarium_agent_protocol::AgentLaunchRequest {
                fresh_membership_epoch: None,
                session: session.clone(),
                workspace: workspace.to_path_buf(),
                storage_root: Some(workspace.to_path_buf()),
                resume: None,
                selection: RecordedSelection::default(),
            }
        }

        fn advisory(code: &str) -> AgentEvent {
            AgentEvent::Diagnostic(octarium_agent_protocol::AgentDiagnostic::Advisory {
                code: code.to_owned(),
                detail: String::new(),
            })
        }

        #[test]
        fn positive_bounded_poll_returns_complete_groups_and_releases_like_ordinary_poll() {
            let directory = tempfile::tempdir().unwrap();
            let session = SessionId::new("bounded-release");
            let original = vec![
                BoundedRuntime::envelope(&session, 41, advisory("first")),
                BoundedRuntime::envelope(&session, 41, advisory("second")),
                BoundedRuntime::envelope(&session, 41, advisory("third")),
                BoundedRuntime::envelope(&session, 41, advisory("fourth")),
            ];
            let reservations = ExecutionReservations::default();
            let trace = Arc::new(Mutex::new(Trace::new(true, 2, original.clone())));
            let (mut first, mut second) = (
                reserved(&reservations, Arc::clone(&trace)),
                reserved(
                    &reservations,
                    Arc::new(Mutex::new(Trace::new(true, 2, vec![]))),
                ),
            );
            let generation = first
                .start(request(&session, directory.path()))
                .unwrap()
                .generation;
            assert_eq!(generation, 41);
            assert_eq!(
                reservations.0.lock().unwrap().claims.len(),
                1,
                "actual successful start created the claim"
            );
            assert_eq!(first.claims.len(), 1, "wrapper holds the claim before poll");
            assert!(second.start(request(&session, directory.path())).is_err());

            trace.lock().unwrap().set_not_running_on_bounded = true;
            let status_calls = trace.lock().unwrap().status_calls;
            {
                let port = first.bounded_poll().expect("supported bounded port");
                assert_eq!(port.max_envelopes_per_record(), 2);
                let returned = port.poll(2);
                assert_eq!(
                    returned, original,
                    "complete 2-envelope groups returned unchanged"
                );
            }
            {
                let trace = trace.lock().unwrap();
                assert_eq!(trace.max_records, vec![2], "same source-record quota");
                assert_eq!(trace.bounded_polls, 1);
                assert_eq!(trace.ordinary_polls, 0, "no fallback to unbounded poll");
                assert_eq!(
                    trace.status_calls,
                    status_calls + 1,
                    "a positive bounded poll drains exactly once"
                );
                assert!(matches!(trace.status, RuntimeStatus::NotRunning));
            }
            assert!(
                reservations.0.lock().unwrap().claims.is_empty(),
                "positive bounded poll released the drained reservation once"
            );
            assert!(first.claims.is_empty());
            assert_eq!(
                second
                    .start(request(&session, directory.path()))
                    .unwrap()
                    .generation,
                41,
                "a competing actual ReservedRuntime can start after release"
            );
        }

        #[test]
        fn accessor_and_zero_poll_leave_a_not_running_claim_untouched_then_positive_releases() {
            let directory = tempfile::tempdir().unwrap();
            let session = SessionId::new("bounded-zero");
            let frames = vec![
                BoundedRuntime::envelope(&session, 41, advisory("first")),
                BoundedRuntime::envelope(&session, 41, advisory("second")),
                BoundedRuntime::envelope(&session, 41, advisory("third")),
            ];
            let reservations = ExecutionReservations::default();
            let trace = Arc::new(Mutex::new(Trace::new(true, 2, frames)));
            let mut runtime = reserved(&reservations, Arc::clone(&trace));
            runtime.start(request(&session, directory.path())).unwrap();
            // The source is already NotRunning while the wrapper still holds its claim.
            trace.lock().unwrap().status = RuntimeStatus::NotRunning;
            let status_calls = trace.lock().unwrap().status_calls;
            let ordinary_polls = trace.lock().unwrap().ordinary_polls;

            let port = runtime.bounded_poll().expect("supported bounded port");
            assert_eq!(port.max_envelopes_per_record(), 2);
            assert!(port.poll(0).is_empty());
            {
                let trace = trace.lock().unwrap();
                assert_eq!(
                    trace.status_calls, status_calls,
                    "accessor and zero poll never inspect status"
                );
                assert_eq!(
                    trace.bounded_polls, 0,
                    "zero poll never reached the inner port"
                );
                assert_eq!(trace.ordinary_polls, ordinary_polls);
                assert_eq!(trace.frames.len(), 3, "zero poll consumed no envelopes");
            }
            assert_eq!(
                reservations.0.lock().unwrap().claims.len(),
                1,
                "zero poll released no reservation"
            );
            assert_eq!(runtime.claims.len(), 1);

            let status_calls = trace.lock().unwrap().status_calls;
            let returned = runtime
                .bounded_poll()
                .expect("reacquired bounded port")
                .poll(1);
            assert_eq!(returned.len(), 2);
            assert_eq!(
                trace.lock().unwrap().status_calls,
                status_calls + 1,
                "the positive poll drains exactly once"
            );
            assert!(reservations.0.lock().unwrap().claims.is_empty());
            assert!(runtime.claims.is_empty());
        }

        #[test]
        fn unsupported_and_zero_fanout_refuse_before_drain_or_claim_release() {
            for (available, max_envelopes) in [(false, 2), (true, 0)] {
                let directory = tempfile::tempdir().unwrap();
                let session = SessionId::new("bounded-refusal");
                let trace = Arc::new(Mutex::new(Trace::new(
                    available,
                    max_envelopes,
                    vec![BoundedRuntime::envelope(&session, 41, advisory("unsent"))],
                )));
                let reservations = ExecutionReservations::default();
                let mut runtime = reserved(&reservations, Arc::clone(&trace));
                runtime.start(request(&session, directory.path())).unwrap();
                trace.lock().unwrap().status = RuntimeStatus::NotRunning;
                let status_calls = trace.lock().unwrap().status_calls;

                assert!(
                    runtime.bounded_poll().is_none(),
                    "absence and zero fanout both refuse the port"
                );
                let trace = trace.lock().unwrap();
                assert_eq!(trace.status_calls, status_calls);
                assert_eq!(trace.bounded_polls, 0);
                assert_eq!(trace.ordinary_polls, 0, "no unbounded fallback");
                assert_eq!(trace.frames.len(), 1);
                drop(trace);
                assert_eq!(
                    reservations.0.lock().unwrap().claims.len(),
                    1,
                    "refusal performs no claim release or cleanup"
                );
                assert_eq!(runtime.claims.len(), 1);
            }
        }

        #[test]
        fn lost_claim_and_stale_generation_do_not_hide_the_port_or_filter_envelopes() {
            let directory = tempfile::tempdir().unwrap();
            let session = SessionId::new("bounded-old-generation");
            let original = vec![
                BoundedRuntime::envelope(&session, 41, advisory("original-response")),
                BoundedRuntime::envelope(&session, 41, AgentEvent::Exited { code: Some(0) }),
            ];
            let reservations = ExecutionReservations::default();
            let trace = Arc::new(Mutex::new(Trace::new(true, 2, original.clone())));
            let mut runtime = reserved(&reservations, Arc::clone(&trace));
            runtime.start(request(&session, directory.path())).unwrap();
            let claim = runtime.claims.get(&session).expect("held claim").clone();
            reservations.release(&claim);
            trace.lock().unwrap().status = RuntimeStatus::Running { generation: 99 };

            let returned = runtime
                .bounded_poll()
                .expect("claim loss must not hide source availability")
                .poll(1);
            assert_eq!(
                returned, original,
                "older generation and lost claim do not swallow or filter envelopes"
            );
        }

        #[test]
        fn explicit_status_is_forwarded_and_zero_never_touches_the_inner_port() {
            let directory = tempfile::tempdir().unwrap();
            let session = SessionId::new("bounded-status");
            let frames = vec![
                BoundedRuntime::envelope(&session, 41, advisory("first")),
                BoundedRuntime::envelope(&session, 41, advisory("second")),
            ];
            let reservations = ExecutionReservations::default();
            let trace = Arc::new(Mutex::new(Trace::new(true, 2, frames)));
            trace.lock().unwrap().drained = true;
            let mut runtime = reserved(&reservations, Arc::clone(&trace));
            runtime.start(request(&session, directory.path())).unwrap();
            trace.lock().unwrap().status = RuntimeStatus::NotRunning;
            let status_calls = trace.lock().unwrap().status_calls;

            {
                let port = runtime.bounded_poll().expect("supported bounded port");
                let zero = port.poll_with_status(0);
                assert!(zero.envelopes.is_empty());
                assert!(!zero.drained, "zero returns the conservative default");
            }
            {
                let trace = trace.lock().unwrap();
                assert_eq!(trace.status_calls, status_calls);
                assert_eq!(trace.bounded_polls, 0, "zero never reached the inner port");
            }
            assert_eq!(
                reservations.0.lock().unwrap().claims.len(),
                1,
                "zero released no reservation"
            );

            let batch = runtime
                .bounded_poll()
                .expect("reacquired bounded port")
                .poll_with_status(1);
            assert_eq!(batch.envelopes.len(), 2);
            assert!(batch.drained, "the inner explicit status is forwarded");
            assert_eq!(trace.lock().unwrap().status_calls, status_calls + 1);
            assert!(reservations.0.lock().unwrap().claims.is_empty());
            assert!(runtime.claims.is_empty());
        }

        #[test]
        fn accounted_zero_guards_keep_claims_and_frames_then_positive_releases_once() {
            let directory = tempfile::tempdir().unwrap();
            let session = SessionId::new("accounted-release");
            let frames = vec![
                BoundedRuntime::envelope(&session, 41, advisory("first")),
                BoundedRuntime::envelope(&session, 41, advisory("second")),
            ];
            let reservations = ExecutionReservations::default();
            let trace = Arc::new(Mutex::new(Trace::new(true, 2, frames.clone())));
            let mut runtime = reserved(&reservations, Arc::clone(&trace));
            runtime.start(request(&session, directory.path())).unwrap();
            trace.lock().unwrap().status = RuntimeStatus::NotRunning;
            let status_calls = trace.lock().unwrap().status_calls;

            {
                let port = runtime.accounted_poll().expect("supported accounted port");
                assert_eq!(port.max_envelopes_per_record(), 2);
                for (max_records, max_source_bytes) in [(0, 9), (1, 0)] {
                    let batch = port.poll_accounted(max_records, max_source_bytes);
                    assert!(batch.envelopes.is_empty());
                    assert_eq!(batch.examined_records, 0);
                    assert_eq!(batch.examined_source_bytes, 0);
                    assert!(!batch.drained);
                    assert!(!batch.contract_violation);
                }
            }
            {
                let trace = trace.lock().unwrap();
                assert_eq!(
                    trace.status_calls, status_calls,
                    "zero guards never inspect status"
                );
                assert_eq!(
                    trace.accounted_polls, 0,
                    "zero guards never reach the inner accounted port"
                );
                assert_eq!(trace.bounded_polls, 0);
                assert_eq!(trace.ordinary_polls, 0);
                assert_eq!(trace.frames.len(), 2, "zero guards consumed no frames");
            }
            assert_eq!(
                reservations.0.lock().unwrap().claims.len(),
                1,
                "zero guards released no reservation"
            );
            assert_eq!(runtime.claims.len(), 1);

            let batch = runtime
                .accounted_poll()
                .expect("reacquired accounted port")
                .poll_accounted(1, 9);
            assert_eq!(
                batch.envelopes, frames,
                "the original ordered frames are forwarded unchanged"
            );
            assert_eq!(batch.examined_records, 1);
            assert_eq!(batch.examined_source_bytes, 9);
            assert!(!batch.drained, "the explicit drain marker is forwarded");
            assert!(!batch.contract_violation);
            {
                let trace = trace.lock().unwrap();
                assert_eq!(
                    trace.accounted_max_records,
                    vec![1],
                    "exact record allowance"
                );
                assert_eq!(trace.accounted_max_bytes, vec![9], "exact byte allowance");
                assert_eq!(trace.ordinary_polls, 0, "no unbounded fallback");
                assert_eq!(trace.bounded_polls, 0, "the count-only port is untouched");
                assert_eq!(
                    trace.bounded_acquires, 0,
                    "the count-only accessor is never acquired"
                );
                assert_eq!(
                    trace.status_calls,
                    status_calls + 1,
                    "one cleanup status call releases the stopped claim"
                );
            }
            assert!(reservations.0.lock().unwrap().claims.is_empty());
            assert!(runtime.claims.is_empty());
        }
    }

    struct Trace {
        status: RuntimeStatus,
        starts: usize,
        stops: usize,
        commands: Vec<serde_json::Value>,
        raw_roots: Vec<PathBuf>,
        fail_start: bool,
        drain_io: bool,
    }

    struct Runtime(Arc<Mutex<Trace>>);
    impl RuntimeAdapter for Runtime {
        fn status(&self, _: &SessionId) -> RuntimeStatus {
            self.0.lock().unwrap().status
        }
        fn start(
            &mut self,
            request: octarium_agent_protocol::AgentLaunchRequest,
        ) -> std::result::Result<
            octarium_agent_protocol::AgentStartResult,
            octarium_agent_protocol::AgentStartError,
        > {
            let native = crate::test_support::native_identity(&request);
            let root = request
                .storage_root
                .as_deref()
                .expect("fixture storage authority");
            (|| -> anyhow::Result<u64> {
                let mut trace = self.0.lock().unwrap();
                if let RuntimeStatus::Running { generation } = trace.status {
                    return Ok(generation);
                }
                trace.starts += 1;
                let generation = trace.starts as u64 + 40;
                trace.status = RuntimeStatus::Running { generation };
                trace.raw_roots.push(root.to_path_buf());
                if trace.fail_start {
                    bail!("startup failed after physical admission");
                }
                Ok(generation)
            })()
            .map(|generation| octarium_agent_protocol::AgentStartResult::new(generation, native))
            .map_err(
                |error| octarium_agent_protocol::AgentStartError::Transport {
                    detail: error.to_string(),
                    phase: "unknown",
                    reason: "unknown",
                },
            )
        }
        fn send(
            &mut self,
            _: &SessionId,
            command: octarium_agent_protocol::SessionIntent,
        ) -> std::result::Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
            let command = crate::pi::agent::commands::encode_intent(command)?;

            self.0.lock().unwrap().commands.push(command);
            Ok(octarium_agent_protocol::Receipt::new("original-request"))
        }
        fn extension_response_typed(
            &mut self,
            _: &SessionId,
            _: octarium_agent_protocol::ExtensionReply,
        ) -> std::result::Result<(), RuntimeCommandError> {
            panic!("test does not answer extensions")
        }
        fn stop(&mut self, session: &SessionId, _: Duration) -> RuntimeStopOutcome {
            let mut trace = self.0.lock().unwrap();
            trace.stops += 1;
            let RuntimeStatus::Running { generation } = trace.status else {
                panic!("only exact running generation is stopped");
            };
            trace.status = RuntimeStatus::Stopping { generation };
            RuntimeStopOutcome::Stopped {
                session_id: session.clone(),
                generation,
                code: Some(0),
            }
        }
        fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
            let events: Vec<crate::pi::process::RuntimeEvent> = {
                let mut trace = self.0.lock().unwrap();
                if trace.drain_io && matches!(trace.status, RuntimeStatus::Stopping { .. }) {
                    trace.status = RuntimeStatus::NotRunning;
                }
                vec![]
            };
            events.into_iter().map(Into::into).collect()
        }
    }

    fn runtime(reservations: &ExecutionReservations) -> (ReservedRuntime, Arc<Mutex<Trace>>) {
        let trace = Arc::new(Mutex::new(Trace {
            status: RuntimeStatus::NotRunning,
            starts: 0,
            stops: 0,
            commands: vec![],
            raw_roots: vec![],
            fail_start: false,
            drain_io: false,
        }));
        let service = crate::backend::try_allocate_service_id(
            BackendId::parse("reserved-application").unwrap(),
        )
        .unwrap();
        (
            ReservedRuntime::new(
                Box::new(Runtime(Arc::clone(&trace))),
                reservations.clone(),
                service,
            ),
            trace,
        )
    }

    fn workspace() -> (tempfile::TempDir, PathBuf, PathBuf, SessionId) {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let root = dir.path().join("sessions");
        (dir, project, root, SessionId::new("original-session"))
    }

    #[test]
    fn unsaved_aliases_reserve_once_and_keep_the_raw_start_directory() {
        let (_dir, project, root, id) = workspace();
        let reservations = ExecutionReservations::default();
        let (mut first, first_trace) = runtime(&reservations);
        let (mut second, second_trace) = runtime(&reservations);
        let raw = root.parent().unwrap().join("missing/../sessions");
        assert_eq!(
            first
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id.clone(),
                    workspace: project.to_path_buf(),
                    storage_root: Some(raw.to_path_buf()),
                    resume: None,
                    selection: RecordedSelection::default(),
                })
                .unwrap()
                .generation,
            41
        );
        assert!(
            second
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id.clone(),
                    workspace: project.to_path_buf(),
                    storage_root: Some(root.to_path_buf()),
                    resume: None,
                    selection: RecordedSelection::default(),
                })
                .is_err()
        );
        assert_eq!(second_trace.lock().unwrap().starts, 0);
        assert_eq!(first_trace.lock().unwrap().raw_roots, vec![raw]);
        assert!(
            !root.exists(),
            "reservation cannot create an unsaved directory"
        );
        assert_eq!(
            first
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id.clone(),
                    workspace: project.to_path_buf(),
                    storage_root: Some(root.to_path_buf()),
                    resume: None,
                    selection: RecordedSelection::default(),
                })
                .unwrap()
                .generation,
            41
        );
        assert_eq!(first_trace.lock().unwrap().starts, 1);
        assert!(matches!(
            first.stop(&id, Duration::from_millis(1)),
            RuntimeStopOutcome::Stopped { generation: 41, .. }
        ));
        assert!(
            second
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id.clone(),
                    workspace: project.to_path_buf(),
                    storage_root: Some(root.to_path_buf()),
                    resume: None,
                    selection: RecordedSelection::default(),
                })
                .is_err()
        );
        first_trace.lock().unwrap().drain_io = true;
        first.poll();
        assert_eq!(
            second
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id,
                    workspace: project.to_path_buf(),
                    storage_root: Some(root.to_path_buf()),
                    resume: None,
                    selection: RecordedSelection::default(),
                })
                .unwrap()
                .generation,
            41
        );
        assert_eq!(first_trace.lock().unwrap().stops, 1);
        assert_eq!(second_trace.lock().unwrap().starts, 1);
    }

    #[cfg(unix)]
    #[test]
    fn saved_symlinks_and_hardlinks_stay_reserved_until_physical_io_drains() {
        let (dir, project, root, id) = workspace();
        std::fs::create_dir(&root).unwrap();
        let file = root.join("saved.jsonl");
        std::fs::write(
            &file,
            format!("{}\n", json!({"type":"session", "id":id.0, "cwd":project})),
        )
        .unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let other_root = dir.path().join("hardlinks");
        std::fs::create_dir(&other_root).unwrap();
        let hardlink = other_root.join("other-name.jsonl");
        std::fs::hard_link(&file, &hardlink).unwrap();
        let reservations = ExecutionReservations::default();
        let (mut first, first_trace) = runtime(&reservations);
        let (mut second, second_trace) = runtime(&reservations);
        first
            .start(octarium_agent_protocol::AgentLaunchRequest {
                fresh_membership_epoch: None,
                session: id.clone(),
                workspace: project.to_path_buf(),
                storage_root: Some(root.to_path_buf()),
                resume: Some(octarium_agent_protocol::NativeSessionRef::file(&file)),
                selection: RecordedSelection::default(),
            })
            .unwrap();
        for (directory, source) in [
            (&alias, alias.join("saved.jsonl")),
            (&other_root, hardlink.clone()),
        ] {
            assert!(
                second
                    .start(octarium_agent_protocol::AgentLaunchRequest {
                        fresh_membership_epoch: None,
                        session: id.clone(),
                        workspace: project.to_path_buf(),
                        storage_root: Some(directory.to_path_buf()),
                        resume: Some(octarium_agent_protocol::NativeSessionRef::file(&source)),
                        selection: RecordedSelection::default(),
                    })
                    .is_err()
            );
        }
        first.stop(&id, Duration::from_millis(1));
        assert!(
            second
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id.clone(),
                    workspace: project.to_path_buf(),
                    storage_root: Some(other_root.to_path_buf()),
                    resume: Some(octarium_agent_protocol::NativeSessionRef::file(&hardlink)),
                    selection: RecordedSelection::default(),
                })
                .is_err()
        );
        assert_eq!(second_trace.lock().unwrap().starts, 0);
        first_trace.lock().unwrap().drain_io = true;
        first.poll();
        assert_eq!(
            second
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id,
                    workspace: project.to_path_buf(),
                    storage_root: Some(other_root.to_path_buf()),
                    resume: Some(octarium_agent_protocol::NativeSessionRef::file(&hardlink)),
                    selection: RecordedSelection::default(),
                })
                .unwrap()
                .generation,
            41
        );
    }

    #[test]
    fn invalid_or_foreign_saved_headers_refuse_before_process_admission() {
        let (dir, project, root, id) = workspace();
        std::fs::create_dir(&root).unwrap();
        let other = dir.path().join("foreign-workspace");
        std::fs::create_dir(&other).unwrap();
        let file = root.join("saved.jsonl");
        let reservations = ExecutionReservations::default();
        let (mut runtime, trace) = runtime(&reservations);
        for raw in [
            json!(["session", id.0, project]),
            json!({"type":"session", "id":"foreign", "cwd":project}),
            json!({"type":"message", "id":id.0, "cwd":project}),
            json!({"type":"session", "id":id.0}),
            json!({"type":"session", "id":id.0, "cwd":other}),
            json!({"type":"session", "id":id.0, "cwd":project, "padding":"x".repeat(MAX_HEADER_BYTES as usize)}),
        ] {
            let bytes = format!("{raw}\n");
            std::fs::write(&file, &bytes).unwrap();
            assert!(
                runtime
                    .start(octarium_agent_protocol::AgentLaunchRequest {
                        fresh_membership_epoch: None,
                        session: id.clone(),
                        workspace: project.to_path_buf(),
                        storage_root: Some(root.to_path_buf()),
                        resume: Some(octarium_agent_protocol::NativeSessionRef::file(&file)),
                        selection: RecordedSelection::default(),
                    })
                    .is_err()
            );
            assert_eq!(std::fs::read_to_string(&file).unwrap(), bytes);
            assert_eq!(trace.lock().unwrap().starts, 0);
            assert!(reservations.0.lock().unwrap().claims.is_empty());
        }
    }

    #[test]
    fn failed_admission_and_replacement_generation_cannot_receive_or_be_stopped() {
        let (_dir, project, root, id) = workspace();
        let reservations = ExecutionReservations::default();
        let (mut runtime, trace) = runtime(&reservations);
        trace.lock().unwrap().fail_start = true;
        assert!(
            runtime
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id.clone(),
                    workspace: project.to_path_buf(),
                    storage_root: Some(root.to_path_buf()),
                    resume: None,
                    selection: RecordedSelection::default(),
                })
                .is_err()
        );
        assert!(matches!(
            runtime.status(&id),
            RuntimeStatus::Stopping { generation: 41 }
        ));
        assert!(
            runtime
                .send(
                    &id,
                    crate::pi::agent::commands::intent_from_command(
                        json!({"type":"prompt", "message":"refused"})
                    )
                    .unwrap()
                )
                .map(|receipt| receipt.0)
                .is_err()
        );
        assert!(trace.lock().unwrap().commands.is_empty());
        runtime.stop(&id, Duration::from_millis(1));
        trace.lock().unwrap().drain_io = true;
        runtime.poll();
        trace.lock().unwrap().fail_start = false;
        assert_eq!(
            runtime
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id.clone(),
                    workspace: project.to_path_buf(),
                    storage_root: Some(root.to_path_buf()),
                    resume: None,
                    selection: RecordedSelection::default(),
                })
                .unwrap()
                .generation,
            42
        );
        trace.lock().unwrap().status = RuntimeStatus::Running { generation: 99 };
        assert!(
            runtime
                .send(
                    &id,
                    crate::pi::agent::commands::intent_from_command(
                        json!({"type":"prompt", "message":"stale"})
                    )
                    .unwrap()
                )
                .map(|receipt| receipt.0)
                .is_err()
        );
        assert!(matches!(
            runtime.stop(&id, Duration::from_millis(1)),
            RuntimeStopOutcome::TimedOut { generation: 42, .. }
        ));
        assert_eq!(trace.lock().unwrap().stops, 1);
        assert_eq!(reservations.0.lock().unwrap().claims.len(), 1);
    }

    #[test]
    fn exhausted_execution_identity_refuses_without_a_process_or_directory() {
        let (_dir, project, root, id) = workspace();
        let reservations = ExecutionReservations::default();
        reservations.0.lock().unwrap().sequence = u64::MAX;
        let (mut runtime, trace) = runtime(&reservations);
        for _ in 0..2 {
            assert!(
                runtime
                    .start(octarium_agent_protocol::AgentLaunchRequest {
                        fresh_membership_epoch: None,
                        session: id.clone(),
                        workspace: project.to_path_buf(),
                        storage_root: Some(root.to_path_buf()),
                        resume: None,
                        selection: RecordedSelection::default(),
                    })
                    .is_err()
            );
        }
        assert_eq!(trace.lock().unwrap().starts, 0);
        assert!(reservations.0.lock().unwrap().claims.is_empty());
        assert!(!root.exists());
    }

    #[test]
    fn relative_directory_uses_process_workspace_and_preserves_raw_arguments() {
        let (_dir, project, _root, id) = workspace();
        let reservations = ExecutionReservations::default();
        let (mut first, first_trace) = runtime(&reservations);
        let (mut second, second_trace) = runtime(&reservations);
        let raw = Path::new("missing/../relative-sessions");
        assert_eq!(
            first
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id.clone(),
                    workspace: project.to_path_buf(),
                    storage_root: Some(raw.to_path_buf()),
                    resume: None,
                    selection: RecordedSelection::default(),
                })
                .unwrap()
                .generation,
            41
        );
        assert!(
            second
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id,
                    workspace: project.to_path_buf(),
                    storage_root: Some(project.join("relative-sessions").to_path_buf()),
                    resume: None,
                    selection: RecordedSelection::default(),
                })
                .is_err()
        );
        assert_eq!(first_trace.lock().unwrap().raw_roots, vec![raw]);
        assert_eq!(second_trace.lock().unwrap().starts, 0);
        assert!(!project.join("relative-sessions").exists());
    }

    #[test]
    fn explicit_saved_source_survives_a_changed_creation_directory_policy() {
        let (dir, project, _root, id) = workspace();
        let old = dir.path().join("previous-session-store");
        std::fs::create_dir(&old).unwrap();
        let file = old.join("original.jsonl");
        let bytes = format!("{}\n", json!({"type":"session", "id":id.0, "cwd":project}));
        std::fs::write(&file, &bytes).unwrap();
        let reservations = ExecutionReservations::default();
        let (mut first, trace) = runtime(&reservations);
        let (mut second, competitor) = runtime(&reservations);
        let creation = dir.path().join("new-unsaved-session-store");
        assert_eq!(
            first
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id.clone(),
                    workspace: project.to_path_buf(),
                    storage_root: Some(creation.to_path_buf()),
                    resume: Some(octarium_agent_protocol::NativeSessionRef::file(&file)),
                    selection: RecordedSelection::default(),
                })
                .unwrap()
                .generation,
            41
        );
        assert!(
            second
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id,
                    workspace: project.to_path_buf(),
                    storage_root: Some(old.to_path_buf()),
                    resume: Some(octarium_agent_protocol::NativeSessionRef::file(&file)),
                    selection: RecordedSelection::default(),
                })
                .is_err()
        );
        assert!(
            second
                .start(octarium_agent_protocol::AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: SessionId::new("original-session"),
                    workspace: project.to_path_buf(),
                    storage_root: Some(old.to_path_buf()),
                    resume: None,
                    selection: RecordedSelection::default(),
                })
                .is_err()
        );
        assert_eq!(trace.lock().unwrap().raw_roots, vec![creation]);
        assert_eq!(competitor.lock().unwrap().starts, 0);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), bytes);
    }
}
