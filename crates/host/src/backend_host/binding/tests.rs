use tempfile::TempDir;

use super::*;
use crate::{
    domain::workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId},
    persistence::{DraftStore, UiMetadataStore, UiStateV3},
};

mod candidate_admission;
mod commit_admission;
mod controlled_runtime;
mod host_switching;
mod recovery;
mod release_retirement;
mod runtime_dependencies;
mod validation_lifecycle;

fn actual_busy_candidate_refusal(f: &mut Fixture) -> HostError {
    let source = f.host.binding();
    let backend = f.host.backend.take().unwrap();
    let mut refusal = None;
    let admission = backend.test_with_admission_held(|same_owner| {
        f.host.backend = Some(same_owner);
        assert_eq!(f.host.binding(), source);
        refusal = Some(
            f.host
                .prepare_rebind(&source, Some(f.b.clone()))
                .unwrap_err(),
        );
    });
    if admission.is_err() {
        f.host.backend = Some(backend);
    }
    admission.unwrap();
    let refusal = refusal.unwrap();
    assert!(refusal.to_string().contains("Busy"), "{refusal}");
    refusal
}
fn join_owned_candidate_cleanup(host: &mut LocalBackendHost) -> Result<(), HostError> {
    let observation_deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let result = host.poll_candidate_cleanup();
        if host
            .candidate_cleanup
            .as_ref()
            .is_none_or(|candidate| candidate.worker.is_none())
        {
            return result.map(|_| ());
        }
        assert!(
            Instant::now() < observation_deadline,
            "owned candidate did not physically finish: {result:?}"
        );
        thread::sleep(Duration::from_millis(2));
    }
}
fn actual_retirement_phase(f: &mut Fixture, timeout: Duration) -> HostTransition {
    let token = prepare_approved(&mut f.host, None);
    retry_host_busy(|| f.host.commit_rebind(&token, timeout));
    observe(&mut f.host, &token, |value| {
        matches!(value, HostRebindPoll::Retiring)
    });
    assert_eq!(
        f.host.transition.as_ref().unwrap().phase,
        HostRebindPhase::Retiring
    );
    assert!(f.host.transition.as_ref().unwrap().released);
    token
}

