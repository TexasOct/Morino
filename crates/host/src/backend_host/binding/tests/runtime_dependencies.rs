use std::{
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

use octarium_agent_protocol::RecordedSelection;
use octarium_api::{
    Command, CommandResult, ErrorCode, Query, QueryResult, RequestPoll, WorkspaceKey,
};

use super::{super::*, prepare_approved_until};
use crate::RuntimeDependencies;
use crate::domain::SessionId;
use crate::domain::workspace::ProjectId;
use crate::domain::workspace::ProjectMetadata;
use crate::domain::workspace::WorkspaceDefinition;
use crate::domain::workspace::WorkspaceId;
use crate::persistence::DraftStore;
use crate::persistence::UiMetadataStore;
use crate::persistence::UiStateV3;
use crate::persistence::paths_for_metadata_store;
use crate::pi::process::RuntimeEvent;
use crate::pi::process::RuntimeEventKind;
use crate::pi::protocol::ExtensionUiResponse;
use crate::pi::protocol::ExtensionUiResponsePayload;
use crate::runtime::EventReadyWake;
use crate::runtime::RuntimeCommandError;
use crate::runtime::RuntimeStatus;
use crate::runtime::RuntimeStopOutcome;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

#[derive(Default)]
struct Trace {
    starts: Vec<(usize, SessionId, PathBuf, PathBuf)>,
    stops: Vec<(usize, SessionId, Duration)>,
    polls: Vec<usize>,
    readers: Vec<PathBuf>,
}

struct Runtime {
    index: usize,
    trace: Arc<Mutex<Trace>>,
    running: std::collections::HashSet<SessionId>,
}

impl RuntimeAdapter for Runtime {
    fn status(&self, id: &SessionId) -> RuntimeStatus {
        if self.running.contains(id) {
            RuntimeStatus::Running { generation: 41 }
        } else {
            RuntimeStatus::NotRunning
        }
    }
    fn start(
        &mut self,
        request: octarium_agent_protocol::AgentLaunchRequest,
    ) -> Result<octarium_agent_protocol::AgentStartResult, octarium_agent_protocol::AgentStartError>
    {
        let native = crate::test_support::native_identity(&request);
        let id = request.session;
        let workspace = request.workspace.as_path();
        let root = request
            .storage_root
            .as_deref()
            .expect("fixture storage authority");
        let file = request
            .resume
            .as_ref()
            .and_then(octarium_agent_protocol::NativeSessionRef::as_file);
        assert!(file.is_none());
        self.trace.lock().unwrap().starts.push((
            self.index,
            id.clone(),
            workspace.to_path_buf(),
            root.to_path_buf(),
        ));
        self.running.insert(id);
        Ok(octarium_agent_protocol::AgentStartResult::new(41, native))
    }
    fn send(
        &mut self,
        _: &SessionId,
        _: octarium_agent_protocol::SessionIntent,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        Ok(octarium_agent_protocol::Receipt::new("supplied-receipt"))
    }
    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: octarium_agent_protocol::ExtensionReply,
    ) -> Result<(), RuntimeCommandError> {
        Ok(())
    }
    fn stop(&mut self, id: &SessionId, timeout: Duration) -> RuntimeStopOutcome {
        self.trace
            .lock()
            .unwrap()
            .stops
            .push((self.index, id.clone(), timeout));
        assert!(self.running.remove(id));
        RuntimeStopOutcome::Stopped {
            session_id: id.clone(),
            generation: 41,
            code: Some(0),
        }
    }
    fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
        let events: Vec<crate::pi::process::RuntimeEvent> = {
            self.trace.lock().unwrap().polls.push(self.index);
            Vec::new()
        };
        events.into_iter().map(Into::into).collect()
    }
}

fn policy(trace: &Arc<Mutex<Trace>>, count: &Arc<AtomicUsize>) -> RuntimeDependencies {
    let runtime_trace = Arc::clone(trace);
    let count = Arc::clone(count);
    let reader_trace = Arc::clone(trace);
    RuntimeDependencies::new(
        move || {
            Box::new(Runtime {
                index: count.fetch_add(1, Ordering::SeqCst),
                trace: Arc::clone(&runtime_trace),
                running: Default::default(),
            })
        },
        Arc::new(move |root| {
            reader_trace
                .lock()
                .unwrap()
                .readers
                .push(root.to_path_buf());
            serde_json::from_value(serde_json::json!({
                "models":[{"provider":"isolated","id":"model","name":"Injected","reasoning":false}],
                "capabilities":[],
                "default":{"model":{"provider":"isolated","modelId":"model"},"thinking":"off"}
            }))
            .map_err(|error| error.to_string())
        }),
    )
}

