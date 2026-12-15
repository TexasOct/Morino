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

#[cfg(test)]
mod tests;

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