struct HeldValidation {
    release: Option<mpsc::Sender<()>>,
    entered: mpsc::Receiver<()>,
}
fn hold_actual_validation(f: &mut Fixture) -> HeldValidation {
    let (release, receive) = mpsc::channel::<()>();
    let receive = std::sync::Mutex::new(Some(receive));
    let (entered, observed) = mpsc::channel();
    f.host.validation_hook = Some(Arc::new(move || {
        entered.send(()).unwrap();
        let _ = receive.lock().unwrap().take().unwrap().recv();
    }));
    HeldValidation {
        release: Some(release),
        entered: observed,
    }
}
fn enter_actual_validation(f: &mut Fixture, token: &HostTransition, entered: &mpsc::Receiver<()>) {
    let deadline = Instant::now() + Duration::from_secs(1);
    while entered.try_recv().is_err() {
        let value = f.host.poll_rebind(token).unwrap();
        assert!(
            matches!(value, HostRebindPoll::Retiring),
            "unexpected publication observation {value:?}"
        );
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    assert!(f.host.worker.is_none());
    assert_eq!(
        f.host.transition.as_ref().unwrap().phase,
        HostRebindPhase::Publishing
    );
}
fn verify_sticky_validation_and_late_join(
    f: &mut Fixture,
    token: &HostTransition,
    unblock: impl FnOnce(),
) {
    let source = f.host.binding();
    let state = f.host.transition.as_ref().unwrap();
    let deadline = state.deadline.unwrap();
    let commit = state.command.as_ref().unwrap().clone();
    let progress = format!("{:?}", state.progress);
    let queries: Vec<_> = state
        .original_queries
        .iter()
        .map(|request| request.id().clone())
        .collect();
    assert!(matches!(
        commit.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    let first = f.host.poll_rebind(token).unwrap();
    assert!(
        matches!(
            first,
            HostRebindPoll::Failed {
                phase: HostRebindPhase::Publishing,
                ..
            }
        ),
        "{first:?}"
    );
    let failure = format!("{first:?}");
    let sequence = f.host.next_transition;
    for _ in 0..3 {
        assert_eq!(format!("{:?}", f.host.poll_rebind(token).unwrap()), failure);
        assert_eq!(f.host.binding(), source);
        let state = f.host.transition.as_ref().unwrap();
        assert_eq!(state.deadline, Some(deadline));
        assert!(!state.validation.as_ref().unwrap().worker.is_finished());
        assert_eq!(format!("{:?}", state.progress), progress);
        assert!(
            f.host
                .recover_rebind(token, None, Duration::from_secs(2))
                .is_err()
        );
        assert_eq!(f.host.next_transition, sequence);
    }
    let sticky = f
        .host
        .transition
        .as_ref()
        .unwrap()
        .validation_retirement_error
        .clone()
        .unwrap();
    assert!(
        f.host
            .transition
            .as_mut()
            .unwrap()
            .join_validation(deadline)
            .unwrap_err()
            .to_string()
            .contains(&sticky)
    );
    assert!(f.host.transition.as_ref().unwrap().validation.is_some());
    unblock();
    let join_deadline = Instant::now() + Duration::from_secs(1);
    while f.host.transition.as_ref().unwrap().validation.is_some() {
        assert_eq!(format!("{:?}", f.host.poll_rebind(token).unwrap()), failure);
        assert!(Instant::now() < join_deadline);
        thread::sleep(Duration::from_millis(2));
    }
    let state = f.host.transition.as_ref().unwrap();
    assert_eq!(state.validation_retirement_error.as_ref(), Some(&sticky));
    assert_eq!(state.deadline, Some(deadline));
    assert_eq!(state.command.as_ref().unwrap().id(), commit.id());
    assert_eq!(
        state
            .original_queries
            .iter()
            .map(|request| request.id().clone())
            .collect::<Vec<_>>(),
        queries
    );
    assert_eq!(format!("{:?}", state.progress), progress);
    assert_eq!(f.host.binding(), source);
    assert!(
        f.host
            .recover_rebind(token, None, Duration::from_secs(2))
            .is_err()
    );
    assert_eq!(f.host.next_transition, sequence);
    assert!(f.host.shutdown(Duration::from_secs(2)).is_err());
    assert!(f.host.worker.is_none());
}
/// One panicking-validation scenario. `false` means the rebind lost its runtime
/// ownership to transient contention before validation started; a fresh host is
/// retried instead of treating admission loss as a semantic result.
fn validation_panic_attempt() -> bool {
    let mut f = fixture(true);
    let (trace, release) = inject(&mut f);
    drop(release);
    attach(&mut f.host, &f.a, "panicking-validation");
    f.host.install_manual_clock();
    let source = f.host.binding();
    let token = actual_retirement_phase(&mut f, Duration::from_secs(2));
    f.host.validation_hook = Some(Arc::new(|| panic!("actual owned validation panic")));
    let first = observe(&mut f.host, &token, |value| {
        matches!(
            value,
            HostRebindPoll::Failed {
                phase: HostRebindPhase::Publishing,
                ..
            }
        ) || matches!(
            value,
            HostRebindPoll::Failed {
                phase: HostRebindPhase::Validating,
                detail,
                ..
            } if detail.contains("Busy: runtime ownership is contended")
        )
    });
    if !matches!(
        first,
        HostRebindPoll::Failed {
            phase: HostRebindPhase::Publishing,
            ..
        }
    ) {
        return false;
    }
    assert!(f.host.transition.as_ref().unwrap().validation.is_none());
    assert!(
        f.host
            .transition
            .as_ref()
            .unwrap()
            .validation_retirement_error
            .as_ref()
            .unwrap()
            .contains("worker panicked")
    );
    for _ in 0..3 {
        assert_eq!(
            format!("{:?}", f.host.poll_rebind(&token).unwrap()),
            format!("{first:?}")
        );
        assert!(
            f.host
                .recover_rebind(&token, None, Duration::from_secs(2))
                .is_err()
        );
        assert_eq!(f.host.binding(), source);
    }
    assert_eq!(trace.lock().unwrap().stops, 1);
    assert!(f.host.shutdown(Duration::from_secs(2)).is_err());
    true
}
struct ValidationResultSentGate {
    entered: mpsc::Sender<()>,
    receive: std::sync::Mutex<mpsc::Receiver<()>>,
}
impl Drop for ValidationResultSentGate {
    fn drop(&mut self) {
        let _ = self.entered.send(());
        let _ = self.receive.lock().unwrap().recv();
    }
}
struct HeldCandidate {
    trace: Arc<std::sync::Mutex<RuntimeTrace>>,
    finished_at: Arc<std::sync::Mutex<Option<Instant>>>,
}

struct HeldCandidates {
    calls: Arc<AtomicU64>,
    candidates: Arc<std::sync::Mutex<Vec<HeldCandidate>>>,
    release: Arc<std::sync::Mutex<Vec<mpsc::Sender<()>>>>,
}
impl HeldCandidates {
    fn unblock(&self) {
        self.release.lock().unwrap().clear();
    }
}
impl Drop for HeldCandidates {
    fn drop(&mut self) {
        self.unblock();
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline
            && self.candidates.lock().unwrap().iter().any(|candidate| {
                candidate.finished_at.lock().unwrap().is_none()
                    && !candidate.trace.lock().unwrap().panicked_poll
            })
        {
            thread::sleep(Duration::from_millis(2));
        }
    }
}
fn hold_actual_candidates(f: &mut Fixture) -> HeldCandidates {
    let controls = HeldCandidates {
        calls: Arc::new(AtomicU64::new(0)),
        candidates: Arc::new(std::sync::Mutex::new(Vec::new())),
        release: Arc::new(std::sync::Mutex::new(Vec::new())),
    };
    let calls = Arc::clone(&controls.calls);
    let candidates = Arc::clone(&controls.candidates);
    let release = Arc::clone(&controls.release);
    f.host.factory = Some(Arc::new(move |paths, adopted, workspace| {
        calls.fetch_add(1, Ordering::SeqCst);
        let trace = Arc::new(std::sync::Mutex::new(RuntimeTrace {
            hold_poll: true,
            ..Default::default()
        }));
        let (send, receive) = mpsc::channel();
        release.lock().unwrap().push(send);
        let candidate = LocalBackendHost::compose_with(
            paths,
            adopted,
            workspace,
            |service, root| {
                RuntimeService::with_runtime(
                    service,
                    ControlledRuntime {
                        trace: Arc::clone(&trace),
                        stop_gate: Arc::new(std::sync::Mutex::new(Some(receive))),
                    },
                    crate::sessions::service::WorkerSpawner::threaded(),
                    root.join("held-candidate-sessions"),
                )
            },
            Arc::new(|_| {
                Ok(octarium_agent_protocol::ModelCatalog {
                    models: vec![],
                    capabilities: vec![],
                    default: octarium_agent_protocol::ModelDefaults {
                        model: None,
                        thinking: None,
                    },
                })
            }),
        )?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while !trace.lock().unwrap().poll_started {
            assert!(
                Instant::now() < deadline,
                "actual candidate poll did not start"
            );
            thread::sleep(Duration::from_millis(2));
        }
        candidates.lock().unwrap().push(HeldCandidate {
            trace,
            finished_at: Arc::clone(&candidate.finished_at),
        });
        Ok(candidate)
    }));
    controls
}

/// One publication-deadline scenario. `false` means the rebind lost its runtime
/// ownership to transient contention before validation started; a fresh host is
/// retried instead of treating admission loss as a semantic result.
fn publication_deadline_attempt() -> bool {
    let mut f = fixture(true);
    let (trace, release) = inject(&mut f);
    drop(release);
    attach(&mut f.host, &f.a, "validation-deadline-source");
    let source = f.host.binding();
    let token = prepare_approved(&mut f.host, None);
    let (unblock, blocked) = mpsc::channel::<()>();
    let blocked = Arc::new(std::sync::Mutex::new(Some(blocked)));
    let (entered, observed) = mpsc::channel();
    let calls = Arc::new(AtomicU64::new(0));
    f.host.validation_hook = Some(Arc::new(move || {
        if calls.fetch_add(1, Ordering::SeqCst) == 1 {
            entered.send(()).unwrap();
            let _ = blocked.lock().unwrap().take().unwrap().recv();
        }
    }));
    f.host.install_manual_clock();
    retry_host_busy(|| f.host.commit_rebind(&token, Duration::from_millis(150)));
    let mut polls = 0;
    while observed.try_recv().is_err() {
        let value = f.host.poll_rebind(&token).unwrap();
        if matches!(
            &value,
            HostRebindPoll::Failed {
                phase: HostRebindPhase::Validating,
                detail,
                ..
            } if detail.contains("Busy: runtime ownership is contended")
        ) {
            return false;
        }
        assert!(
            !matches!(
                value,
                HostRebindPoll::Failed { .. }
                    | HostRebindPoll::Cancelled
                    | HostRebindPoll::Rebound(_)
            ),
            "{value:?}"
        );
        polls += 1;
        assert!(polls < 20_000, "publication validation did not enter");
        thread::sleep(Duration::from_millis(1));
    }
    let deadline = {
        let state = f.host.transition.as_ref().unwrap();
        assert_eq!(state.phase, HostRebindPhase::Publishing);
        assert!(state.released);
        assert!(f.host.worker.is_none());
        assert!(matches!(
            state.command.as_ref().unwrap().try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ));
        state.deadline.expect("retirement deadline")
    };
    assert_eq!(trace.lock().unwrap().stops, 1);
    let remaining = deadline.saturating_duration_since(f.host.clock_now());
    f.host.advance_clock(remaining + Duration::from_millis(1));
    let first = f.host.poll_rebind(&token).unwrap();
    assert!(
        matches!(
            first,
            HostRebindPoll::Failed {
                phase: HostRebindPhase::Publishing,
                ..
            }
        ),
        "unfinished validation stayed pending after original deadline: {first:?}"
    );
    assert_eq!(f.host.binding(), source);
    drop(unblock);
    true
}

struct Fixture {
    _dir: TempDir,
    metadata: UiMetadataStore,
    host: LocalBackendHost,
    a: WorkspaceKey,
    b: WorkspaceKey,
}
fn fixture(selected: bool) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let project = ProjectId::from_persisted_path(&root).unwrap();
    let mut state = UiStateV3::default();
    state.projects.insert(
        project.clone(),
        ProjectMetadata {
            id: project.clone(),
            display_name: "Project".into(),
            description: None,
        },
    );
    state.project_order.push(project.clone());
    for name in ["a", "b"] {
        let id = WorkspaceId::parse(name).unwrap();
        state.workspaces.insert(
            id.clone(),
            WorkspaceDefinition {
                id: id.clone(),
                project_id: project.clone(),
                checkout: None,
                name: name.into(),
                session_ids: vec![],
            },
        );
        state.snapshots.insert(
            id.clone(),
            crate::workspaces::dock::WorkspaceSnapshot::for_workspace(id.clone(), &root),
        );
        state.workspace_order.push(id);
    }
    let metadata = UiMetadataStore::new(dir.path().join("ui-metadata.json"));
    metadata.save(&state).unwrap();
    let drafts = DraftStore::for_metadata_path(metadata.path());
    let paths = paths_for_metadata_store(&metadata);
    let adopted = activate(&paths, &metadata, &drafts).unwrap();
    let a = WorkspaceKey {
        backend: adopted.backend_id.clone(),
        workspace: WorkspaceId::parse("a").unwrap(),
    };
    let b = WorkspaceKey {
        backend: adopted.backend_id.clone(),
        workspace: WorkspaceId::parse("b").unwrap(),
    };
    let host = LocalBackendHost::open(
        &metadata,
        &drafts,
        selected.then(|| a.clone()),
        crate::RuntimeDependencies::default(),
    )
    .unwrap();
    Fixture {
        _dir: dir,
        metadata,
        host,
        a,
        b,
    }
}
fn observe(
    host: &mut LocalBackendHost,
    token: &HostTransition,
    until: impl Fn(&HostRebindPoll) -> bool,
) -> HostRebindPoll {
    let deadline = host.clock_now() + Duration::from_secs(3);
    observe_until(host, token, deadline, until)
}
fn observe_until(
    host: &mut LocalBackendHost,
    token: &HostTransition,
    deadline: Instant,
    until: impl Fn(&HostRebindPoll) -> bool,
) -> HostRebindPoll {
    for _ in 0..20_000 {
        let value = host.poll_rebind(token).unwrap();
        if until(&value) {
            return value;
        }
        assert!(
            !matches!(value, HostRebindPoll::Failed { .. }),
            "unexpected failure {value:?}"
        );
        assert!(
            host.clock_now() < deadline,
            "transition timed out {value:?}"
        );
        thread::sleep(Duration::from_millis(2));
    }
    panic!("transition did not settle before the poll budget");
}
fn switch(host: &mut LocalBackendHost, target: Option<WorkspaceKey>) -> HostTransition {
    let token = prepare_approved(host, target);
    host.commit_rebind(&token, Duration::from_secs(2)).unwrap();
    observe(host, &token, |p| matches!(p, HostRebindPoll::Rebound(_)));
    token
}

fn host_busy(error: &HostError) -> bool {
    matches!(error, HostError::Backend(detail) if detail.contains("Busy: backend admission is busy"))
}

/// Host control-plane commands surface admission contention as `Busy`. Fixtures
/// retry like a real client so CPU contention does not fail a valid transition.
fn retry_host_busy<T>(mut operation: impl FnMut() -> Result<T, HostError>) -> T {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match operation() {
            Ok(value) => return value,
            Err(error) if host_busy(&error) => {
                assert!(
                    Instant::now() < deadline,
                    "host admission stayed busy: {error:?}"
                );
                thread::yield_now();
            }
            Err(error) => panic!("host operation failed: {error:?}"),
        }
    }
}

fn prepare_approved(host: &mut LocalBackendHost, target: Option<WorkspaceKey>) -> HostTransition {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut attempts = 0;
    prepare_approved_until(host, target, deadline, &mut attempts)
}

fn prepare_approved_until(
    host: &mut LocalBackendHost,
    target: Option<WorkspaceKey>,
    deadline: Instant,
    attempts: &mut usize,
) -> HostTransition {
    loop {
        assert!(*attempts < 3, "three distinct transactions exhausted");
        assert!(Instant::now() < deadline);
        *attempts += 1;
        let source = host.binding();
        let token = retry_host_busy(|| host.prepare_rebind(&source, target.clone()));
        loop {
            let status = host.poll_rebind(&token).unwrap();
            match status {
                HostRebindPoll::Prepared(_) => {
                    host.approve_rebind(&token).unwrap();
                }
                HostRebindPoll::Approved(_) => return token,
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Preparing | HostRebindPhase::Approving,
                    ..
                } => {
                    let state = host.transition.as_ref().unwrap();
                    assert!(!state.committed && !state.released);
                    assert!(
                        matches!(state.command.as_ref().unwrap().try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Busy)
                    );
                    assert_eq!(host.binding(), source);
                    cancel_busy(host, &token, deadline);
                    assert!(Instant::now() < deadline);
                    break;
                }
                HostRebindPoll::Failed { .. } => panic!("unexpected preflight failure {status:?}"),
                _ => {}
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
    }
}

fn cancel_busy(host: &mut LocalBackendHost, token: &HostTransition, deadline: Instant) {
    let state = host.transition.as_ref().unwrap();
    assert!(!state.released);
    assert_eq!(host.binding(), *token.source());
    let phase = state.failure.as_ref().unwrap().0;
    let commands = state.original_commands.clone();
    let queries = state.original_queries.clone();
    let preparation = state.preparation.clone();
    let original = match phase {
        HostRebindPhase::Validating => {
            let query = state
                .validate
                .as_ref()
                .expect("original refused validation");
            assert!(
                matches!(query.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == octarium_api::ErrorCode::Busy)
            );
            format!("validation {:?}", query.id())
        }
        HostRebindPhase::Preparing | HostRebindPhase::Approving | HostRebindPhase::Releasing => {
            let command = state.command.as_ref().expect("original refused command");
            assert!(
                matches!(command.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == octarium_api::ErrorCode::Busy)
            );
            format!("command {:?}", command.id())
        }
        _ => panic!("ineligible Busy fixture phase {phase:?}"),
    };
    while host.transition.as_ref().unwrap().committed {
        let status = host.poll_rebind(token).unwrap();
        let state = host.transition.as_ref().unwrap();
        if let CancellationProof::Finished(Err(detail)) = &state.cancellation_proof {
            panic!("failed zero-effect proof {status:?}: {detail}");
        }
        assert!(!state.released);
        assert_eq!(host.binding(), *token.source());
        assert!(
            Instant::now() < deadline,
            "zero-effect proof did not settle {status:?}"
        );
        thread::sleep(Duration::from_millis(2));
    }
    host.cancel_rebind(token).unwrap();
    loop {
        let status = host.poll_rebind(token).unwrap();
        if matches!(status, HostRebindPoll::Cancelled) {
            break;
        }
        assert!(
            !matches!(status, HostRebindPoll::Failed { .. }),
            "actual cancellation failed {status:?}"
        );
        assert!(
            Instant::now() < deadline,
            "actual cancellation did not settle {status:?}"
        );
        thread::sleep(Duration::from_millis(2));
    }
    let state = host.transition.as_ref().unwrap();
    assert!(state.candidate.is_none() && state.validation.is_none());
    assert_eq!(host.binding(), *token.source());
    let cancellation = preparation.as_ref().map(|_| {
        let request = state.original_commands.last().unwrap();
        assert!(matches!(
            request.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ));
        request.id().clone()
    });
    for command in commands {
        assert!(matches!(command.try_poll().unwrap(), RequestPoll::Ready(_)));
    }
    for query in queries {
        assert!(matches!(query.try_poll().unwrap(), RequestPoll::Ready(_)));
    }
    eprintln!(
        "refused transaction {}: {phase:?}, {original}, preparation {preparation:?}, actual cancellation {cancellation:?}",
        token.sequence()
    );
}

fn commit_until_retiring(
    host: &mut LocalBackendHost,
    target: Option<WorkspaceKey>,
    deadline: Instant,
) -> HostTransition {
    let mut attempts = 0;
    loop {
        let token = prepare_approved_until(host, target.clone(), deadline, &mut attempts);
        host.commit_rebind(&token, Duration::from_secs(2)).unwrap();
        loop {
            let status = host.poll_rebind(&token).unwrap();
            if host.transition.as_ref().unwrap().phase == HostRebindPhase::Retiring {
                eprintln!(
                    "successful Commit transaction {}, total distinct transactions {attempts}",
                    token.sequence()
                );
                return token;
            }
            match status {
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Validating | HostRebindPhase::Releasing,
                    ..
                } => {
                    cancel_busy(host, &token, deadline);
                    break;
                }
                HostRebindPoll::Failed { .. } | HostRebindPoll::Cancelled => {
                    panic!("unexpected commit result {status:?}")
                }
                _ => {}
            }
            assert!(
                Instant::now() < deadline,
                "commit did not reach retirement {status:?}"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }
}

#[derive(Default)]
struct RuntimeTrace {
    panic_catalog: bool,
    panicked_catalog: bool,
    hold_poll: bool,
    poll_started: bool,
    panic_poll: bool,
    panicked_poll: bool,
    generations: std::collections::HashMap<crate::domain::SessionId, u64>,
    starts: usize,
    stops: usize,
    sends: usize,
    commands: Vec<(crate::domain::SessionId, String, serde_json::Value)>,
    responses: Vec<crate::pi::process::RuntimeEvent>,
    fail_stop: bool,
}
struct ControlledRuntime {
    trace: Arc<std::sync::Mutex<RuntimeTrace>>,
    stop_gate: Arc<std::sync::Mutex<Option<mpsc::Receiver<()>>>>,
}
impl octarium_agent_protocol::QueueCustody for ControlledRuntime {
    fn reserve(&mut self, id: &crate::domain::SessionId, generation: u64) -> bool {
        // responses remains owned across removal from generations; poll takes
        // its original frames. No native join/drain proof is simulated here.
        self.trace.lock().unwrap().generations.get(id) == Some(&generation)
    }
    fn drained(&mut self, _: &crate::domain::SessionId, _: u64) -> bool {
        false // This fixture supplies no physical producer join/drain proof.
    }
    fn release(&mut self, _: &crate::domain::SessionId, _: u64) {}
}

impl octarium_agent_protocol::AgentRuntimeHost for ControlledRuntime {
    fn queue_custody(&mut self) -> Option<&mut dyn octarium_agent_protocol::QueueCustody> {
        Some(self)
    }
    fn status(&self, id: &crate::domain::SessionId) -> crate::runtime::RuntimeStatus {
        self.trace.lock().unwrap().generations.get(id).map_or(
            crate::runtime::RuntimeStatus::NotRunning,
            |generation| crate::runtime::RuntimeStatus::Running {
                generation: *generation,
            },
        )
    }
    fn start(
        &mut self,
        request: octarium_agent_protocol::AgentLaunchRequest,
    ) -> Result<octarium_agent_protocol::AgentStartResult, octarium_agent_protocol::AgentStartError>
    {
        let native = crate::test_support::native_identity(&request);
        let id = request.session;
        let mut trace = self.trace.lock().unwrap();
        trace.starts += 1;
        let generation = trace.starts as u64;
        trace.generations.insert(id, generation);
        Ok(octarium_agent_protocol::AgentStartResult::new(
            generation, native,
        ))
    }
    fn send(
        &mut self,
        session: &crate::domain::SessionId,
        command: octarium_agent_protocol::SessionIntent,
    ) -> Result<octarium_agent_protocol::Receipt, crate::runtime::RuntimeCommandError> {
        let command = crate::pi::agent::commands::encode_intent(command)?;

        let mut trace = self.trace.lock().unwrap();
        trace.sends += 1;
        let request = format!("controlled-{}", trace.sends);
        // Automatic attachment reads are actual observations, retained in the
        // same trace and answered through ordinary correlated runtime polling.
        let data = match command["type"].as_str() {
            Some("get_state") => Some(serde_json::json!({
                "sessionId":session.0,
                "model":{"provider":"controlled","id":"plain","name":"Controlled","reasoning":false},
                "thinkingLevel":"off"
            })),
            Some("get_available_thinking_levels") => Some(serde_json::json!({"levels":["off"]})),
            Some("get_entries") => Some(serde_json::json!({"entries":[],"leafId":null})),
            _ => None,
        };
        if let Some(data) = data {
            let generation = trace.generations[session];
            trace.responses.push(crate::pi::process::RuntimeEvent {
                observation: octarium_agent_protocol::AgentObservation::synthetic(),
session_id: session.clone(),
                generation,
                kind: crate::pi::process::RuntimeEventKind::Record(crate::pi::protocol::decode_record(
                    serde_json::json!({"type":"response","id":request,"command":command["type"],"success":true,"data":data}),
                )),
            });
        }
        trace
            .commands
            .push((session.clone(), request.clone(), command));
        Ok(octarium_agent_protocol::Receipt::new(request))
    }
    fn extension_response_typed(
        &mut self,
        _: &crate::domain::SessionId,
        _: octarium_agent_protocol::ExtensionReply,
    ) -> Result<(), crate::runtime::RuntimeCommandError> {
        unreachable!("no extension injection");
    }
    fn stop(
        &mut self,
        id: &crate::domain::SessionId,
        _: Duration,
    ) -> crate::runtime::RuntimeStopOutcome {
        {
            self.trace.lock().unwrap().stops += 1;
        }
        if let Some(gate) = self.stop_gate.lock().unwrap().take() {
            let _ = gate.recv();
        }
        let mut trace = self.trace.lock().unwrap();
        let generation = *trace
            .generations
            .get(id)
            .expect("actual controlled runtime generation");
        if trace.fail_stop {
            crate::runtime::RuntimeStopOutcome::TimedOut {
                session_id: id.clone(),
                generation,
            }
        } else {
            trace.generations.remove(id);
            crate::runtime::RuntimeStopOutcome::Stopped {
                session_id: id.clone(),
                generation,
                code: Some(0),
            }
        }
    }
    fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
        let events: Vec<crate::pi::process::RuntimeEvent> = {
            let hold = self.trace.lock().unwrap().hold_poll;
            if hold && let Some(gate) = self.stop_gate.lock().unwrap().take() {
                self.trace.lock().unwrap().poll_started = true;
                let _ = gate.recv();
            }
            let panic = {
                let mut trace = self.trace.lock().unwrap();
                if trace.panic_poll {
                    trace.panicked_poll = true;
                }
                trace.panic_poll
            };
            assert!(!panic, "actual owned runtime poll panic");
            std::mem::take(&mut self.trace.lock().unwrap().responses)
        };
        events.into_iter().map(Into::into).collect()
    }
}
fn inject(f: &mut Fixture) -> (Arc<std::sync::Mutex<RuntimeTrace>>, mpsc::Sender<()>) {
    inject_with_executor(f, crate::sessions::service::WorkerSpawner::threaded())
}

fn inject_with_executor(
    f: &mut Fixture,
    executor: crate::sessions::service::WorkerSpawner,
) -> (Arc<std::sync::Mutex<RuntimeTrace>>, mpsc::Sender<()>) {
    f.host.shutdown(Duration::from_secs(2)).unwrap();
    let trace = Arc::new(std::sync::Mutex::new(RuntimeTrace::default()));
    let (send, receive) = mpsc::channel();
    let gate = Arc::new(std::sync::Mutex::new(Some(receive)));
    let factory: TestFactory = Arc::new({
        let trace = Arc::clone(&trace);
        let gate = Arc::clone(&gate);
        move |paths, adopted, workspace| {
            let reader_trace = Arc::clone(&trace);
            LocalBackendHost::compose_with(
                paths,
                adopted,
                workspace,
                |service, root| {
                    RuntimeService::with_runtime(
                        service,
                        ControlledRuntime {
                            trace: Arc::clone(&trace),
                            stop_gate: Arc::clone(&gate),
                        },
                        executor.clone(),
                        root.join("isolated-sessions"),
                    )
                },
                Arc::new(move |_| {
                    let panic = {
                        let mut trace = reader_trace.lock().unwrap();
                        if trace.panic_catalog {
                            trace.panicked_catalog = true;
                        }
                        trace.panic_catalog
                    };
                    assert!(!panic, "actual owned catalog producer panic");
                    Ok(octarium_agent_protocol::ModelCatalog {
                        models: vec![],
                        capabilities: vec![],
                        default: octarium_agent_protocol::ModelDefaults {
                            model: None,
                            thinking: None,
                        },
                    })
                }),
            )
        }
    });
    let adopted = read_pair(&f.host.paths, &f.host.generation, &f.host.backend_id).unwrap();
    f.host = factory(f.host.paths.clone(), adopted, Some(f.a.clone())).unwrap();
    f.host.factory = Some(factory);
    (trace, send)
}
/// Admission is non-blocking by design: a concurrent owner observes `Busy`
/// instead of waiting. Fixtures retry like a real client so CPU contention does
/// not read as an admission failure.
fn issue_admitted<T>(mut issue: impl FnMut() -> Result<T, octarium_api::BackendError>) -> T {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match issue() {
            Ok(value) => return value,
            Err(error) if error.code == octarium_api::ErrorCode::Busy => {
                assert!(Instant::now() < deadline, "command admission stayed busy");
                thread::yield_now();
            }
            Err(error) => panic!("command admission failed: {error:?}"),
        }
    }
}
fn attach(
    host: &mut LocalBackendHost,
    workspace: &WorkspaceKey,
    name: &str,
) -> octarium_api::SessionKey {
    let key = octarium_api::SessionKey {
        workspace: workspace.clone(),
        session: crate::domain::SessionId::new(name),
    };
    let handle = host.handle().unwrap();
    let open = issue_admitted(|| {
        handle.command(Command::OpenSession {
            session: key.clone(),
        })
    });
    assert!(matches!(
        open.wait_timeout(Duration::from_secs(2)).unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let ensure = issue_admitted(|| {
        handle.command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
    });
    assert!(matches!(
        ensure.wait_timeout(Duration::from_secs(2)).unwrap(),
        RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { .. }))
    ));
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let query = match handle.query(Query::Session {
            session: key.clone(),
        }) {
            Ok(query) => query,
            Err(error) if error.code == octarium_api::ErrorCode::Busy => {
                assert!(
                    Instant::now() < deadline,
                    "session query admission stayed busy"
                );
                thread::yield_now();
                continue;
            }
            Err(error) => panic!("session query admission failed: {error:?}"),
        };
        if let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
            query.wait_timeout(Duration::from_secs(1)).unwrap()
            && snapshot.generation.is_some()
            && !snapshot.settings.pending
        {
            if snapshot.settings.failure.as_ref().is_some_and(|error| {
                error.code == octarium_api::ErrorCode::Busy
                    && error.detail == "Could not read agent settings: Busy"
            }) {
                // A real threaded poll may hold the adapter during attachment.
                // Recover through the same public read-only protocol before
                // entering the cancellation/retirement control under test.
                let retry = handle
                    .command(Command::Settings {
                        session: key.clone(),
                        intent: octarium_api::commands::SettingsIntent::Retry,
                    })
                    .unwrap();
                match retry.wait_timeout(Duration::from_secs(2)).unwrap() {
                    RequestPoll::Ready(Ok(_)) => {}
                    RequestPoll::Ready(Err(error))
                        if error.code == octarium_api::ErrorCode::Busy => {}
                    outcome => panic!("actual startup read-only recovery: {outcome:?}"),
                }
                assert!(Instant::now() < deadline);
                continue;
            }
            assert!(
                snapshot.settings.failure.is_none(),
                "actual startup failure before cancellation control: key={:?} generation={:?} revision={} settings={:?} opening={:?} runtime={:?}",
                snapshot.key,
                snapshot.generation,
                snapshot.revision,
                snapshot.settings,
                snapshot.opening,
                snapshot.runtime
            );
            break;
        }
        assert!(Instant::now() < deadline);
    }
    key
}

