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
    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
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
        if let octarium_api::RequestPoll::Ready(Ok(octarium_api::QueryResult::Session(snapshot))) =
            query.try_poll().unwrap()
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
    const { assert!(MAX_RUNNING < crate::ipc::control::BUSINESS_THREADS) };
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
    match crate::ipc::dispatch::answer(&state, 99, &request(serde_json::to_value(stale).unwrap())) {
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
    let service = octarium_api::identity::allocate_service_id(owner.backend_id().clone()).unwrap();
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
    assert!(
        state.capabilities.features.iter().any(|feature| feature
            == octarium_wire::workspace::provisioning::FEATURE_WORKSPACE_EXECUTION)
    );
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
    let service = octarium_api::identity::allocate_service_id(owner.backend_id().clone()).unwrap();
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
            .workspace_native_ack(&record.original.client, &record.original.intent.operation)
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
