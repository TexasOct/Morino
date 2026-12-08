use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use octarium_agent_protocol::RecordedSelection;
use octarium_api::BackendId;

use super::super::*;
use crate::RuntimeDependencies;
use crate::domain::workspace::WorkspaceId;
use crate::runtime::RuntimeCommandError;
use crate::runtime::RuntimeStatus;
use crate::runtime::RuntimeStopOutcome;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

struct Fixture {
    _dir: tempfile::TempDir,
    project: PathBuf,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let root = dir.path().join("history");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&root).unwrap();
        Self {
            _dir: dir,
            project: project.canonicalize().unwrap(),
            root: root.canonicalize().unwrap(),
        }
    }

    fn owner(&self, id: &str) -> ReservationOwner {
        let backend = BackendId::parse("r2a-boundary").unwrap();
        ReservationOwner::new(
            ServiceId {
                backend: backend.clone(),
                epoch: 17,
            },
            SessionKey {
                workspace: WorkspaceKey {
                    backend,
                    workspace: WorkspaceId::parse("retained").unwrap(),
                },
                session: SessionId::new(id),
            },
        )
        .unwrap()
    }

    fn saved(&self, id: &str, version: u64) -> PathBuf {
        let path = self.root.join(format!("{id}.jsonl"));
        fs::write(
            &path,
            format!(
                "{}\n",
                serde_json::json!({"type":"session","version":version,"id":id,"cwd":self.project})
            ),
        )
        .unwrap();
        path
    }
}

#[derive(Clone, Copy)]
enum Outcome {
    Success,
    Error,
    Zero,
    Panic,
}