struct Stepper {
    send: mpsc::Sender<()>,
    receive: mpsc::Receiver<()>,
    jobs: Arc<std::sync::Mutex<std::collections::VecDeque<crate::sessions::service::WorkerJob>>>,
}
impl Stepper {
    fn run_jobs(&self) {
        let jobs = std::mem::take(&mut *self.jobs.lock().unwrap());
        for job in jobs {
            job();
        }
    }
    fn pump(&self) {
        self.send.send(()).unwrap();
        self.receive.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    fn poll(&self, host: &mut LocalBackendHost, token: &HostTransition) -> HostRebindPoll {
        self.pump();
        host.poll_rebind(token).unwrap()
    }
}

type SteppedFixture = (
    Fixture,
    Stepper,
    Arc<std::sync::Mutex<ControlledRuntime>>,
    Arc<std::sync::Mutex<RuntimeTrace>>,
    mpsc::Sender<()>,
);

fn stepped_fixture() -> SteppedFixture {
    let mut f = fixture(true);
    f.host.shutdown(Duration::from_secs(2)).unwrap();
    let adopted = read_pair(&f.host.paths, &f.host.generation, &f.host.backend_id).unwrap();
    let root = adopted
        .published
        .backend_state
        .projects
        .values()
        .next()
        .unwrap()
        .id
        .as_path()
        .to_path_buf();
    let service = try_allocate_service_id(f.host.backend_id.clone()).unwrap();
    let trace = Arc::new(std::sync::Mutex::new(RuntimeTrace::default()));
    let (release, gate) = mpsc::channel();
    let jobs = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    let runtime = RuntimeService::with_runtime(
        service,
        ControlledRuntime {
            trace: Arc::clone(&trace),
            stop_gate: Arc::new(std::sync::Mutex::new(Some(gate))),
        },
        crate::sessions::service::WorkerSpawner::queued(Arc::clone(&jobs)),
        root.join("isolated-sessions"),
    );
    let runtime_owner = runtime.test_runtime();
    let registry = WorkspaceRegistryAdapter::open_published(
        f.host.paths.clone(),
        f.host.generation.clone(),
        f.host.backend_id.clone(),
    )
    .unwrap();
    let files = FileServiceAdapter::new(
        WorkspaceService::for_workspace(&root, f.a.workspace.clone()).unwrap(),
        f.a.clone(),
    );
    let (backend, mut worker) = LocalBackend::new(
        LocalBackendConfig {
            backend_id: f.host.backend_id.clone(),
            workspace: f.a.clone(),
            capabilities: octarium_service::capabilities::desktop(),
            offline_reader: Arc::new(|_| {
                Ok(octarium_agent_protocol::ModelCatalog {
                    models: vec![],
                    capabilities: vec![],
                    default: octarium_agent_protocol::ModelDefaults {
                        model: None,
                        thinking: None,
                    },
                })
            }),
        },
        runtime,
        files,
        registry,
    );
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let finished_at = Arc::new(std::sync::Mutex::new(None));
    let worker_finished_at = Arc::clone(&finished_at);
    let (send, requests) = mpsc::channel();
    let (acknowledge, receive) = mpsc::channel();
    let thread = thread::spawn(move || {
        loop {
            if worker_stop.load(Ordering::Acquire) {
                worker.begin_retirement();
                worker.pump();
                match worker.finish_retirement() {
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(error) if error.code == octarium_api::ErrorCode::Busy => {}
                    Err(error) => panic!("actual stepped worker retirement failed: {error}"),
                }
            }
            if requests.recv_timeout(Duration::from_millis(2)).is_ok() {
                worker.pump();
                let _ = acknowledge.send(());
            }
        }
        drop(worker);
        *worker_finished_at.lock().unwrap() = Some(Instant::now());
    });
    f.host = LocalBackendHost {
        backend: Some(backend),
        worker: Some(thread),
        stop,
        wake: WorkerWake::default(),
        paths: f.host.paths.clone(),
        generation: f.host.generation.clone(),
        backend_id: f.host.backend_id.clone(),
        file_drafts: Some(GenerationDraftStore::new(
            f.host.paths.clone(),
            f.host.generation.clone(),
            DraftScope::new(f.host.backend_id.clone(), f.a.workspace.clone()),
        )),
        workspace: Some(f.a.clone()),
        session_root_override: f.host.session_root_override.clone(),
        runtime_dependencies: crate::RuntimeDependencies::default(),
        shared_registry: None,
        owner: allocate_owner().unwrap(),
        revision: 1,
        next_transition: 0,
        transition: None,
        candidate_cleanup: None,
        predecessor: None,
        retirement_deadline: None,
        retirement_error: None,
        closed: false,
        finished_at,
        clock: Default::default(),
        factory: None,
        validation_hook: None,
    };
    (
        f,
        Stepper {
            send,
            receive,
            jobs,
        },
        runtime_owner,
        trace,
        release,
    )
}

fn stepped_approved(f: &mut Fixture, step: &Stepper) -> HostTransition {
    let token = f.host.prepare_rebind(&f.host.binding(), None).unwrap();
    assert!(matches!(
        step.poll(&mut f.host, &token),
        HostRebindPoll::Prepared(_)
    ));
    f.host.approve_rebind(&token).unwrap();
    assert!(matches!(
        step.poll(&mut f.host, &token),
        HostRebindPoll::Approved(_)
    ));
    token
}

fn stepped_attach(f: &mut Fixture, step: &Stepper) {
    let key = octarium_api::SessionKey {
        workspace: f.a.clone(),
        session: crate::domain::SessionId::new("stepped"),
    };
    let handle = f.host.handle().unwrap();
    let open = handle
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        step.run_jobs();
        step.pump();
        match open.try_poll().unwrap() {
            RequestPoll::Ready(Ok(_)) => break,
            RequestPoll::Ready(Err(error)) => panic!("actual opening failed: {error}"),
            RequestPoll::Pending => {}
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    let ensure = handle
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    step.pump();
    assert!(matches!(ensure.try_poll().unwrap(), RequestPoll::Pending));
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        step.run_jobs();
        let query = handle
            .query(Query::Session {
                session: key.clone(),
            })
            .unwrap();
        step.pump();
        if matches!(query.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::Session(s))) if s.generation.is_some() && !s.settings.pending && s.settings.failure.is_none())
        {
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    assert!(matches!(
        ensure.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { .. }))
    ));
}