struct Fixture {
    _directory: tempfile::TempDir,
    store: UiMetadataStore,
    drafts: DraftStore,
    roots: [PathBuf; 2],
    keys: [WorkspaceKey; 2],
    rollback: Vec<u8>,
}

fn fixture() -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    let roots = [
        directory.path().join("project-a"),
        directory.path().join("project-b"),
    ];
    let mut state = UiStateV3::default();
    let mut ids = Vec::new();
    for (index, root) in roots.iter().enumerate() {
        std::fs::create_dir(root).unwrap();
        let project = ProjectId::from_persisted_path(&root.canonicalize().unwrap()).unwrap();
        let id = WorkspaceId::parse(format!("injected-{index}")).unwrap();
        state.project_order.push(project.clone());
        state.projects.insert(
            project.clone(),
            ProjectMetadata {
                id: project.clone(),
                display_name: format!("Project {index}"),
                description: None,
            },
        );
        state.workspace_order.push(id.clone());
        state.workspaces.insert(
            id.clone(),
            WorkspaceDefinition {
                id: id.clone(),
                project_id: project,
                checkout: None,
                name: format!("Workspace {index}"),
                session_ids: vec![],
            },
        );
        state.snapshots.insert(
            id.clone(),
            crate::workspaces::dock::WorkspaceSnapshot::for_workspace(
                id.clone(),
                &root.canonicalize().unwrap(),
            ),
        );
        ids.push(id);
    }
    let store = UiMetadataStore::new(directory.path().join("metadata.json"));
    store.save(&state).unwrap();
    let rollback = std::fs::read(store.path()).unwrap();
    let drafts = DraftStore::for_metadata_path(store.path());
    let adopted = activate(&paths_for_metadata_store(&store), &store, &drafts).unwrap();
    let keys = std::array::from_fn(|index| WorkspaceKey {
        backend: adopted.backend_id.clone(),
        workspace: ids[index].clone(),
    });
    Fixture {
        _directory: directory,
        store,
        drafts,
        roots: roots.map(|root| root.canonicalize().unwrap()),
        keys,
        rollback,
    }
}