struct Producer {
    release: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Producer {
    fn join(&mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

impl Drop for Producer {
    fn drop(&mut self) {
        self.join();
    }
}

struct Adapter {
    outcome: Outcome,
    producer: Option<Producer>,
    live: Arc<AtomicBool>,
    joined: Arc<AtomicUsize>,
    drops: Arc<AtomicUsize>,
    calls: usize,
    commands: Vec<serde_json::Value>,
    entered: Option<Sender<()>>,
    unblock: Option<Receiver<()>>,
    stopped: bool,
}

impl Adapter {
    fn new(outcome: Outcome) -> Self {
        Self {
            outcome,
            producer: None,
            live: Arc::new(AtomicBool::new(false)),
            joined: Arc::new(AtomicUsize::new(0)),
            drops: Arc::new(AtomicUsize::new(0)),
            calls: 0,
            commands: Vec::new(),
            entered: None,
            unblock: None,
            stopped: false,
        }
    }

    fn cleanup(&mut self) {
        if let Some(mut producer) = self.producer.take() {
            producer.join();
            self.joined.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        self.cleanup();
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

impl RuntimeAdapter for Adapter {
    fn status(&self, _: &SessionId) -> RuntimeStatus {
        if self.stopped {
            RuntimeStatus::Stopping { generation: 17 }
        } else if self.producer.is_some() {
            RuntimeStatus::Running { generation: 17 }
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
        let project = request.workspace.as_path();
        let root = request
            .storage_root
            .as_deref()
            .expect("fixture storage authority");
        let file = request
            .resume
            .as_ref()
            .and_then(octarium_agent_protocol::NativeSessionRef::as_file);
        (|| -> anyhow::Result<u64> {
            self.calls += 1;
            assert!(root.is_dir());
            if let Some(file) = file {
                let header: serde_json::Value =
                    serde_json::from_str(fs::read_to_string(file)?.trim())?;
                assert_eq!(header["id"], id.0);
                assert_eq!(header["cwd"], project.to_str().unwrap());
            }
            let (release, wait) = mpsc::channel();
            let (ready, started) = mpsc::channel();
            let live = Arc::clone(&self.live);
            let producer = thread::spawn(move || {
                live.store(true, Ordering::SeqCst);
                ready.send(()).unwrap();
                let _ = wait.recv();
                live.store(false, Ordering::SeqCst);
            });
            self.producer = Some(Producer {
                release: Some(release),
                thread: Some(producer),
            });
            started.recv_timeout(Duration::from_secs(2)).unwrap();
            if let Some(entered) = self.entered.take() {
                entered.send(()).unwrap();
            }
            if let Some(wait) = self.unblock.take() {
                let _ = wait.recv();
            }
            match self.outcome {
                Outcome::Success => Ok(17),
                Outcome::Error => {
                    anyhow::bail!("original startup error after producer publication")
                }
                Outcome::Zero => Ok(0),
                Outcome::Panic => panic!("controlled startup unwind after producer publication"),
            }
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
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        let command = crate::pi::agent::commands::encode_intent(command)?;

        self.commands.push(command);
        Ok(octarium_agent_protocol::Receipt::new(
            "original-retained-owner-receipt",
        ))
    }
    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: octarium_agent_protocol::ExtensionReply,
    ) -> Result<(), RuntimeCommandError> {
        Ok(())
    }
    fn stop(&mut self, id: &SessionId, _: Duration) -> RuntimeStopOutcome {
        self.stopped = true;
        RuntimeStopOutcome::Stopped {
            session_id: id.clone(),
            generation: 17,
            code: Some(0),
        }
    }
    fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
        let events: Vec<crate::pi::process::RuntimeEvent> = Vec::new();
        events.into_iter().map(Into::into).collect()
    }
}

fn policy() -> (RuntimeDependencies, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let called = Arc::clone(&count);
    (
        RuntimeDependencies::new(
            move || {
                called.fetch_add(1, Ordering::SeqCst);
                panic!("caller-owned startup must not construct a replacement adapter")
            },
            Arc::new(|_| panic!("startup must not read offline settings")),
        ),
        count,
    )
}

fn retained_failure(outcome: Outcome, expected: ErrorCode) {
    let f = Fixture::new();
    let path = f.saved("original", 3);
    let owner = f.owner("original");
    let (deps, factories) = policy();
    let authority = deps.execution_reservations();
    let claim = authority
        .admit(owner.clone(), &f.project, &f.root, Some(&path))
        .unwrap();
    let runtime = Arc::new(Mutex::new(Adapter::new(outcome)));
    let live = Arc::clone(&runtime.lock().unwrap().live);
    let drops = Arc::clone(&runtime.lock().unwrap().drops);
    let worker_owner = Arc::clone(&runtime);
    let worker_deps = deps.clone();
    let worker_claim = claim.clone();
    let worker_identity = owner.clone();
    let result = thread::spawn(move || {
        worker_deps.start_reserved_on(
            &worker_claim,
            &worker_identity,
            &mut *worker_owner.lock().unwrap(),
            &RecordedSelection::default(),
        )
    })
    .join()
    .unwrap();
    assert_eq!(result.unwrap_err().code, expected);
    assert_eq!(factories.load(Ordering::SeqCst), 0);
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    assert!(live.load(Ordering::SeqCst));
    let mut retained = runtime
        .lock()
        .expect("caught callback unwind must not poison caller owner");
    assert_eq!(
        retained.status(owner.session()),
        RuntimeStatus::Running { generation: 17 }
    );
    authority.verify(&claim, &owner, None).unwrap();
    assert_eq!(
        authority.verify(&claim, &owner, Some(17)).unwrap_err().code,
        ErrorCode::StaleGeneration
    );
    assert_eq!(
        deps.start_reserved_on(
            &claim,
            &owner,
            &mut *retained,
            &RecordedSelection::default()
        )
        .unwrap_err()
        .code,
        ErrorCode::Busy
    );
    assert_eq!(retained.calls, 1);
    assert_eq!(
        retained
            .send(
                owner.session(),
                octarium_agent_protocol::SessionIntent::ReadSelection
            )
            .map(|receipt| receipt.0)
            .unwrap(),
        "original-retained-owner-receipt"
    );
    assert_eq!(retained.commands, [serde_json::json!({"type":"get_state"})]);
    assert!(matches!(
        retained.stop(owner.session(), Duration::from_millis(1)),
        RuntimeStopOutcome::Stopped { generation: 17, .. }
    ));
    assert!(live.load(Ordering::SeqCst));
    assert_eq!(
        authority
            .admit(f.owner("original"), &f.project, &f.root, Some(&path))
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    retained.cleanup();
    assert!(!live.load(Ordering::SeqCst));
    assert_eq!(retained.joined.load(Ordering::SeqCst), 1);
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    assert_eq!(
        authority
            .admit(f.owner("unrelated"), &f.project, &f.root, None)
            .unwrap()
            .sequence()
            .get(),
        2
    );
}

#[test]
fn startup_error_retains_actual_adapter_and_producer_without_status_adoption() {
    retained_failure(Outcome::Error, ErrorCode::WorkerFailed);
}

#[test]
fn zero_generation_retains_actual_adapter_and_producer() {
    retained_failure(Outcome::Zero, ErrorCode::InvalidInput);
}

#[test]
fn startup_unwind_retains_actual_adapter_and_producer_without_poison() {
    retained_failure(Outcome::Panic, ErrorCode::WorkerFailed);
}

struct StartupWorker {
    release: Option<Sender<()>>,
    thread: Option<JoinHandle<Result<u64, BackendError>>>,
}
impl StartupWorker {
    fn finish(&mut self) -> Result<u64, BackendError> {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
        self.thread.take().unwrap().join().unwrap()
    }
}
impl Drop for StartupWorker {
    fn drop(&mut self) {
        if self.thread.is_some() {
            let _ = self.finish();
        }
    }
}

#[test]
fn blocked_effect_allows_holder_receipts_and_admission_but_refuses_same_attempt() {
    let f = Fixture::new();
    let (deps, factories) = policy();
    let authority = deps.execution_reservations();
    let holder = f.owner("holder");
    let holder_path = f.saved("holder", 3);
    let holder_claim = authority
        .admit(holder.clone(), &f.project, &f.root, Some(&holder_path))
        .unwrap();
    let mut holder_runtime = Adapter::new(Outcome::Success);
    assert_eq!(
        deps.start_reserved_on(
            &holder_claim,
            &holder,
            &mut holder_runtime,
            &RecordedSelection::default()
        )
        .unwrap(),
        17
    );
    let owner = f.owner("blocked");
    let claim = authority
        .admit(owner.clone(), &f.project, &f.root, None)
        .unwrap();
    let (entered, waiting) = mpsc::channel();
    let (release, unblock) = mpsc::channel();
    let mut adapter = Adapter::new(Outcome::Success);
    adapter.entered = Some(entered);
    adapter.unblock = Some(unblock);
    let runtime = Arc::new(Mutex::new(adapter));
    let worker_runtime = Arc::clone(&runtime);
    let worker_deps = deps.clone();
    let worker_claim = claim.clone();
    let worker_owner = owner.clone();
    let mut worker = StartupWorker {
        release: Some(release),
        thread: Some(thread::spawn(move || {
            worker_deps.start_reserved_on(
                &worker_claim,
                &worker_owner,
                &mut *worker_runtime.lock().unwrap(),
                &RecordedSelection::default(),
            )
        })),
    };
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(
        authority.0.try_lock().is_ok(),
        "physical effect retained the shared authority lock"
    );
    authority.verify(&holder_claim, &holder, Some(17)).unwrap();
    assert_eq!(
        holder_runtime
            .send(
                holder.session(),
                crate::pi::agent::commands::intent_from_command(
                    serde_json::json!({"type":"set_session_name","name":"continuing"})
                )
                .unwrap()
            )
            .map(|receipt| receipt.0)
            .unwrap(),
        "original-retained-owner-receipt"
    );
    authority
        .admit(f.owner("another-unsaved"), &f.project, &f.root, None)
        .unwrap();
    let saved_new = f.saved("new-saved", 3);
    assert_eq!(
        authority
            .admit(f.owner("new-saved"), &f.project, &f.root, Some(&saved_new))
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    let other_root = f.project.join("permitted-history");
    authority
        .admit(f.owner("other-root"), &f.project, &other_root, None)
        .unwrap();
    assert!(!other_root.exists());
    assert_eq!(
        authority
            .with_start(&claim, &owner, |_, _, _| panic!(
                "second effect must never run"
            ))
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    assert_eq!(factories.load(Ordering::SeqCst), 0);
    assert_eq!(worker.finish().unwrap(), 17);
    authority.verify(&claim, &owner, Some(17)).unwrap();
    assert_eq!(runtime.lock().unwrap().calls, 1);
    runtime.lock().unwrap().cleanup();
    holder_runtime.cleanup();
    assert_eq!(runtime.lock().unwrap().joined.load(Ordering::SeqCst), 1);
    assert_eq!(holder_runtime.joined.load(Ordering::SeqCst), 1);
}

#[test]
fn changed_preflight_refuses_borrowed_start_before_factory_or_producer() {
    let f = Fixture::new();
    let path = f.saved("changed", 3);
    let (deps, factories) = policy();
    let authority = deps.execution_reservations();
    let owner = f.owner("changed");
    let claim = authority
        .admit(owner.clone(), &f.project, &f.root, Some(&path))
        .unwrap();
    f.saved("changed", 2);
    let mut runtime = Adapter::new(Outcome::Success);
    assert_eq!(
        deps.start_reserved_on(&claim, &owner, &mut runtime, &RecordedSelection::default())
            .unwrap_err()
            .code,
        ErrorCode::ChangedDuringOperation
    );
    assert_eq!(factories.load(Ordering::SeqCst), 0);
    assert_eq!(runtime.calls, 0);
    assert!(runtime.producer.is_none());
    assert!(authority.0.lock().unwrap().claims[0].attempt.is_none());
}

#[test]
fn checked_attempt_exhaustion_and_wrong_owner_have_no_directory_or_start_effect() {
    let f = Fixture::new();
    let root = f.project.join("must-remain-missing");
    let (deps, factories) = policy();
    let authority = deps.execution_reservations();
    let owner = f.owner("original");
    let claim = authority
        .admit(owner.clone(), &f.project, &root, None)
        .unwrap();
    let mut runtime = Adapter::new(Outcome::Success);
    assert_eq!(
        deps.start_reserved_on(
            &claim,
            &f.owner("wrong"),
            &mut runtime,
            &RecordedSelection::default()
        )
        .unwrap_err()
        .code,
        ErrorCode::StaleGeneration
    );
    authority.0.lock().unwrap().next_attempt = u64::MAX;
    assert_eq!(
        deps.start_reserved_on(&claim, &owner, &mut runtime, &RecordedSelection::default())
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    assert!(!root.exists());
    assert_eq!(factories.load(Ordering::SeqCst), 0);
    assert_eq!(runtime.calls, 0);
    assert!(runtime.producer.is_none());
    authority.verify(&claim, &owner, None).unwrap();
    assert!(authority.0.lock().unwrap().claims[0].attempt.is_none());
}

#[test]
fn finalization_rejects_changed_attempt_or_owner_without_generation_publication() {
    for changed_owner in [false, true] {
        let f = Fixture::new();
        let authority = ExecutionReservations::default();
        let owner = f.owner("original");
        let claim = authority
            .admit(owner.clone(), &f.project, &f.root, None)
            .unwrap();
        let result = authority.with_start(&claim, &owner, |_, _, _| {
            let mut state = authority.0.lock().unwrap();
            if changed_owner {
                state.claims[0].owner = f.owner("replacement");
            } else {
                state.claims[0].attempt = NonZeroU64::new(999);
            }
            Ok(17)
        });
        assert_eq!(result.unwrap_err().code, ErrorCode::StaleGeneration);
        assert!(authority.0.lock().unwrap().claims[0].generation.is_none());
    }
}

#[test]
fn compatibility_factory_panic_keeps_claim_and_authority_but_publishes_no_adapter() {
    let f = Fixture::new();
    let (deps, factories) = policy();
    let authority = deps.execution_reservations();
    let owner = f.owner("unpublished");
    let claim = authority
        .admit(owner.clone(), &f.project, &f.root, None)
        .unwrap();
    assert_eq!(
        deps.start_reserved(&claim, &owner, &RecordedSelection::default())
            .err()
            .unwrap()
            .code,
        ErrorCode::WorkerFailed
    );
    assert_eq!(factories.load(Ordering::SeqCst), 1);
    authority.verify(&claim, &owner, None).unwrap();
    authority
        .admit(f.owner("independent"), &f.project, &f.root, None)
        .unwrap();
    assert_eq!(
        deps.start_reserved(&claim, &owner, &RecordedSelection::default())
            .err()
            .unwrap()
            .code,
        ErrorCode::Busy
    );
    assert_eq!(factories.load(Ordering::SeqCst), 1);
}