fn step_to_commit_validation(f: &mut Fixture, step: &Stepper, token: &HostTransition) {
    f.host.commit_rebind(token, Duration::from_secs(2)).unwrap();
    assert!(matches!(
        step.poll(&mut f.host, token),
        HostRebindPoll::Validating
    ));
    let deadline = Instant::now() + Duration::from_secs(2);
    while !f
        .host
        .transition
        .as_ref()
        .unwrap()
        .validation
        .as_ref()
        .unwrap()
        .worker
        .is_finished()
    {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
}

fn stepped_failed_commit(f: &mut Fixture, step: &Stepper, token: &HostTransition) {
    for _ in 0..3 {
        let status = step.poll(&mut f.host, token);
        if matches!(
            status,
            HostRebindPoll::Failed {
                phase: HostRebindPhase::Releasing,
                ..
            }
        ) {
            return;
        }
        assert!(
            matches!(status, HostRebindPoll::Releasing { .. }),
            "unexpected original commitment result {status:?}"
        );
    }
    panic!("original terminal refusal did not become Failed after actual progress receipt");
}

fn actual_publication_failure(f: &mut Fixture) -> (HostTransition, PathBuf) {
    let token = prepare_approved(&mut f.host, Some(f.b.clone()));
    retry_host_busy(|| f.host.commit_rebind(&token, Duration::from_secs(2)));
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let value = f.host.poll_rebind(&token).unwrap_or_else(|error| {
            panic!("publication fixture lost its original transition: {error}")
        });
        match value {
            HostRebindPoll::Retiring => {
                assert_eq!(
                    f.host.transition.as_ref().unwrap().phase,
                    HostRebindPhase::Retiring,
                    "unexpected retirement observation {value:?}"
                );
                break;
            }
            HostRebindPoll::Validating | HostRebindPoll::Releasing { .. } => {}
            _ => panic!("publication fixture failed before outgoing retirement: {value:?}"),
        }
        assert!(
            Instant::now() < deadline,
            "outgoing retirement timed out: {value:?}"
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert!(f.host.transition.as_ref().unwrap().released);
    let root = f
        .host
        .transition
        .as_ref()
        .unwrap()
        .facts
        .root
        .clone()
        .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    loop {
        let value = f.host.poll_rebind(&token).unwrap_or_else(|error| {
            panic!("publication fixture lost its retained transition: {error}")
        });
        match value {
            HostRebindPoll::Failed {
                phase: HostRebindPhase::Publishing,
                ..
            } => break,
            HostRebindPoll::Retiring => {
                assert!(
                    matches!(
                        f.host.transition.as_ref().unwrap().phase,
                        HostRebindPhase::Retiring | HostRebindPhase::Publishing
                    ),
                    "unexpected cleanup phase {value:?}"
                );
            }
            _ => panic!(
                "publication fixture did not reach its intended filesystem failure: {value:?}"
            ),
        }
        assert!(
            Instant::now() < deadline,
            "publication failure timed out: {value:?}"
        );
        thread::sleep(Duration::from_millis(2));
    }
    (token, root)
}
fn actual_recovery(
    f: &mut Fixture,
    failed: &HostTransition,
    target: Option<WorkspaceKey>,
) -> HostTransition {
    recover_after_actual_cleanup(f, failed, target)
        .unwrap_or_else(|error| panic!("actual recovery fixture refused: {error}"))
}
fn actual_recovery_guard(
    host: &LocalBackendHost,
    failed: &HostTransition,
    target: Option<&WorkspaceKey>,
) -> Result<(Instant, TargetFacts), String> {
    host.check_transition(failed)
        .map_err(|error| error.to_string())?;
    let state = host.transition.as_ref().expect("checked original failure");
    if state.phase != HostRebindPhase::Failed
        || state
            .failure
            .as_ref()
            .is_none_or(|(phase, _)| *phase != HostRebindPhase::Publishing)
        || !state.released
        || !state.committed
        || state.cancel_requested
        || host.worker.is_some()
        || host.retirement_error.is_some()
        || host.candidate_cleanup.is_some()
        || state.validation_retirement_error.is_some()
        || state
            .candidate
            .as_ref()
            .is_none_or(|candidate| candidate.retirement_error.is_some())
    {
        return Err(format!(
            "ineligible original failure/cleanup: phase={:?}, failure={:?}, released={}, outgoing_owned={}, outgoing_error={:?}, validation_error={:?}",
            state.phase,
            state.failure,
            state.released,
            host.worker.is_some(),
            host.retirement_error,
            state.validation_retirement_error
        ));
    }
    match (&failed.source.workspace, &state.preparation, &state.command) {
        (Some(_), Some(preparation), Some(commit)) => {
            if Some(&preparation.token.service) != failed.source.service.as_ref()
                || commit.id().service != preparation.token.service
                || !state
                    .original_commands
                    .iter()
                    .any(|original| original.id() == commit.id())
                || !matches!(
                    commit.try_poll().map_err(|error| error.to_string())?,
                    RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
                )
                || state.progress.as_ref().is_none_or(|progress| {
                    !progress.pending.is_empty()
                        || !progress.failures.is_empty()
                        || progress.released.len() != preparation.leases.len()
                        || preparation
                            .leases
                            .iter()
                            .any(|lease| !progress.released.contains(lease))
                })
            {
                return Err("original successful release provenance is incomplete".into());
            }
        }
        (None, None, None) if failed.source.service.is_none() && host.backend.is_none() => {}
        _ => return Err("original release/source provenance changed".into()),
    }
    let deadline = state
        .deadline
        .ok_or("missing original retirement deadline")?;
    let adopted = read_pair(&host.paths, &host.generation, &host.backend_id)
        .map_err(|error| error.to_string())?;
    let facts = target_facts(&adopted, target).map_err(|error| error.to_string())?;
    Ok((deadline, facts))
}
fn recover_after_actual_cleanup(
    f: &mut Fixture,
    failed: &HostTransition,
    target: Option<WorkspaceKey>,
) -> Result<HostTransition, String> {
    let (deadline, facts) = actual_recovery_guard(&f.host, failed, target.as_ref())?;
    let state = f
        .host
        .transition
        .as_ref()
        .expect("eligible failed transition");
    let original_failure = format!("{:?}", state.failure);
    let original_progress = format!("{:?}", state.progress);
    let candidate = state
        .candidate
        .as_ref()
        .expect("owned failed candidate")
        .binding();
    let commands: Vec<_> = state
        .original_commands
        .iter()
        .map(|request| request.id().clone())
        .collect();
    let queries: Vec<_> = state
        .original_queries
        .iter()
        .map(|request| request.id().clone())
        .collect();
    loop {
        let (current_deadline, current_facts) =
            actual_recovery_guard(&f.host, failed, target.as_ref())?;
        let state = f
            .host
            .transition
            .as_ref()
            .expect("rechecked original failure");
        let current_candidate = state.candidate.as_ref().expect("rechecked candidate");
        if current_deadline != deadline
            || current_facts != facts
            || current_candidate.binding() != candidate
            || format!("{:?}", state.failure) != original_failure
            || format!("{:?}", state.progress) != original_progress
            || state
                .original_commands
                .iter()
                .map(|request| request.id().clone())
                .collect::<Vec<_>>()
                != commands
            || state
                .original_queries
                .iter()
                .map(|request| request.id().clone())
                .collect::<Vec<_>>()
                != queries
        {
            return Err(
                "original target, deadline, candidate or release evidence changed during cleanup"
                    .into(),
            );
        }
        if state.validation.is_none() && current_candidate.worker.is_none() {
            break;
        }
        if Instant::now() >= deadline {
            return Err("proven candidate/validation cleanup missed the original deadline".into());
        }
        let value = f
            .host
            .poll_rebind(failed)
            .map_err(|error| error.to_string())?;
        if !matches!(
            value,
            HostRebindPoll::Failed {
                phase: HostRebindPhase::Publishing,
                ..
            }
        ) {
            return Err(format!(
                "original publication failure changed while joining cleanup: {value:?}"
            ));
        }
        thread::sleep(Duration::from_millis(2));
    }
    f.host
        .recover_rebind(failed, target, Duration::from_secs(2))
        .map_err(|error| {
            format!("one-shot recovery admission failed after proven cleanup: {error}")
        })
}

mod configured_root_policy {
    use super::{
        Duration, HostRebindPoll, LocalBackendHost, Query, QueryResult, RequestPoll,
        actual_publication_failure, actual_recovery, fixture, observe, switch,
    };
    use crate::persistence::DraftStore;

    #[test]
    fn configured_none_candidates_cancel_publish_and_recover_keep_raw_policy() {
        let mut f = fixture(false);
        let sessions = f._dir.path().join("exact-session-directory");
        std::fs::create_dir(&sessions).unwrap();
        f.host = LocalBackendHost::open_published_with_session_root_override(
            &f.metadata,
            None,
            Some(sessions.clone()),
            crate::RuntimeDependencies::default(),
        )
        .unwrap();
        assert!(f.host.handle().is_none());
        assert!(f.host.worker.is_none());
        let source = f.host.binding();
        let cancelled = f.host.prepare_rebind(&source, Some(f.a.clone())).unwrap();
        assert_eq!(
            f.host
                .transition
                .as_ref()
                .unwrap()
                .candidate
                .as_ref()
                .unwrap()
                .session_root_override
                .as_ref(),
            Some(&sessions)
        );
        f.host.cancel_rebind(&cancelled).unwrap();
        observe(&mut f.host, &cancelled, |p| {
            matches!(p, HostRebindPoll::Cancelled)
        });
        assert_eq!(f.host.binding(), source);
        for target in [
            Some(f.a.clone()),
            Some(f.b.clone()),
            None,
            Some(f.a.clone()),
        ] {
            switch(&mut f.host, target.clone());
            assert_eq!(f.host.session_root_override.as_ref(), Some(&sessions));
            if let Some(workspace) = target {
                let root = f
                    .host
                    .transition
                    .as_ref()
                    .unwrap()
                    .facts
                    .root
                    .as_ref()
                    .unwrap();
                let bytes = format!(
                    "{{\"type\":\"session\",\"version\":3,\"id\":\"policy-header\",\"cwd\":{}}}\n",
                    serde_json::to_string(root).unwrap()
                );
                let path = sessions.join("policy.jsonl");
                std::fs::write(&path, &bytes).unwrap();
                let request = f
                    .host
                    .handle()
                    .unwrap()
                    .query(Query::DiscoverSessions {
                        workspace: workspace.clone(),
                    })
                    .unwrap();
                let RequestPoll::Ready(Ok(QueryResult::Sessions(records))) =
                    request.wait_timeout(Duration::from_secs(2)).unwrap()
                else {
                    panic!("isolated discovery failed");
                };
                assert_eq!(records.len(), 1);
                assert_eq!(records[0].key.workspace, workspace);
                assert_eq!(records[0].summary.session_file.as_ref(), Some(&path));
                assert_eq!(std::fs::read(path).unwrap(), bytes.as_bytes());
            } else {
                assert!(f.host.handle().is_none() && f.host.worker.is_none());
            }
        }
        let (failed, root) = actual_publication_failure(&mut f);
        std::fs::create_dir(&root).unwrap();
        let recovery_target = Some(f.b.clone());
        let recovery = actual_recovery(&mut f, &failed, recovery_target);
        observe(&mut f.host, &recovery, |p| {
            matches!(p, HostRebindPoll::Rebound(_))
        });
        assert_eq!(f.host.session_root_override.as_ref(), Some(&sessions));
        assert_eq!(f.host.workspace(), Some(&f.b));
        f.host.shutdown(Duration::from_secs(2)).unwrap();
        let mut default = LocalBackendHost::open(
            &f.metadata,
            &DraftStore::for_metadata_path(f.metadata.path()),
            None,
            crate::RuntimeDependencies::default(),
        )
        .unwrap();
        assert!(default.session_root_override.is_none());
        assert!(default.handle().is_none() && default.worker.is_none());
        for target in [Some(f.a.clone()), Some(f.b.clone()), None] {
            switch(&mut default, target.clone());
            assert!(default.session_root_override.is_none());
            assert_eq!(default.workspace(), target.as_ref());
        }
        default.shutdown(Duration::from_secs(2)).unwrap();
    }
}

fn controlled_host_fixture() -> SteppedFixture {
    let (mut f, step, runtime, trace, release) = stepped_fixture();
    f.host.factory = Some(Arc::new(|paths, adopted, target| {
        LocalBackendHost::compose_with(
            paths,
            adopted,
            target,
            |service, root| {
                RuntimeService::with_runtime(
                    service,
                    ControlledRuntime {
                        trace: Arc::new(std::sync::Mutex::new(RuntimeTrace::default())),
                        stop_gate: Arc::new(std::sync::Mutex::new(None)),
                    },
                    crate::sessions::service::WorkerSpawner::threaded(),
                    root.join("isolated-sessions"),
                )
            },
            Arc::new(|_| {
                Ok(octarium_agent_protocol::ModelCatalog {
                    models: vec![],
                    capabilities: vec![],
                    default: octarium_agent_protocol::ModelDefaults {
                        model: None,
                        thinking: None,
                    },
                })
            }),
        )
    }));
    (f, step, runtime, trace, release)
}

fn controlled_attach(f: &mut Fixture, step: &Stepper, name: &str) {
    let key = octarium_api::SessionKey {
        workspace: f.a.clone(),
        session: crate::domain::SessionId::new(name),
    };
    let handle = f.host.handle().unwrap();
    let open = handle
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        step.run_jobs();
        step.pump();
        match open.try_poll().unwrap() {
            RequestPoll::Ready(Ok(CommandResult::SessionOpened(_))) => break,
            RequestPoll::Ready(Err(error)) => panic!("controlled opening failed: {error}"),
            RequestPoll::Pending => {}
            other => panic!("unexpected original opening result {other:?}"),
        }
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    let ensure = handle
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    step.pump();
    assert!(matches!(ensure.try_poll().unwrap(), RequestPoll::Pending));
    loop {
        step.run_jobs();
        let query = handle
            .query(Query::Session {
                session: key.clone(),
            })
            .unwrap();
        step.pump();
        if matches!(query.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::Session(s)))
            if s.generation.is_some() && !s.settings.pending && s.settings.failure.is_none())
        {
            break;
        }
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert!(matches!(
        ensure.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { .. }))
    ));
    // Physically return queued poll/start jobs before any release capture.
    step.run_jobs();
}

