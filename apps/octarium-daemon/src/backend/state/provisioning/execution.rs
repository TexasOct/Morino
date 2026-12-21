//! One retained daemon attempt on the existing request executor. No session
//! startup state machine lives here: the exact service owns fresh admission,
//! settled settings, dispatch and native acknowledgement.
use std::panic::{AssertUnwindSafe, catch_unwind};

use octarium_api::{
    ServiceId, WorkspaceKey,
    workspace::{drafts::WorkspaceProvisioningId, provisioning::WorkspaceReservationRecord},
};
use octarium_store::workspaces::{WorkspaceDispatchAdmission, WorkspaceRegistryAdapter};
use octarium_sync::PoisonExt;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::WireWorkspacePoll,
    error::{WireBackendError, WireErrorCode},
    workspace::provisioning::{
        WireWorkspaceExecutionAction, WireWorkspaceExecutionReply, WireWorkspaceExecutionRequest,
        WireWorkspaceExecutionState,
    },
};

use super::DaemonState;

const CAPACITY: usize = 64;
// Leave executor workers available for Inspect, explicit release and shutdown.
const MAX_RUNNING: usize = crate::ipc::control::tasks::BUSINESS_THREADS / 2;
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(110);
static SETTLED_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(in crate::backend::state) struct Execution {
    original: Box<WorkspaceReservationRecord>,
    state: WireWorkspaceExecutionState,
    settled_seq: Option<u64>,
}

fn evict_settled_execution(
    registry: &WorkspaceRegistryAdapter,
    executions: &mut std::collections::HashMap<WorkspaceProvisioningId, Execution>,
) -> bool {
    let pick = |pred: &dyn Fn(&Execution) -> bool| {
        executions
            .iter()
            .filter(|(_, entry)| pred(entry))
            .min_by_key(|(_, entry)| entry.settled_seq.unwrap_or(u64::MAX))
            .map(|(id, _)| id.clone())
    };
    let victim = pick(&|entry| {
        matches!(
            entry.state,
            WireWorkspaceExecutionState::AcceptedInProcess { .. }
        )
    })
    .or_else(|| {
        pick(&|entry| {
            matches!(entry.state, WireWorkspaceExecutionState::Unknown { .. })
                && matches!(
                    registry.workspace_dispatch_armed(
                        &entry.original.original.client,
                        &entry.original.original.intent.operation,
                    ),
                    Ok(Some(_))
                )
        })
    })
    .or_else(|| pick(&|entry| matches!(entry.state, WireWorkspaceExecutionState::Refused { .. })));
    if let Some(id) = victim {
        executions.remove(&id);
        true
    } else {
        false
    }
}

struct Running<'a>(&'a std::sync::atomic::AtomicUsize);
impl<'a> Running<'a> {
    fn acquire(state: &'a DaemonState) -> Result<Self, WireBackendError> {
        use std::sync::atomic::Ordering;
        state
            .provisioning_running
            .try_update(Ordering::AcqRel, Ordering::Acquire, |running| {
                (running < MAX_RUNNING).then_some(running + 1)
            })
            .map_err(|_| {
                WireBackendError::new(
                    WireErrorCode::Backpressure,
                    "execution workers are occupied",
                )
            })?;
        Ok(Self(&state.provisioning_running))
    }
}
impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

struct Hold<'a> {
    state: &'a DaemonState,
    workspace: WorkspaceKey,
    /// Once an arm may have committed, observer failure is not release proof.
    retained: bool,
}
impl Drop for Hold<'_> {
    fn drop(&mut self) {
        if !self.retained {
            self.state
                .provisioning_holds
                .lock_or_recover()
                .remove(&self.workspace);
        }
    }
}

fn unknown(detail: &str) -> WireWorkspaceExecutionState {
    WireWorkspaceExecutionState::Unknown {
        error: WireBackendError::new(WireErrorCode::UnknownOutcome, detail),
    }
}