fn observe(
    host: &mut LocalBackendHost,
    token: &HostTransition,
    done: impl Fn(&HostRebindPoll) -> bool,
) -> HostRebindPoll {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let value = host.poll_rebind(token).unwrap();
        if done(&value) {
            return value;
        }
        assert!(Instant::now() < deadline, "transition stalled: {value:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Admission is refusable while the owner thread holds its lifecycle gate; a
/// `Busy` with no request handle is retryable, exactly as the daemon dispatch
/// treats it.
fn admit<T>(mut attempt: impl FnMut() -> Result<T, octarium_api::BackendError>) -> T {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match attempt() {
            Ok(value) => return value,
            Err(error)
                if error.code == octarium_api::ErrorCode::Busy && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(error) => panic!("admission failed: {error}"),
        }
    }
}

fn attach(host: &LocalBackendHost) -> octarium_api::SessionKey {
    let handle = host.handle().unwrap();
    let created = admit(|| {
        handle.command(Command::CreateSession {
            workspace: host.workspace().unwrap().clone(),
        })
    });
    let RequestPoll::Ready(Ok(CommandResult::SessionCreated(key))) =
        created.wait_timeout(Duration::from_secs(2)).unwrap()
    else {
        panic!("create did not complete")
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let query = admit(|| {
            handle.query(Query::Settings {
                session: key.clone(),
            })
        });
        let RequestPoll::Ready(Ok(QueryResult::Settings(settings))) =
            query.wait_timeout(Duration::from_secs(2)).unwrap()
        else {
            panic!("settings query did not complete")
        };
        if settings.catalog_loaded {
            assert_eq!(settings.models[0].name, "Injected");
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(matches!(
        handle
            .command(Command::Prompt {
                session: key.clone(),
                text: "isolated prompt".into(),
                mode: octarium_api::commands::PromptMode::Prompt
            })
            .unwrap()
            .wait_timeout(Duration::from_secs(2))
            .unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));
    key
}

fn release_scoped_runtime(host: &LocalBackendHost, session: octarium_api::SessionKey) {
    let handle = host.handle().unwrap();
    let lease = octarium_api::identity::RuntimeLease {
        service: handle.identity(),
        session,
        generation: 41,
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    let request = loop {
        match handle.command(Command::ReleaseSession {
            lease: lease.clone(),
        }) {
            Ok(request) => break request,
            Err(error)
                if error.code == ErrorCode::Busy && error.detail == "backend admission is busy" =>
            {
                assert!(Instant::now() < deadline, "release admission stalled");
                std::thread::yield_now();
            }
            Err(error) => panic!("release admission failed: {error}"),
        }
    };
    assert!(matches!(
        request
            .wait_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Released { .. }))
    ));
}

#[test]
fn production_initial_candidate_and_rebound_keep_policy_roots_identities_and_release() {
    for explicit in [false, true] {
        let f = fixture();
        let trace = Arc::new(Mutex::new(Trace::default()));
        let count = Arc::new(AtomicUsize::new(0));
        let raw = explicit.then(|| f._directory.path().join("raw-policy/../sessions"));
        let mut host = LocalBackendHost::open_with_runtime_dependencies(
            &f.store,
            &f.drafts,
            Some(f.keys[0].clone()),
            raw.clone(),
            policy(&trace, &count),
        )
        .unwrap();
        assert!(host.factory.is_none());
        let source = host.binding();
        let initial = host.service_id().unwrap();
        assert_eq!(host.handle().unwrap().identity(), initial);
        let first = attach(&host);
        let mut attempts = 0;
        // A refused approval is terminal for its original token. The shared
        // fixture cancels that preparation before requesting a fresh one.
        let token = prepare_approved_until(
            &mut host,
            Some(f.keys[1].clone()),
            Instant::now() + Duration::from_secs(3),
            &mut attempts,
        );
        assert_eq!(host.binding(), source);
        assert_eq!(count.load(Ordering::SeqCst), 1 + attempts);
        let candidate = host
            .transition
            .as_ref()
            .unwrap()
            .candidate
            .as_ref()
            .unwrap();
        assert!(candidate.factory.is_none());
        let next = candidate.service_id().unwrap();
        assert_ne!(initial, next);
        assert_eq!(next.backend, initial.backend);
        assert_eq!(candidate.session_root_override, raw);
        host.commit_rebind(&token, Duration::from_secs(2)).unwrap();
        assert!(matches!(
            observe(&mut host, &token, |value| matches!(
                value,
                HostRebindPoll::Rebound(_) | HostRebindPoll::Failed { .. }
            )),
            HostRebindPoll::Rebound(_)
        ));
        assert_eq!(host.service_id(), Some(next));
        assert_eq!(host.workspace(), Some(&f.keys[1]));
        let state = host.transition.as_ref().unwrap();
        assert_eq!(state.original_commands.len(), 3);
        assert!(
            state
                .original_commands
                .iter()
                .all(|request| matches!(request.try_poll().unwrap(), RequestPoll::Ready(Ok(_))))
        );
        assert_eq!(state.progress.as_ref().unwrap().released[0].session, first);
        assert!(state.validation.is_none());
        let rebound_session = attach(&host);
        release_scoped_runtime(&host, rebound_session);
        host.shutdown(Duration::from_secs(2)).unwrap();
        assert!(host.worker.is_none());
        let trace = trace.lock().unwrap();
        assert_eq!(trace.starts.len(), 2);
        for (index, (runtime, _, workspace, root)) in trace.starts.iter().enumerate() {
            assert_eq!(workspace, &f.roots[index]);
            assert_eq!(
                root,
                &raw.clone().unwrap_or_else(|| RuntimeDependencies::default()
                    .storage_root(&f.roots[index])
                    .unwrap())
            );
            assert!(trace.polls.contains(runtime));
        }
        assert_eq!(trace.readers, f.roots);
        assert_eq!(trace.stops.len(), 2);
        assert_eq!(std::fs::read(f.store.path()).unwrap(), f.rollback);
    }
}

#[test]
fn none_and_invalid_targets_invoke_neither_boundary_and_defaults_are_lazy() {
    let f = fixture();
    let defaults = RuntimeDependencies::default();
    let _clone = defaults.clone();
    let trace = Arc::new(Mutex::new(Trace::default()));
    let count = Arc::new(AtomicUsize::new(0));
    let raw = Some(PathBuf::from("unresolved/../raw"));
    let mut host = LocalBackendHost::open_with_runtime_dependencies(
        &f.store,
        &f.drafts,
        None,
        raw.clone(),
        policy(&trace, &count),
    )
    .unwrap();
    assert_eq!(host.session_root_override, raw);
    assert!(host.handle().is_none());
    assert!(host.service_id().is_none());
    let foreign = WorkspaceKey {
        backend: octarium_api::BackendId::parse("foreign").unwrap(),
        workspace: f.keys[0].workspace.clone(),
    };
    assert!(host.prepare_rebind(&host.binding(), Some(foreign)).is_err());
    let missing = WorkspaceKey {
        backend: f.keys[0].backend.clone(),
        workspace: WorkspaceId::parse("missing").unwrap(),
    };
    assert!(host.prepare_rebind(&host.binding(), Some(missing)).is_err());
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(trace.lock().unwrap().readers.is_empty());
    host.shutdown(Duration::from_secs(2)).unwrap();
    assert_eq!(std::fs::read(f.store.path()).unwrap(), f.rollback);
}

#[test]
fn production_recovery_uses_fresh_adapter_after_actual_failed_candidate_join() {
    let f = fixture();
    let trace = Arc::new(Mutex::new(Trace::default()));
    let count = Arc::new(AtomicUsize::new(0));
    let raw = Some(f._directory.path().join("retained-policy"));
    let mut host = LocalBackendHost::open_with_runtime_dependencies(
        &f.store,
        &f.drafts,
        Some(f.keys[0].clone()),
        raw.clone(),
        policy(&trace, &count),
    )
    .unwrap();
    attach(&host);
    let initial = host.service_id().unwrap();
    let mut attempts = 0;
    let token = prepare_approved_until(
        &mut host,
        Some(f.keys[1].clone()),
        Instant::now() + Duration::from_secs(3),
        &mut attempts,
    );
    assert_eq!(count.load(Ordering::SeqCst), 1 + attempts);
    let candidate_id = host
        .transition
        .as_ref()
        .unwrap()
        .candidate
        .as_ref()
        .unwrap()
        .service_id()
        .unwrap();
    host.commit_rebind(&token, Duration::from_secs(2)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        host.poll_rebind(&token).unwrap();
        if host.transition.as_ref().unwrap().phase == HostRebindPhase::Retiring {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    std::fs::remove_dir(&f.roots[1]).unwrap();
    let failed = observe(&mut host, &token, |value| {
        matches!(value, HostRebindPoll::Failed { .. })
    });
    assert!(matches!(
        failed,
        HostRebindPoll::Failed {
            phase: HostRebindPhase::Publishing,
            ..
        }
    ));
    let release_ids: Vec<_> = host
        .transition
        .as_ref()
        .unwrap()
        .original_commands
        .iter()
        .map(|request| request.id().clone())
        .collect();
    while host
        .transition
        .as_ref()
        .unwrap()
        .candidate
        .as_ref()
        .unwrap()
        .worker
        .is_some()
    {
        assert_eq!(
            format!("{:?}", host.poll_rebind(&token).unwrap()),
            format!("{failed:?}")
        );
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(host.worker.is_none());
    std::fs::create_dir(&f.roots[1]).unwrap();
    let recovery = host
        .recover_rebind(&token, Some(f.keys[1].clone()), Duration::from_secs(2))
        .unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 2 + attempts);
    let candidate = host
        .transition
        .as_ref()
        .unwrap()
        .candidate
        .as_ref()
        .unwrap();
    let recovered = candidate.service_id().unwrap();
    assert_ne!(recovered, candidate_id);
    assert_ne!(recovered, initial);
    assert_eq!(candidate.session_root_override, raw);
    assert!(candidate.factory.is_none());
    assert!(matches!(
        observe(&mut host, &recovery, |value| matches!(
            value,
            HostRebindPoll::Rebound(_) | HostRebindPoll::Failed { .. }
        )),
        HostRebindPoll::Rebound(_)
    ));
    assert_eq!(host.service_id(), Some(recovered));
    assert_eq!(
        host.transition
            .as_ref()
            .unwrap()
            .original_commands
            .iter()
            .map(|request| request.id().clone())
            .collect::<Vec<_>>(),
        release_ids
    );
    assert_eq!(
        format!("{:?}", host.poll_rebind(&token).unwrap()),
        format!("{failed:?}")
    );
    let recovered_session = attach(&host);
    release_scoped_runtime(&host, recovered_session);
    host.shutdown(Duration::from_secs(2)).unwrap();
    assert_eq!(
        trace
            .lock()
            .unwrap()
            .starts
            .iter()
            .map(|row| row.0)
            .collect::<Vec<_>>(),
        [0, 1 + attempts]
    );
    assert_eq!(trace.lock().unwrap().stops.len(), 2);
    assert_eq!(std::fs::read(f.store.path()).unwrap(), f.rollback);
}

#[test]
fn boxed_delegate_preserves_every_payload_wake_receipt_and_error_category() {
    #[derive(Default)]
    struct DelegateTrace {
        calls: Vec<String>,
        error: Option<RuntimeCommandError>,
        observation: Option<octarium_agent_protocol::AgentObservation>,
    }
    struct Delegate(Arc<Mutex<DelegateTrace>>);
    impl RuntimeAdapter for Delegate {
        fn set_event_ready_wake(&mut self, wake: Option<EventReadyWake>) {
            self.0
                .lock()
                .unwrap()
                .calls
                .push(format!("wake:{}", wake.is_some()));
            if let Some(wake) = wake {
                wake();
            }
        }
        fn status(&self, id: &SessionId) -> RuntimeStatus {
            self.0
                .lock()
                .unwrap()
                .calls
                .push(format!("status:{}", id.0));
            RuntimeStatus::Stopping { generation: 73 }
        }
        fn start(
            &mut self,
            request: octarium_agent_protocol::AgentLaunchRequest,
        ) -> Result<
            octarium_agent_protocol::AgentStartResult,
            octarium_agent_protocol::AgentStartError,
        > {
            let native = crate::test_support::native_identity(&request);
            let id = request.session;
            let workspace = request.workspace.as_path();
            let root = request
                .storage_root
                .as_deref()
                .expect("fixture storage authority");
            let file = request
                .resume
                .as_ref()
                .and_then(octarium_agent_protocol::NativeSessionRef::as_file);
            let selection = &request.selection;
            self.0.lock().unwrap().calls.push(format!(
                "start:{id}:{workspace:?}:{root:?}:{file:?}:{selection:?}"
            ));
            Ok(octarium_agent_protocol::AgentStartResult::new(73, native))
        }
        fn send(
            &mut self,
            id: &SessionId,
            command: octarium_agent_protocol::SessionIntent,
        ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
            let command = crate::pi::agent::commands::encode_intent(command)?;

            let mut trace = self.0.lock().unwrap();
            trace.calls.push(format!("command:{id}:{command}"));
            trace.error.clone().map_or_else(
                || Ok(octarium_agent_protocol::Receipt::new("original-receipt")),
                Err,
            )
        }
        fn extension_response_typed(
            &mut self,
            id: &SessionId,
            response: octarium_agent_protocol::ExtensionReply,
        ) -> Result<(), RuntimeCommandError> {
            let response: crate::pi::protocol::ExtensionUiResponse = response.into();

            let mut trace = self.0.lock().unwrap();
            trace.calls.push(format!("extension:{id}:{response:?}"));
            trace.error.clone().map_or(Ok(()), Err)
        }
        fn stop(&mut self, id: &SessionId, timeout: Duration) -> RuntimeStopOutcome {
            self.0
                .lock()
                .unwrap()
                .calls
                .push(format!("stop:{id}:{timeout:?}"));
            RuntimeStopOutcome::Forced {
                session_id: id.clone(),
                generation: 73,
                code: Some(9),
            }
        }
        fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
            let events: Vec<crate::pi::process::RuntimeEvent> = {
                self.0.lock().unwrap().calls.push("poll".into());
                let observation = octarium_agent_protocol::AgentObservation::synthetic();
                self.0.lock().unwrap().observation = Some(observation.clone());
                vec![RuntimeEvent {
                    observation,
                    session_id: SessionId("delegate".into()),
                    generation: 73,
                    kind: RuntimeEventKind::Stderr("verbatim".into()),
                }]
            };
            events.into_iter().map(Into::into).collect()
        }
    }
    let trace = Arc::new(Mutex::new(DelegateTrace::default()));
    let factory_trace = Arc::clone(&trace);
    let dependencies = RuntimeDependencies::new(
        move || Box::new(Delegate(Arc::clone(&factory_trace))),
        Arc::new(|_| panic!("delegate control must not read settings")),
    );
    let mut adapter = dependencies.runtime();
    let wakes = Arc::new(AtomicUsize::new(0));
    let invoked = Arc::clone(&wakes);
    adapter.set_event_ready_wake(Some(Arc::new(move || {
        invoked.fetch_add(1, Ordering::SeqCst);
    })));
    adapter.set_event_ready_wake(None);
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    let id = SessionId("delegate".into());
    assert_eq!(
        adapter.status(&id),
        RuntimeStatus::Stopping { generation: 73 }
    );
    let selection = RecordedSelection {
        thinking: Some(octarium_agent_protocol::ThinkingLevel::High),
        has_messages: true,
        ..Default::default()
    };
    assert_eq!(
        adapter
            .start(octarium_agent_protocol::AgentLaunchRequest {
                fresh_membership_epoch: None,
                session: id.clone(),
                workspace: Path::new("workspace").to_path_buf(),
                storage_root: Some(Path::new("raw/../root").to_path_buf()),
                resume: Some(octarium_agent_protocol::NativeSessionRef::file(Path::new(
                    "file"
                ))),
                selection: selection.clone(),
            })
            .unwrap()
            .generation,
        73
    );
    let command = serde_json::json!({"type":"bash","command":"echo controlled"});
    assert_eq!(
        adapter
            .send(
                &id,
                crate::pi::agent::commands::intent_from_command(command.clone()).unwrap()
            )
            .map(|receipt| receipt.0)
            .unwrap(),
        "original-receipt"
    );
    let response = ExtensionUiResponse::new(
        "original-extension",
        ExtensionUiResponsePayload::Confirm { confirmed: false },
    );
    adapter
        .extension_response_typed(&id, response.clone().into())
        .unwrap();
    for error in [
        RuntimeCommandError::NotRunning {
            session_id: id.clone(),
        },
        RuntimeCommandError::Stopping {
            session_id: id.clone(),
        },
        RuntimeCommandError::Backpressure {
            session_id: id.clone(),
            capacity: 17,
        },
        RuntimeCommandError::Disconnected {
            session_id: id.clone(),
        },
        RuntimeCommandError::InvalidCommand,
    ] {
        trace.lock().unwrap().error = Some(error.clone());
        assert_eq!(
            adapter
                .send(
                    &id,
                    crate::pi::agent::commands::intent_from_command(command.clone()).unwrap()
                )
                .map(|receipt| receipt.0),
            Err(error.clone())
        );
        assert_eq!(
            adapter.extension_response_typed(&id, response.clone().into()),
            Err(error)
        );
    }
    assert_eq!(
        adapter.stop(&id, Duration::from_millis(321)),
        RuntimeStopOutcome::Forced {
            session_id: id.clone(),
            generation: 73,
            code: Some(9)
        }
    );
    assert_eq!(
        adapter.poll(),
        [RuntimeEvent {
            observation: trace.lock().unwrap().observation.clone().unwrap(),
            session_id: id.clone(),
            generation: 73,
            kind: RuntimeEventKind::Stderr("verbatim".into())
        }
        .into()]
    );
    let calls = &trace.lock().unwrap().calls;
    assert_eq!(&calls[..3], ["wake:true", "wake:false", "status:delegate"]);
    assert_eq!(
        calls[3],
        format!(
            "start:{id}:{:?}:{:?}:{:?}:{selection:?}",
            Path::new("workspace"),
            Path::new("raw/../root"),
            Some(Path::new("file"))
        )
    );
    assert_eq!(calls[4], format!("command:{id}:{command}"));
    assert_eq!(calls[5], format!("extension:{id}:{response:?}"));
    assert_eq!(calls.len(), 18);
    assert_eq!(&calls[16..], ["stop:delegate:321ms", "poll"]);
}