fn controlled_approved(
    f: &mut Fixture,
    step: &Stepper,
    target: Option<WorkspaceKey>,
) -> HostTransition {
    step.run_jobs();
    let token = f.host.prepare_rebind(&f.host.binding(), target).unwrap();
    assert!(matches!(
        step.poll(&mut f.host, &token),
        HostRebindPoll::Prepared(_)
    ));
    f.host.approve_rebind(&token).unwrap();
    assert!(matches!(
        step.poll(&mut f.host, &token),
        HostRebindPoll::Approved(_)
    ));
    token
}

fn controlled_commit_admission(
    f: &mut Fixture,
    step: &Stepper,
    token: &HostTransition,
    timeout: Duration,
) {
    f.host.commit_rebind(token, timeout).unwrap();
    assert!(matches!(
        step.poll(&mut f.host, token),
        HostRebindPoll::Validating
    ));
    let deadline = Instant::now() + Duration::from_secs(2);
    while !f
        .host
        .transition
        .as_ref()
        .unwrap()
        .validation
        .as_ref()
        .unwrap()
        .worker
        .is_finished()
    {
        assert!(
            Instant::now() < deadline,
            "actual source validation did not finish"
        );
        thread::yield_now();
    }
    assert!(matches!(
        f.host.poll_rebind(token).unwrap(),
        HostRebindPoll::Releasing { .. }
    ));
    step.pump();
    assert!(matches!(
        f.host
            .transition
            .as_ref()
            .unwrap()
            .command
            .as_ref()
            .unwrap()
            .try_poll()
            .unwrap(),
        RequestPoll::Pending
    ));
}