impl DaemonState {
    /// Runs only on the existing daemon request executor. Disconnection of the
    /// observer neither drops this stack nor revokes the internal workspace hold.
    /// Duplicates and Inspect observe retained state; they never execute again.
    pub(crate) fn answer_workspace_execution(
        &self,
        request: WireWorkspaceExecutionRequest,
        images: bool,
    ) -> Result<WireWorkspaceExecutionReply, WireBackendError> {
        request.validate()?;
        match request.action {
            WireWorkspaceExecutionAction::Inspect {
                expected_service,
                operation,
            } => {
                let expected = expected_service.to_api()?;
                self.validate_execution_service(&expected, false)?;
                let operation =
                    WorkspaceProvisioningId::parse(operation).map_err(WireBackendError::invalid)?;
                let record = self.workspace_reservation(&operation)?;
                let execution = if let Some(record) = &record {
                    let registry = self.owner.lock_or_recover().registry();
                    let executions = self.provisioning_executions.lock_or_recover();
                    observed_execution(&registry, record, executions.get(&operation))?
                        .unwrap_or(WireWorkspaceExecutionState::Reserved)
                } else {
                    WireWorkspaceExecutionState::Missing
                };
                Ok(WireWorkspaceExecutionReply {
                    schema: WIRE_SCHEMA_VERSION,
                    operation: operation.as_str().to_owned(),
                    record: record.as_ref().map(Into::into),
                    execution,
                })
            }
            WireWorkspaceExecutionAction::Execute {
                expected_service,
                record,
            } => {
                self.validate_execution_service(&expected_service.to_api()?, true)?;
                let record = record.to_api(self.provisioning_client())?;
                if !images && !record.original.intent.payload.attachments.is_empty() {
                    return Err(WireBackendError::new(
                        WireErrorCode::Unsupported,
                        "the text execution route does not accept attachments",
                    ));
                }
                let operation = record.original.intent.operation.clone();
                // Only the exact durable original may occupy retained capacity.
                // This read grants no arm/start permission; the arm transaction
                // independently validates its live membership fences.
                match self.workspace_reservation(&operation)? {
                    Some(original) if original == record => {}
                    Some(_) => {
                        return Err(WireBackendError::new(
                            WireErrorCode::Conflict,
                            "execution original differs from durable reservation",
                        ));
                    }
                    None => {
                        return Err(WireBackendError::new(
                            WireErrorCode::NotFound,
                            "execution reservation is missing",
                        ));
                    }
                }
                let registry = self.owner.lock_or_recover().registry();
                {
                    // Serialize observation and new process-custody admission.
                    // Clone the registry before this lock; never hold owner here.
                    let mut executions = self.provisioning_executions.lock_or_recover();
                    if let Some(observed) =
                        observed_execution(&registry, &record, executions.get(&operation))?
                    {
                        return Ok(execution_reply(&record, observed));
                    }
                    if executions.len() >= CAPACITY
                        && !evict_settled_execution(&registry, &mut executions)
                    {
                        return Err(WireBackendError::new(
                            WireErrorCode::Backpressure,
                            "retained execution custody is full",
                        ));
                    }
                    executions.insert(
                        operation.clone(),
                        Execution {
                            original: Box::new(record.clone()),
                            state: WireWorkspaceExecutionState::Pending,
                            settled_seq: None,
                        },
                    );
                }
                let execution = match catch_unwind(AssertUnwindSafe(|| {
                    self.run_workspace_execution(&record)
                })) {
                    Ok(Ok(state)) => state,
                    // A marker may have become visible during pre-arm refusal.
                    // Only a successful no-marker read supports a safe refusal.
                    Ok(Err(error)) => match observed_execution(&registry, &record, None) {
                        Ok(Some(observed)) => observed,
                        Ok(None) => WireWorkspaceExecutionState::Refused { error },
                        Err(error) => unknown(&format!(
                            "could not establish pre-dispatch refusal: {error}"
                        )),
                    },
                    Err(_) => unknown("original execution worker panicked; never replay"),
                };
                let mut executions = self.provisioning_executions.lock_or_recover();
                let entry = executions
                    .get_mut(&operation)
                    .expect("retained executions are never evicted while Pending");
                entry.state = execution.clone();
                entry.settled_seq =
                    Some(SETTLED_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
                drop(executions);
                Ok(execution_reply(&record, execution))
            }
        }
    }

    fn validate_execution_service(
        &self,
        expected: &ServiceId,
        exact: bool,
    ) -> Result<(), WireBackendError> {
        if expected.backend != self.service.backend {
            return Err(WireBackendError::new(
                WireErrorCode::WrongBackend,
                "execution belongs to another backend",
            ));
        }
        if exact && expected != &self.service {
            return Err(WireBackendError::new(
                WireErrorCode::StaleEpoch,
                "execution service changed",
            ));
        }
        Ok(())
    }

    fn hold_execution(&self, workspace: &WorkspaceKey) -> Result<Hold<'_>, WireBackendError> {
        // Same ordering as retirement and release publication. Removal holds the
        // exclusive admission guard; every live execution invalidates old proof.
        let _admission = self.workspace_operation()?;
        let mut slots = self.workspaces.lock_or_recover();
        let mut holds = self.provisioning_holds.lock_or_recover();
        if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
            return Err(WireBackendError::new(
                WireErrorCode::Stopping,
                "daemon is stopping",
            ));
        }
        if holds.contains(workspace) {
            return Err(WireBackendError::new(
                WireErrorCode::Busy,
                "workspace has another provisioning original",
            ));
        }
        if let Some(slot) = slots.get_mut(workspace) {
            let revision = slot.release_revision.checked_add(1).ok_or_else(|| {
                WireBackendError::new(
                    WireErrorCode::QueueFull,
                    "workspace command revision exhausted",
                )
            })?;
            slot.release_revision = revision;
            slot.release = None;
        }
        holds.insert(workspace.clone());
        Ok(Hold {
            state: self,
            workspace: workspace.clone(),
            retained: false,
        })
    }

    fn run_workspace_execution(
        &self,
        record: &WorkspaceReservationRecord,
    ) -> Result<WireWorkspaceExecutionState, WireBackendError> {
        if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
            return Err(WireBackendError::new(
                WireErrorCode::Stopping,
                "daemon is stopping",
            ));
        }
        let payload = &record.original.intent.payload;
        if record.effective_agent != "pi"
            || record.effective_settings.model.is_none()
            || record.effective_settings.thinking.is_none()
        {
            return Err(WireBackendError::new(
                WireErrorCode::Unsupported,
                "execution requires explicit Pi model and thinking settings",
            ));
        }
        payload
            .first_prompt_images()
            .map_err(|error| WireBackendError::from(&error))?;
        let _running = Running::acquire(self)?;
        let mut hold = self.hold_execution(&record.destination.workspace)?;
        let registry = self.owner.lock_or_recover().registry();
        // Arm before any startup. Historical/lost-ack markers cannot cause even
        // speculative startup. The new winner is consumed on every later exit.
        let winner = {
            let _admission = self.workspace_operation()?;
            hold.retained = true;
            match registry.arm_workspace_dispatch(record) {
                Ok(WorkspaceDispatchAdmission::Won(winner)) => {
                    hold.retained = true;
                    winner
                }
                Ok(WorkspaceDispatchAdmission::AlreadyArmed(_)) => {
                    hold.retained = false;
                    return Ok(unknown("dispatch is already armed; never replay"));
                }
                Err(error) => {
                    // A lost write acknowledgement may have installed a marker.
                    // Never advertise this as a safe pre-effect refusal.
                    hold.retained = true;
                    return Ok(unknown(&format!("dispatch arm is uncertain: {error}")));
                }
            }
        };
        let armed = winner.armed().clone();
        let deadline = std::time::Instant::now() + DEADLINE;
        let mut acquired = self.acquire_interest(None, &record.destination.workspace);
        let (token, service) = loop {
            match acquired {
                WireWorkspacePoll::Ready { .. } => {
                    let slots = self.workspaces.lock_or_recover();
                    if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
                        return Ok(unknown("daemon stopped before original startup"));
                    }
                    let Some(slot) = slots.get(&record.destination.workspace) else {
                        return Ok(unknown("armed workspace disappeared"));
                    };
                    break (slot.token.clone(), slot.handle.identity());
                }
                WireWorkspacePoll::Pending { ticket } if std::time::Instant::now() < deadline => {
                    if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
                        return Ok(unknown("daemon stopped during original acquisition"));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    let Ok(_admission) = self.workspace_operation() else {
                        return Ok(unknown(
                            "original workspace publication was fenced; never replay",
                        ));
                    };
                    acquired = self.poll_admitted(None, ticket);
                }
                WireWorkspacePoll::Pending { .. } => {
                    return Ok(unknown("original workspace acquisition timed out"));
                }
                WireWorkspacePoll::Failed { error, .. } => {
                    return Ok(unknown(&format!("armed acquisition refused: {error}")));
                }
            }
        };
        let acceptance = {
            let slots = self.workspaces.lock_or_recover();
            if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
                return Ok(unknown("daemon stopped before original startup"));
            }
            if !slots
                .get(&record.destination.workspace)
                .is_some_and(|slot| slot.token == token)
            {
                return Ok(unknown("original acquisition changed before admission"));
            }
            match self
                .owner
                .lock_or_recover()
                .start_reserved_prompt(&token, &service, winner)
            {
                Ok(acceptance) => acceptance,
                Err(error) => return Ok(unknown(&format!("armed startup refused: {error}"))),
            }
        };
        loop {
            if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
                return Ok(unknown(
                    "daemon stopped while the original native outcome was pending",
                ));
            }
            match acceptance.try_poll() {
                Ok(Some(Ok(accepted))) => {
                    if accepted.armed() != &armed
                        || accepted.lease().service != service
                        || accepted.lease().session != record.destination
                    {
                        return Ok(unknown("native acceptance does not match the original"));
                    }
                    // Only this private, service-issued positive proof can
                    // consume the original recording custody. A lost write
                    // acknowledgement remains Unknown, never a safe refusal.
                    let receipt = match accepted.record_native_ack() {
                        Ok(receipt) => receipt,
                        Err(error) => {
                            return Ok(unknown(&format!(
                                "native acknowledgement persistence is uncertain: {error}"
                            )));
                        }
                    };
                    hold.retained = false;
                    // Preserve the v1 vocabulary. Its historical identity is
                    // never a current runtime lease or replay grant.
                    return Ok(accepted_state(receipt));
                }
                Ok(Some(Err(error))) | Err(error) => {
                    return Ok(WireWorkspaceExecutionState::Unknown {
                        error: WireBackendError::from(&error),
                    });
                }
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(2))
                }
                Ok(None) => {
                    return Ok(unknown(
                        "original native acceptance timed out; never replay",
                    ));
                }
            }
        }
    }
}

/// Durable acceptance wins, but an armed live worker still owns Pending. A
/// historical marker outranks local terminal refusals and every fresh admission
/// limit. No result here grants permission to restart or resend the original.
fn observed_execution(
    registry: &WorkspaceRegistryAdapter,
    record: &WorkspaceReservationRecord,
    retained: Option<&Execution>,
) -> Result<Option<WireWorkspaceExecutionState>, WireBackendError> {
    if let Some(receipt) = registry
        .workspace_native_ack(&record.original.client, &record.original.intent.operation)
        .map_err(|error| WireBackendError::from(&error))?
    {
        receipt
            .validate_against(record, &receipt.armed)
            .map_err(|error| WireBackendError::from(&error))?;
        return Ok(Some(accepted_state(receipt)));
    }
    if let Some(entry) = retained {
        if *entry.original != *record {
            return Err(WireBackendError::new(
                WireErrorCode::Conflict,
                "execution original differs",
            ));
        }
        if matches!(
            entry.state,
            WireWorkspaceExecutionState::Pending | WireWorkspaceExecutionState::Unknown { .. }
        ) {
            // Preserve the retained original's uncertainty and diagnostic; a
            // marker only needs to override a contradictory safe refusal.
            return Ok(Some(entry.state.clone()));
        }
    }
    if registry
        .workspace_dispatch_armed(&record.original.client, &record.original.intent.operation)
        .map_err(|error| WireBackendError::from(&error))?
        .is_some()
    {
        return Ok(Some(unknown(
            "a durable dispatch marker grants no restart or replay permission",
        )));
    }
    Ok(retained.map(|entry| entry.state.clone()))
}

fn accepted_state(
    receipt: octarium_api::workspace::provisioning::WorkspaceNativeAckReceipt,
) -> WireWorkspaceExecutionState {
    WireWorkspaceExecutionState::AcceptedInProcess {
        service: (&receipt.historical_lease().service).into(),
        generation: receipt.generation,
        opening_incarnation: receipt.opening_incarnation,
        request_id: receipt.request_id,
        dispatch_revision: receipt.armed.revision,
    }
}

fn execution_reply(
    record: &WorkspaceReservationRecord,
    execution: WireWorkspaceExecutionState,
) -> WireWorkspaceExecutionReply {
    WireWorkspaceExecutionReply {
        schema: WIRE_SCHEMA_VERSION,
        operation: record.original.intent.operation.as_str().to_owned(),
        record: Some(record.into()),
        execution,
    }
}