fn controlled_release_result(
    f: &mut Fixture,
    step: &Stepper,
    token: &HostTransition,
) -> HostRebindPoll {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        step.run_jobs();
        step.pump();
        let value = f.host.poll_rebind(token).unwrap();
        match value {
            HostRebindPoll::Retiring | HostRebindPoll::Failed { .. } => {
                // Drain the last registered poll physically. Retirement's real
                // receiver must still claim its result; queue emptiness is no proof.
                step.run_jobs();
                return value;
            }
            HostRebindPoll::Releasing { .. } => {}
            _ => panic!("unexpected original release observation {value:?}"),
        }
        assert!(
            Instant::now() < deadline,
            "original release did not settle {value:?}"
        );
        thread::yield_now();
    }
}

fn controlled_retirement_phase(
    f: &mut Fixture,
    step: &Stepper,
    timeout: Duration,
) -> HostTransition {
    let token = controlled_approved(f, step, None);
    controlled_commit_admission(f, step, &token, timeout);
    let value = controlled_release_result(f, step, &token);
    assert!(matches!(value, HostRebindPoll::Retiring), "{value:?}");
    assert_eq!(
        f.host.transition.as_ref().unwrap().phase,
        HostRebindPhase::Retiring
    );
    assert!(f.host.transition.as_ref().unwrap().released);
    token
}

fn controlled_publication_failure(f: &mut Fixture, step: &Stepper) -> (HostTransition, PathBuf) {
    let token = controlled_approved(f, step, Some(f.b.clone()));
    controlled_commit_admission(f, step, &token, Duration::from_secs(2));
    let value = controlled_release_result(f, step, &token);
    assert!(matches!(value, HostRebindPoll::Retiring), "{value:?}");
    assert!(f.host.transition.as_ref().unwrap().released);
    let root = f
        .host
        .transition
        .as_ref()
        .unwrap()
        .facts
        .root
        .clone()
        .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    observe(&mut f.host, &token, |value| {
        matches!(
            value,
            HostRebindPoll::Failed {
                phase: HostRebindPhase::Publishing,
                ..
            }
        )
    });
    assert!(f.host.worker.is_none());
    (token, root)
}

fn controlled_held_poll(
    step: &Stepper,
    trace: &Arc<std::sync::Mutex<RuntimeTrace>>,
) -> JoinHandle<()> {
    trace.lock().unwrap().hold_poll = true;
    let job = step
        .jobs
        .lock()
        .unwrap()
        .pop_front()
        .expect("actual queued poll");
    let worker = thread::spawn(job);
    let deadline = Instant::now() + Duration::from_secs(1);
    while !trace.lock().unwrap().poll_started {
        assert!(Instant::now() < deadline, "real poll did not enter");
        thread::yield_now();
    }
    worker
}