#[cfg(test)]
mod tests {
    //! Real registry + host + fresh service + native port, without a provider process.
    use std::{
        collections::{HashMap, VecDeque},
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    use octarium_agent_protocol::{
        AgentCommandError, AgentEnvelope, AgentLaunchRequest, AgentObservation, AgentRuntimeHost,
        AgentStartError, AgentStartResult, AgentStatus, AgentStopOutcome, ExtensionReply,
        NativeSessionIdentity, NativeSessionRef, QueueCustody, Receipt, SessionIntent,
    };
    use octarium_domain::SessionId;
    use octarium_host::RuntimeDependencies;
    use octarium_pi::{
        process::{RuntimeEvent, RuntimeEventKind},
        protocol::{DecodedRecord, RpcResponse},
    };

    use super::{super::tests as reservation, *};

    #[derive(Default)]
    struct Trace {
        running: HashMap<SessionId, u64>,
        events: VecDeque<AgentEnvelope>,
        held: VecDeque<AgentEnvelope>,
        starts: usize,
        launched_in: Option<std::path::PathBuf>,
        prompts: Vec<String>,
        prompt_images: Vec<serde_json::Value>,
        hold_prompt: bool,
        receipts: u64,
    }
    struct Profile;
    impl octarium_agent_protocol::AgentProfile for Profile {
        fn identity(&self) -> octarium_agent_protocol::AgentIdentity {
            octarium_agent_protocol::AgentIdentity {
                key: octarium_agent_protocol::AgentKey::new("pi"),
                display_name: "Execution fixture".into(),
                version: Default::default(),
            }
        }
        fn capabilities(&self) -> octarium_agent_protocol::AgentCapabilities {
            use octarium_agent_protocol::{AgentCapabilities, Capability};
            AgentCapabilities::none()
                .with(Capability::ModelSwitch)
                .with(Capability::ThinkingLevels)
        }
    }
    struct Runtime(Arc<Mutex<Trace>>);
    impl QueueCustody for Runtime {
        fn reserve(&mut self, id: &SessionId, generation: u64) -> bool {
            self.0.lock().unwrap().running.get(id) == Some(&generation)
        }
        fn drained(&mut self, id: &SessionId, generation: u64) -> bool {
            let trace = self.0.lock().unwrap();
            trace.running.get(id) != Some(&generation)
                && !trace
                    .events
                    .iter()
                    .chain(&trace.held)
                    .any(|event| &event.session_id == id && event.generation == generation)
        }
        fn release(&mut self, _: &SessionId, _: u64) {}
    }
    impl AgentRuntimeHost for Runtime {
        fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
            Some(self)
        }
        fn status(&self, id: &SessionId) -> AgentStatus {
            self.0
                .lock()
                .unwrap()
                .running
                .get(id)
                .map_or(AgentStatus::NotRunning, |generation| AgentStatus::Running {
                    generation: *generation,
                })
        }
        fn start(
            &mut self,
            request: AgentLaunchRequest,
        ) -> Result<AgentStartResult, AgentStartError> {
            assert!(request.resume.is_none());
            assert!(request.fresh_membership_epoch.is_some());
            let mut trace = self.0.lock().unwrap();
            trace.launched_in = Some(request.workspace.clone());
            trace.starts += 1;
            let generation = trace.starts as u64;
            trace.running.insert(request.session.clone(), generation);
            let native = NativeSessionIdentity::new(
                request.session.clone(),
                NativeSessionRef::file(
                    request
                        .storage_root
                        .as_ref()
                        .unwrap()
                        .join(format!("{}.jsonl", request.session.0)),
                ),
            );
            Ok(AgentStartResult::new(generation, native))
        }
        fn send(
            &mut self,
            id: &SessionId,
            intent: SessionIntent,
        ) -> Result<Receipt, AgentCommandError> {
            let value = octarium_pi::agent::commands::encode_intent(intent)?;
            let kind = value["type"].as_str().unwrap().to_owned();
            let mut trace = self.0.lock().unwrap();
            trace.receipts += 1;
            let request = format!("execution-{}", trace.receipts);
            if kind == "prompt" {
                trace.prompt_images.push(value["images"].clone());
                trace
                    .prompts
                    .push(value["message"].as_str().unwrap().to_owned());
            }
            let data = match kind.as_str() {
                "get_state" => {
                    serde_json::json!({"sessionId":id.0,"model":{"provider":"isolated","id":"model","name":"Injected","reasoning":false},"thinkingLevel":"off"})
                }
                "get_entries" => serde_json::json!({"entries":[]}),
                "get_available_thinking_levels" => serde_json::json!({"levels":["off"]}),
                "get_available_models" => serde_json::json!({"models":[]}),
                _ => serde_json::json!({}),
            };
            let response: AgentEnvelope = RuntimeEvent {
                observation: AgentObservation::synthetic(),
                session_id: id.clone(),
                generation: trace.running[id],
                kind: RuntimeEventKind::Record(DecodedRecord::Response(RpcResponse {
                    id: Some(request.clone()),
                    command: Some(kind.clone()),
                    success: true,
                    data: Some(data),
                    error: None,
                    raw: serde_json::json!({}),
                })),
            }
            .into();
            if kind == "prompt" && trace.hold_prompt {
                trace.held.push_back(response);
            } else {
                trace.events.push_back(response);
            }
            Ok(Receipt::new(request))
        }
        fn extension_response_typed(
            &mut self,
            _: &SessionId,
            _: ExtensionReply,
        ) -> Result<(), AgentCommandError> {
            Ok(())
        }
        fn stop(&mut self, id: &SessionId, _: Duration) -> AgentStopOutcome {
            let generation = self.0.lock().unwrap().running.remove(id).unwrap();
            AgentStopOutcome::Stopped {
                session_id: id.clone(),
                generation,
                code: Some(0),
            }
        }
        fn poll(&mut self) -> Vec<AgentEnvelope> {
            self.0.lock().unwrap().events.drain(..).collect()
        }
    }
    struct Allow;
    impl octarium_api::workspace::provisioning::WorkspaceReservationPreflight for Allow {
        fn validate_session(
            &self,
            _: &str,
            _: &octarium_api::workspace::drafts::WorkspaceDraftSettings,
            _: &octarium_api::workspace::drafts::WorkspaceDraftPayload,
        ) -> Result<(), octarium_api::BackendError> {
            Ok(())
        }
    }
    fn fixture() -> (tempfile::TempDir, DaemonState, Arc<Mutex<Trace>>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let trace = Arc::new(Mutex::new(Trace::default()));
        let dependencies = dependencies(trace.clone());
        let (dir, state, _) =
            crate::backend::state::tests::fixture_with_dependencies(dir, root, dependencies);
        state.set_provisioning_preflight(Arc::new(Allow));
        (dir, state, trace)
    }
    #[test]
    fn archive_reclaims_acquired_workspace_and_restore_opens_a_new_runtime() {
        use octarium_wire::{
            catalog::WireWorkspacePoll, ids::WireWorkspaceKey, registry::WireSetWorkspaceArchived,
        };

        let (_dir, state, _) = fixture();
        let snapshot = state.registry_snapshot().unwrap();
        let key = WorkspaceKey {
            backend: state.service.backend.clone(),
            workspace: snapshot.workspaces[0].to_api().unwrap().id,
        };
        state.register_close_owner(1);
        state.register_close_owner(2);
        let acquire = || {
            let deadline = Instant::now() + Duration::from_secs(4);
            let mut poll = state.acquire(1, &key);
            loop {
                match poll {
                    WireWorkspacePoll::Ready { service, .. } => return service,
                    WireWorkspacePoll::Pending { ticket } if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(2));
                        poll = state.poll(1, ticket);
                    }
                    _ => panic!("workspace did not open: {poll:?}"),
                }
            }
        };
        let first = acquire();
        let change = |version, archived| WireSetWorkspaceArchived {
            schema: WIRE_SCHEMA_VERSION,
            service: (&state.service).into(),
            workspace: WireWorkspaceKey::from(&key),
            version,
            archived,
        };
        assert!(matches!(
            state.acquire(2, &key),
            WireWorkspacePoll::Ready { .. }
        ));
        let version = state.registry_snapshot().unwrap().version.unwrap();
        assert_eq!(
            state
                .set_workspace_archived(1, change(version.clone(), true))
                .unwrap_err()
                .code,
            WireErrorCode::Busy
        );
        state.release(2, &key).unwrap();
        state
            .set_workspace_archived(1, change(version, true))
            .unwrap();
        assert!(state.owner.lock_or_recover().workspace_tokens().is_empty());
        assert!(matches!(
            state.acquire(1, &key),
            WireWorkspacePoll::Failed { .. }
        ));
        state
            .set_workspace_archived(1, change(state.workspace_archives().version, false))
            .unwrap();
        assert_ne!(acquire(), first);
        state.shutdown().unwrap();
    }

    fn dependencies(trace: Arc<Mutex<Trace>>) -> RuntimeDependencies {
        let runtime = trace;
        let reader = Arc::new(|_: &std::path::Path| {
            Ok(serde_json::from_value(serde_json::json!({"models":[{"provider":"isolated","id":"model","name":"Injected","reasoning":false}],"capabilities":[],"default":{"model":{"provider":"isolated","modelId":"model"},"thinking":"off"}})).unwrap())
        });
        RuntimeDependencies::from_catalog(
            move || Box::new(Runtime(runtime.clone())),
            Arc::new(octarium_pi::agent::catalog::PiCatalog::with_model_reader(
                reader,
            )),
        )
        .with_profile(Arc::new(Profile))
    }
    fn reserve(state: &DaemonState) -> WorkspaceReservationRecord {
        reserve_payload(state, "hello", Vec::new())
    }

    fn reserve_payload(
        state: &DaemonState,
        text: &str,
        attachments: Vec<octarium_api::workspace::drafts::WorkspaceDraftAttachment>,
    ) -> WorkspaceReservationRecord {
        reserve_at(state, text, attachments, None)
    }
    fn reserve_at(
        state: &DaemonState,
        text: &str,
        attachments: Vec<octarium_api::workspace::drafts::WorkspaceDraftAttachment>,
        base: Option<String>,
    ) -> WorkspaceReservationRecord {
        let mut request = reservation::request(
            state,
            reservation::project(state),
            "executed-workspace",
            "executed-session",
        );
        request.intent.target.agent =
            octarium_api::workspace::drafts::WorkspaceDraftAgent::Session { agent: "pi".into() };
        request.intent.target.settings.model =
            Some(octarium_api::workspace::drafts::WorkspaceDraftModel {
                provider: "isolated".into(),
                id: "model".into(),
            });
        request.intent.target.settings.thinking = Some("off".into());
        request.intent.payload.text = text.into();
        request.intent.payload.attachments = attachments;
        request.intent.target.worktree_base = base;
        state.reserve_workspace(request).unwrap()
    }
    fn execute(
        state: &DaemonState,
        record: &WorkspaceReservationRecord,
    ) -> Result<WireWorkspaceExecutionReply, WireBackendError> {
        state.answer_workspace_execution(
            WireWorkspaceExecutionRequest {
                schema: WIRE_SCHEMA_VERSION,
                action: WireWorkspaceExecutionAction::Execute {
                    expected_service: (&state.service).into(),
                    record: Box::new(record.into()),
                },
            },
            false,
        )
    }
    fn inspect(
        state: &DaemonState,
        record: &WorkspaceReservationRecord,
    ) -> WireWorkspaceExecutionReply {
        let mut service = state.service.clone();
        service.epoch += 1;
        let reply = state
            .answer_workspace_execution(
                WireWorkspaceExecutionRequest {
                    schema: WIRE_SCHEMA_VERSION,
                    action: WireWorkspaceExecutionAction::Inspect {
                        expected_service: (&service).into(),
                        operation: record.original.intent.operation.as_str().into(),
                    },
                },
                false,
            )
            .unwrap();
        reply.validate().unwrap();
        reply
    }
    fn wait(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < deadline, "execution readiness timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn settle_task(
        state: &DaemonState,
        record: &WorkspaceReservationRecord,
        trace: &Arc<Mutex<Trace>>,
    ) {
        // Execution acceptance does not stop a task. Explicitly release the exact
        // running generation before fixture shutdown; never infer physical drain.
        let handle = state.workspaces.lock_or_recover()[&record.destination.workspace]
            .handle
            .clone();
        let query = handle
            .query(octarium_api::Query::Session {
                session: record.destination.clone(),
            })
            .unwrap();
        let mut lease = None;
        wait(|| {
            if let octarium_api::RequestPoll::Ready(Ok(octarium_api::QueryResult::Session(
                snapshot,
            ))) = query.try_poll().unwrap()
            {
                lease = snapshot.settings.confirmed_lease.clone();
            }
            lease.is_some()
        });
        let result = handle
            .command(octarium_api::Command::ReleaseSession {
                lease: lease.unwrap(),
            })
            .unwrap();
        wait(|| {
            matches!(
                result.try_poll().unwrap(),
                octarium_api::RequestPoll::Ready(Ok(_))
            )
        });
        wait(|| trace.lock().unwrap().running.is_empty());
    }

    #[test]
    fn execution_capacity_keeps_control_workers_free_and_releases_only_running_seats() {
        let (_dir, state, _) = fixture();
        let first = Running::acquire(&state).unwrap();
        let second = Running::acquire(&state).unwrap();
        assert_eq!(
            Running::acquire(&state).err().unwrap().code,
            WireErrorCode::Backpressure
        );
        const { assert!(MAX_RUNNING < crate::ipc::control::tasks::BUSINESS_THREADS) };
        drop(first);
        let replacement = Running::acquire(&state).unwrap();
        drop(second);
        drop(replacement);
        assert_eq!(
            state
                .provisioning_running
                .load(std::sync::atomic::Ordering::Acquire),
            0
        );
        state.shutdown().unwrap();
    }

    #[test]
    fn execution_refuses_shutdown_before_arming_or_acquiring() {
        let (_dir, state, trace) = fixture();
        let record = reserve(&state);
        state.begin_shutdown();
        let reply = execute(&state, &record).unwrap();
        reply.validate().unwrap();
        assert!(matches!(
            reply.execution,
            WireWorkspaceExecutionState::Refused { .. }
        ));
        assert!(
            state
                .owner
                .lock_or_recover()
                .registry()
                .workspace_dispatch_armed(
                    &state.provisioning_client(),
                    &record.original.intent.operation,
                )
                .unwrap()
                .is_none()
        );
        assert_eq!(trace.lock().unwrap().starts, 0);
        assert!(state.provisioning_holds.lock_or_recover().is_empty());
        state.shutdown().unwrap();
    }

    #[test]
    fn named_execution_route_validates_authority_and_observes_without_starting() {
        use octarium_protocol::{OperationName, OperationRequest, Outcome, RequestId};
        use octarium_wire::workspace::provisioning::OPERATION_WORKSPACE_EXECUTION;
        let (_dir, state, trace) = fixture();
        let record = reserve(&state);
        let request = |arguments| OperationRequest {
            id: RequestId::new(state.info().backend_id.clone(), state.info().epoch, 1),
            name: OperationName::new(OPERATION_WORKSPACE_EXECUTION).unwrap(),
            arguments,
        };
        let inspect = WireWorkspaceExecutionRequest {
            schema: WIRE_SCHEMA_VERSION,
            action: WireWorkspaceExecutionAction::Inspect {
                expected_service: (&state.service).into(),
                operation: record.original.intent.operation.as_str().into(),
            },
        };
        let arguments = serde_json::to_value(&inspect).unwrap();
        match crate::ipc::dispatch::answer(&state, 99, &request(arguments.clone())) {
            Outcome::Completed { body } => {
                let reply: WireWorkspaceExecutionReply = serde_json::from_value(body).unwrap();
                reply.validate().unwrap();
                assert!(matches!(
                    reply.execution,
                    WireWorkspaceExecutionState::Reserved
                ));
            }
            other => panic!("unexpected execution outcome {other:?}"),
        }
        let mut extra = arguments;
        extra["action"]["client"] = serde_json::json!("untrusted");
        match crate::ipc::dispatch::answer(&state, 99, &request(extra)) {
            Outcome::Failed { error } => assert_eq!(error.code, "invalid_input"),
            other => panic!("unexpected malformed execution outcome {other:?}"),
        }
        let mut service = state.service.clone();
        service.epoch += 1;
        let stale = WireWorkspaceExecutionRequest {
            schema: WIRE_SCHEMA_VERSION,
            action: WireWorkspaceExecutionAction::Execute {
                expected_service: (&service).into(),
                record: Box::new((&record).into()),
            },
        };
        match crate::ipc::dispatch::answer(
            &state,
            99,
            &request(serde_json::to_value(stale).unwrap()),
        ) {
            Outcome::Failed { error } => assert_eq!(error.code, "stale_epoch"),
            other => panic!("unexpected stale execution outcome {other:?}"),
        }
        assert!(state.provisioning_executions.lock_or_recover().is_empty());
        assert!(state.provisioning_holds.lock_or_recover().is_empty());
        assert_eq!(trace.lock().unwrap().starts, 0);
        state.shutdown().unwrap();
    }

    #[test]
    fn execution_rejects_forged_originals_without_retaining_capacity_or_arming() {
        let (_dir, state, trace) = fixture();
        let record = reserve(&state);
        let mut changed = record.clone();
        changed.original.intent.payload.text = "forged".into();
        assert_eq!(
            execute(&state, &changed).unwrap_err().code,
            WireErrorCode::Conflict
        );
        let mut missing = record.clone();
        missing.original.intent.operation = WorkspaceProvisioningId::generate().unwrap();
        assert_eq!(
            execute(&state, &missing).unwrap_err().code,
            WireErrorCode::NotFound
        );
        assert!(state.provisioning_executions.lock_or_recover().is_empty());
        assert!(state.provisioning_holds.lock_or_recover().is_empty());
        assert!(matches!(
            inspect(&state, &record).execution,
            WireWorkspaceExecutionState::Reserved
        ));
        assert_eq!(trace.lock().unwrap().starts, 0);
        state.shutdown().unwrap();
    }

    #[test]
    fn execution_observes_historical_marker_without_starting_or_replaying() {
        let (_dir, state, trace) = fixture();
        let record = reserve(&state);
        let registry = state.owner.lock_or_recover().registry();
        drop(registry.arm_workspace_dispatch(&record).unwrap());
        let reply = execute(&state, &record).unwrap();
        reply.validate().unwrap();
        assert!(matches!(
            reply.execution,
            WireWorkspaceExecutionState::Unknown { .. }
        ));
        assert_eq!(execute(&state, &record).unwrap(), reply);
        assert_eq!(inspect(&state, &record), reply);
        assert_eq!(trace.lock().unwrap().starts, 0);
        assert!(state.workspaces.lock_or_recover().is_empty());
        assert!(state.provisioning_holds.lock_or_recover().is_empty());
        state.shutdown().unwrap();
    }

    #[test]
    fn historical_marker_after_reopen_precedes_capacity_holds_and_shutdown() {
        let (dir, state, _) = fixture();
        let record = reserve(&state);
        drop(
            state
                .owner
                .lock_or_recover()
                .registry()
                .arm_workspace_dispatch(&record)
                .unwrap(),
        );
        state.shutdown().unwrap();
        drop(state);

        let trace = Arc::new(Mutex::new(Trace::default()));
        let host = crate::backend::host::Host::open(
            octarium_host::StartupConfig {
                session_root_override: Some(dir.path().join("sessions")),
                metadata_path: dir.path().join("metadata.json"),
            },
            octarium_protocol::Epoch(2),
            dependencies(trace.clone()),
        )
        .unwrap();
        let (owner, info, capabilities) = host.into_parts();
        let service =
            octarium_api::identity::allocate_service_id(owner.backend_id().clone()).unwrap();
        let state = DaemonState::new(owner, info, capabilities, service);
        let assert_historical = || {
            for reply in [execute(&state, &record).unwrap(), inspect(&state, &record)] {
                reply.validate().unwrap();
                assert!(
                    matches!(reply.execution, WireWorkspaceExecutionState::Unknown { .. }),
                    "historical dispatch was misclassified: {:?}",
                    reply.execution,
                );
            }
            assert_eq!(trace.lock().unwrap().starts, 0);
            assert!(trace.lock().unwrap().prompts.is_empty());
            assert!(state.workspaces.lock_or_recover().is_empty());
        };
        let first = Running::acquire(&state).unwrap();
        let second = Running::acquire(&state).unwrap();
        assert_historical();
        drop((first, second));
        assert!(state.provisioning_executions.lock_or_recover().is_empty());

        // A full process cache must not prevent observation of a durable original.
        for _ in 0..CAPACITY {
            state.provisioning_executions.lock_or_recover().insert(
                WorkspaceProvisioningId::generate().unwrap(),
                Execution {
                    original: Box::new(record.clone()),
                    state: WireWorkspaceExecutionState::Pending,
                    settled_seq: None,
                },
            );
        }
        assert_historical();
        assert_eq!(
            state.provisioning_executions.lock_or_recover().len(),
            CAPACITY
        );
        state.provisioning_executions.lock_or_recover().clear();

        // No fresh hold is required, even if another original owns this workspace.
        state
            .provisioning_holds
            .lock_or_recover()
            .insert(record.destination.workspace.clone());
        assert_historical();
        assert_eq!(state.provisioning_holds.lock_or_recover().len(), 1);
        state.provisioning_holds.lock_or_recover().clear();
        state.begin_shutdown();
        assert_historical();
        assert!(state.provisioning_executions.lock_or_recover().is_empty());
        assert!(state.provisioning_holds.lock_or_recover().is_empty());
        state.shutdown().unwrap();
    }

    #[test]
    fn historical_marker_overrides_cached_prearm_refusal_without_reexecution() {
        let (_dir, state, trace) = fixture();
        let record = reserve(&state);
        let first = Running::acquire(&state).unwrap();
        let second = Running::acquire(&state).unwrap();
        let refused = execute(&state, &record).unwrap();
        assert!(matches!(
            refused.execution,
            WireWorkspaceExecutionState::Refused { .. }
        ));
        assert_eq!(inspect(&state, &record), refused);
        drop((first, second));
        drop(
            state
                .owner
                .lock_or_recover()
                .registry()
                .arm_workspace_dispatch(&record)
                .unwrap(),
        );
        // Both observation routes must prefer newly visible durable uncertainty to
        // the earlier local no-effect refusal. Neither may repeat the execution.
        for reply in [inspect(&state, &record), execute(&state, &record).unwrap()] {
            assert!(matches!(
                reply.execution,
                WireWorkspaceExecutionState::Unknown { .. }
            ));
        }
        assert_eq!(trace.lock().unwrap().starts, 0);
        assert!(trace.lock().unwrap().prompts.is_empty());
        assert!(state.workspaces.lock_or_recover().is_empty());
        assert!(state.provisioning_holds.lock_or_recover().is_empty());
        state.shutdown().unwrap();
    }

    #[test]
    fn execution_retains_original_across_disconnect_and_accepts_only_native_ack() {
        let (_dir, state, trace) = fixture();
        let record = reserve(&state);
        trace.lock().unwrap().hold_prompt = true;
        assert!(state.capabilities.features.iter().any(|feature| feature
            == octarium_wire::workspace::provisioning::FEATURE_WORKSPACE_EXECUTION));
        std::thread::scope(|scope| {
            let execution = scope.spawn(|| execute(&state, &record).unwrap());
            wait(|| !trace.lock().unwrap().held.is_empty());
            assert!(matches!(
                inspect(&state, &record).execution,
                WireWorkspaceExecutionState::Pending
            ));
            assert!(matches!(
                execute(&state, &record).unwrap().execution,
                WireWorkspaceExecutionState::Pending
            ));
            state.release_origin(91);
            assert!(
                state
                    .provisioning_holds
                    .lock_or_recover()
                    .contains(&record.destination.workspace)
            );
            assert_eq!(
                state
                    .retire(91, &record.destination.workspace)
                    .unwrap_err()
                    .code,
                WireErrorCode::Busy
            );
            let mut native = trace.lock().unwrap();
            let ack = native.held.pop_front().unwrap();
            native.events.push_back(ack);
            drop(native);
            let reply = execution.join().unwrap();
            reply.validate().unwrap();
            assert!(matches!(
                reply.execution,
                WireWorkspaceExecutionState::AcceptedInProcess { .. }
            ));
            assert_eq!(execute(&state, &record).unwrap(), reply);
            assert_eq!(inspect(&state, &record), reply);
        });
        assert!(state.provisioning_holds.lock_or_recover().is_empty());
        assert_eq!(trace.lock().unwrap().starts, 1);
        assert_eq!(trace.lock().unwrap().prompts, ["hello"]);
        settle_task(&state, &record, &trace);
        state.shutdown().unwrap();
    }

    #[test]
    fn image_first_prompt_dispatches_once_and_remains_inspectable() {
        use octarium_api::workspace::drafts::WorkspaceDraftAttachment;
        use octarium_protocol::{OperationName, OperationRequest};
        use octarium_wire::workspace::provisioning::OPERATION_WORKSPACE_IMAGE_EXECUTION;
        let (_dir, state, trace) = fixture();
        let data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a1FUAAAAASUVORK5CYII=";
        let image = WorkspaceDraftAttachment::Image {
            mime_type: "image/png".into(),
            data: data.into(),
            display_name: Some("screen.png".into()),
        };
        let record = reserve_payload(&state, "", vec![image.clone(), image]);
        let request = WireWorkspaceExecutionRequest {
            schema: WIRE_SCHEMA_VERSION,
            action: WireWorkspaceExecutionAction::Execute {
                expected_service: (&state.service).into(),
                record: Box::new((&record).into()),
            },
        };
        assert_eq!(
            state
                .answer_workspace_execution(request.clone(), false)
                .unwrap_err()
                .code,
            WireErrorCode::Unsupported
        );
        assert_eq!(trace.lock().unwrap().starts, 0);
        let operation = OperationRequest {
            id: octarium_protocol::RequestId::new(
                state.info().backend_id.clone(),
                state.info().epoch,
                1,
            ),
            name: OperationName::new(OPERATION_WORKSPACE_IMAGE_EXECUTION).unwrap(),
            arguments: serde_json::to_value(&request).unwrap(),
        };
        let octarium_protocol::Outcome::Completed { body } =
            crate::ipc::dispatch::answer(&state, 99, &operation)
        else {
            panic!("image execution operation did not complete");
        };
        let reply: WireWorkspaceExecutionReply = serde_json::from_value(body).unwrap();
        assert!(matches!(
            reply.execution,
            WireWorkspaceExecutionState::AcceptedInProcess { .. }
        ));
        assert_eq!(
            state.answer_workspace_execution(request, true).unwrap(),
            reply
        );
        assert_eq!(inspect(&state, &record), reply);
        {
            let trace = trace.lock().unwrap();
            assert_eq!(trace.starts, 1);
            assert_eq!(trace.prompts, [""]);
            let images = trace.prompt_images[0].as_array().unwrap();
            assert_eq!(images.len(), 2);
            assert!(
                images
                    .iter()
                    .all(|image| image["data"] == data && image["mimeType"] == "image/png")
            );
        }
        settle_task(&state, &record, &trace);
        state.shutdown().unwrap();
    }

    #[test]
    fn execution_native_ack_survives_stale_cache_and_real_daemon_reopen_without_replay() {
        let (dir, state, trace) = fixture();
        let record = reserve(&state);
        let reply = execute(&state, &record).unwrap();
        assert!(matches!(
            reply.execution,
            WireWorkspaceExecutionState::AcceptedInProcess { .. }
        ));
        let original_service = state.service.clone();
        let receipt = state
            .owner
            .lock_or_recover()
            .registry()
            .workspace_native_ack(&record.original.client, &record.original.intent.operation)
            .unwrap()
            .unwrap();
        assert_eq!(
            receipt.request_id,
            match &reply.execution {
                WireWorkspaceExecutionState::AcceptedInProcess { request_id, .. } => request_id,
                _ => unreachable!(),
            }
            .as_str()
        );
        for cached in [
            WireWorkspaceExecutionState::Pending,
            unknown("lost recording receipt"),
            WireWorkspaceExecutionState::Refused {
                error: WireBackendError::new(WireErrorCode::Stopping, "stale pre-arm refusal"),
            },
        ] {
            state
                .provisioning_executions
                .lock_or_recover()
                .get_mut(&record.original.intent.operation)
                .unwrap()
                .state = cached;
            assert_eq!(inspect(&state, &record), reply);
            assert_eq!(execute(&state, &record).unwrap(), reply);
        }
        assert_eq!(trace.lock().unwrap().starts, 1);
        assert_eq!(trace.lock().unwrap().prompts, ["hello"]);
        assert!(state.provisioning_holds.lock_or_recover().is_empty());
        assert_eq!(
            state
                .provisioning_running
                .load(std::sync::atomic::Ordering::Acquire),
            0
        );
        settle_task(&state, &record, &trace);
        state.shutdown().unwrap();
        drop(state);

        let trace = Arc::new(Mutex::new(Trace::default()));
        let host = crate::backend::host::Host::open(
            octarium_host::StartupConfig {
                session_root_override: Some(dir.path().join("sessions")),
                metadata_path: dir.path().join("metadata.json"),
            },
            octarium_protocol::Epoch(2),
            dependencies(trace.clone()),
        )
        .unwrap();
        let (owner, info, capabilities) = host.into_parts();
        let service =
            octarium_api::identity::allocate_service_id(owner.backend_id().clone()).unwrap();
        assert_eq!(service.backend, original_service.backend);
        assert_ne!(service.epoch, original_service.epoch);
        let reopened = DaemonState::new(owner, info, capabilities, service);
        // No preflight/discovery, host acquisition or runtime is needed to read the
        // historical response. Its old epoch is not a new execution lease.
        assert_eq!(inspect(&reopened, &record), reply);
        assert_eq!(execute(&reopened, &record).unwrap(), reply);
        assert_eq!(trace.lock().unwrap().starts, 0);
        assert!(trace.lock().unwrap().prompts.is_empty());
        assert!(reopened.workspaces.lock_or_recover().is_empty());
        assert!(
            reopened
                .provisioning_executions
                .lock_or_recover()
                .is_empty()
        );
        assert!(reopened.provisioning_holds.lock_or_recover().is_empty());
        assert_eq!(
            reopened
                .owner
                .lock_or_recover()
                .registry()
                .workspace_native_ack(&record.original.client, &record.original.intent.operation,)
                .unwrap(),
            Some(receipt)
        );
        reopened.shutdown().unwrap();
    }

    #[test]
    fn execution_shutdown_preserves_unknown_original_and_its_internal_interest() {
        let (_dir, state, trace) = fixture();
        let record = reserve(&state);
        trace.lock().unwrap().hold_prompt = true;
        std::thread::scope(|scope| {
            let execution = scope.spawn(|| execute(&state, &record).unwrap());
            wait(|| !trace.lock().unwrap().held.is_empty());
            state.begin_shutdown();
            let reply = execution.join().unwrap();
            reply.validate().unwrap();
            assert!(matches!(
                reply.execution,
                WireWorkspaceExecutionState::Unknown { .. }
            ));
            assert_eq!(inspect(&state, &record), reply);
            assert!(
                state
                    .provisioning_holds
                    .lock_or_recover()
                    .contains(&record.destination.workspace)
            );
            let mut native = trace.lock().unwrap();
            let ack = native.held.pop_front().unwrap();
            native.events.push_back(ack);
            drop(native);
        });
        // Late ACK belongs to the service tombstone, not a replacement execution.
        settle_task(&state, &record, &trace);
        assert!(matches!(
            inspect(&state, &record).execution,
            WireWorkspaceExecutionState::Unknown { .. }
        ));
        assert_eq!(trace.lock().unwrap().prompts.len(), 1);
        state.shutdown().unwrap();
    }

    #[test]
    fn first_send_launches_once_in_the_managed_checkout() {
        let (_dir, state, trace) = fixture();
        let project = reservation::project(&state);
        let git = |args: &[&str]| reservation::fixture_git(&project, args);
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "base"]);
        let record = reserve_at(&state, "hello", vec![], Some(git(&["rev-parse", "HEAD"])));
        let checkout = state
            .registry_snapshot()
            .unwrap()
            .to_api()
            .unwrap()
            .workspaces
            .into_iter()
            .find(|w| w.id == record.original.workspace)
            .unwrap()
            .checkout
            .unwrap();
        let reply = execute(&state, &record).unwrap();
        assert!(
            matches!(
                reply.execution,
                WireWorkspaceExecutionState::AcceptedInProcess { .. }
            ),
            "{reply:?}"
        );
        assert_eq!(execute(&state, &record).unwrap(), reply);
        assert_eq!(inspect(&state, &record), reply);
        {
            let trace = trace.lock().unwrap();
            assert_eq!(trace.starts, 1);
            assert_eq!(trace.prompts, ["hello"]);
            assert_eq!(
                trace.launched_in.as_ref().unwrap().canonicalize().unwrap(),
                checkout.canonicalize().unwrap()
            );
        }
        settle_task(&state, &record, &trace);
        state.shutdown().unwrap();
    }

    #[test]
    fn settled_executions_evict_safely_past_capacity_and_preserve_durable_ack() {
        let (_dir, state, trace) = fixture();
        let reserve_named = |tag: &str| {
            let mut request = reservation::request(
                &state,
                reservation::project(&state),
                &format!("evict-ws-{tag}"),
                &format!("evict-s-{tag}"),
            );
            request.intent.target.agent =
                octarium_api::workspace::drafts::WorkspaceDraftAgent::Session {
                    agent: "pi".into(),
                };
            request.intent.target.settings.model =
                Some(octarium_api::workspace::drafts::WorkspaceDraftModel {
                    provider: "isolated".into(),
                    id: "model".into(),
                });
            request.intent.target.settings.thinking = Some("off".into());
            request.intent.payload.text = tag.into();
            request.intent.payload.attachments.clear();
            state.reserve_workspace(request).unwrap()
        };
        let first_record = reserve_named("first");
        let first_reply = execute(&state, &first_record).unwrap();
        assert!(matches!(
            first_reply.execution,
            WireWorkspaceExecutionState::AcceptedInProcess { .. }
        ));
        settle_task(&state, &first_record, &trace);

        {
            let mut executions = state.provisioning_executions.lock_or_recover();
            for _ in 0..(CAPACITY - 1) {
                executions.insert(
                    WorkspaceProvisioningId::generate().unwrap(),
                    Execution {
                        original: Box::new(first_record.clone()),
                        state: WireWorkspaceExecutionState::Pending,
                        settled_seq: None,
                    },
                );
            }
            assert_eq!(executions.len(), CAPACITY);
        }

        let first = Running::acquire(&state).unwrap();
        let second = Running::acquire(&state).unwrap();

        let refused_0 = reserve_named("refused-0");
        let reply_0 = execute(&state, &refused_0).unwrap();
        assert!(matches!(
            reply_0.execution,
            WireWorkspaceExecutionState::Refused { .. }
        ));
        {
            let executions = state.provisioning_executions.lock_or_recover();
            assert_eq!(executions.len(), CAPACITY);
            assert!(
                !executions.contains_key(&first_record.original.intent.operation),
                "AcceptedInProcess entry should have been evicted while Pending entries remain"
            );
        }

        let refused_1 = reserve_named("refused-1");
        let reply_1 = execute(&state, &refused_1).unwrap();
        assert!(matches!(
            reply_1.execution,
            WireWorkspaceExecutionState::Refused { .. }
        ));
        {
            let mut executions = state.provisioning_executions.lock_or_recover();
            assert_eq!(executions.len(), CAPACITY);
            assert!(!executions.contains_key(&refused_0.original.intent.operation));
            let entry = executions
                .get_mut(&refused_1.original.intent.operation)
                .unwrap();
            entry.state = WireWorkspaceExecutionState::Pending;
            entry.settled_seq = None;
        }

        let blocked = reserve_named("blocked-2");
        assert_eq!(
            execute(&state, &blocked).unwrap_err().code,
            WireErrorCode::Backpressure
        );

        state.provisioning_executions.lock_or_recover().clear();
        drop((first, second));
        // Evicting the in-memory AcceptedInProcess entry still reconstructs it from disk.
        assert_eq!(inspect(&state, &first_record), first_reply);
        state.shutdown().unwrap();
    }
}
