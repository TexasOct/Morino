use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use octarium_agent_protocol::RecordedSelection;
use octarium_api::BackendId;

use super::*;
use crate::RuntimeDependencies;
use crate::domain::workspace::WorkspaceId;
use crate::runtime::RuntimeCommandError;
use crate::runtime::RuntimeStatus;
use crate::runtime::RuntimeStopOutcome;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

mod startup;

struct Fixture {
    _dir: tempfile::TempDir,
    projects: [PathBuf; 2],
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let projects = [dir.path().join("project-a"), dir.path().join("project-b")];
        for project in &projects {
            fs::create_dir(project).unwrap();
        }
        let root = dir.path().join("history");
        fs::create_dir(&root).unwrap();
        Self {
            _dir: dir,
            projects: projects.map(|path| path.canonicalize().unwrap()),
            root: root.canonicalize().unwrap(),
        }
    }

    fn file(&self, name: &str, id: &str, project: usize) -> PathBuf {
        let file = self.root.join(name);
        fs::write(&file, format!("{}\n", serde_json::json!({"type":"session","version":3,"id":id,"cwd":self.projects[project]}))).unwrap();
        file
    }
}

fn owner(index: usize, id: &str) -> ReservationOwner {
    let backend = BackendId::parse("retained-test").unwrap();
    ReservationOwner::new(
        ServiceId {
            backend: backend.clone(),
            epoch: (index + 1) as u128,
        },
        SessionKey {
            workspace: WorkspaceKey {
                backend,
                workspace: WorkspaceId::parse(format!("scope-{index}")).unwrap(),
            },
            session: SessionId::new(id),
        },
    )
    .unwrap()
}

#[derive(Default)]
struct Trace {
    starts: Vec<(SessionId, PathBuf, PathBuf, Option<PathBuf>)>,
    commands: Vec<serde_json::Value>,
}

struct Adapter {
    trace: Arc<Mutex<Trace>>,
    marker: PathBuf,
}

impl RuntimeAdapter for Adapter {
    fn status(&self, _: &SessionId) -> RuntimeStatus {
        RuntimeStatus::Running { generation: 73 }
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
            if let Some(file) = file {
                let raw: serde_json::Value =
                    serde_json::from_str(fs::read_to_string(file)?.trim())?;
                anyhow::ensure!(
                    raw["id"].as_str() == Some(&id.0),
                    "captured header identity changed"
                );
            }
            fs::write(&self.marker, "startup reached process boundary")?;
            self.trace.lock().unwrap().starts.push((
                id,
                project.to_path_buf(),
                root.to_path_buf(),
                file.map(Path::to_path_buf),
            ));
            Ok(73)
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

        self.trace.lock().unwrap().commands.push(command);
        Ok(octarium_agent_protocol::Receipt::new(
            "actual-owned-receipt",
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
        RuntimeStopOutcome::Stopped {
            session_id: id.clone(),
            generation: 73,
            code: Some(0),
        }
    }
    fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
        let events: Vec<crate::pi::process::RuntimeEvent> = Vec::new();
        events.into_iter().map(Into::into).collect()
    }
}

fn policy(
    f: &Fixture,
) -> (
    RuntimeDependencies,
    Arc<AtomicUsize>,
    Arc<Mutex<Trace>>,
    PathBuf,
) {
    let count = Arc::new(AtomicUsize::new(0));
    let trace = Arc::new(Mutex::new(Trace::default()));
    let marker = f._dir.path().join("process-effect");
    let calls = Arc::clone(&count);
    let runtime_trace = Arc::clone(&trace);
    let runtime_marker = marker.clone();
    (
        RuntimeDependencies::new(
            move || {
                calls.fetch_add(1, Ordering::SeqCst);
                Box::new(Adapter {
                    trace: Arc::clone(&runtime_trace),
                    marker: runtime_marker.clone(),
                })
            },
            Arc::new(|_| panic!("reservation admission must not call offline reader")),
        ),
        count,
        trace,
        marker,
    )
}

#[test]
fn unique_unsaved_candidate_is_captured_through_the_existing_start_argument() {
    let f = Fixture::new();
    let file = f.file("original.jsonl", "s", 0);
    let (deps, count, trace, marker) = policy(&f);
    let authority = deps.execution_reservations();
    let claim = authority
        .admit(owner(0, "s"), &f.projects[0], &f.root, None)
        .unwrap();
    assert!(!marker.exists());
    let (mut runtime, generation) = deps
        .start_reserved(&claim, &owner(0, "s"), &RecordedSelection::default())
        .unwrap();
    assert_eq!(generation, 73);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(
        trace.lock().unwrap().starts,
        [(
            SessionId::new("s"),
            f.projects[0].clone(),
            f.root.clone(),
            Some(file)
        )]
    );
    assert_eq!(
        fs::read_to_string(marker).unwrap(),
        "startup reached process boundary"
    );
    assert_eq!(
        runtime
            .send(
                &SessionId::new("s"),
                crate::pi::agent::commands::intent_from_command(
                    serde_json::json!({"type":"prompt","message":"original"})
                )
                .unwrap()
            )
            .map(|receipt| receipt.0)
            .unwrap(),
        "actual-owned-receipt"
    );
    assert_eq!(trace.lock().unwrap().commands[0]["message"], "original");
    authority
        .verify(&claim, &owner(0, "s"), Some(generation))
        .unwrap();
}

#[test]
fn dependencies_clones_share_authority_and_saved_conflicts_use_path_alone() {
    let f = Fixture::new();
    let first = f.file("first.jsonl", "same-header", 0);
    let second = f.file("different-path.jsonl", "same-header", 0);
    let (deps, count, _, marker) = policy(&f);
    let authority = deps.execution_reservations();
    let claim = authority
        .admit(
            owner(0, "same-header"),
            &f.projects[0],
            &f.root,
            Some(&first),
        )
        .unwrap();
    let shared = deps.clone().execution_reservations();
    let refusal = shared
        .admit(
            owner(1, "same-header"),
            &f.projects[0],
            &f.root,
            Some(&first),
        )
        .unwrap_err();
    assert_eq!(refusal.code, ErrorCode::Busy);
    assert_eq!(
        refusal.resource,
        Some(Box::new(ResourceKey::Workspace(
            owner(0, "same-header").workspace().clone()
        )))
    );
    shared
        .admit(
            owner(1, "same-header"),
            &f.projects[0],
            &f.root,
            Some(&second),
        )
        .unwrap();
    drop(claim);
    assert_eq!(
        shared
            .admit(
                owner(2, "same-header"),
                &f.projects[0],
                &f.root,
                Some(&first)
            )
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(!marker.exists());
}

#[cfg(unix)]
#[test]
fn saved_and_root_symlink_aliases_cannot_create_a_second_owner() {
    let f = Fixture::new();
    let file = f.file("saved.jsonl", "s", 0);
    let alias = f._dir.path().join("alias.jsonl");
    std::os::unix::fs::symlink(&file, &alias).unwrap();
    let root_alias = f._dir.path().join("history-alias");
    std::os::unix::fs::symlink(&f.root, &root_alias).unwrap();
    let authority = ExecutionReservations::default();
    authority
        .admit(owner(0, "s"), &f.projects[0], &f.root, Some(&file))
        .unwrap();
    assert_eq!(
        authority
            .admit(owner(1, "s"), &f.projects[0], &root_alias, Some(&alias))
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    let unsaved = authority
        .admit(owner(0, "new"), &f.projects[0], &f.root, None)
        .unwrap();
    assert_eq!(
        authority
            .admit(owner(1, "new"), &f.projects[1], &root_alias, None)
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    authority.verify(&unsaved, &owner(0, "new"), None).unwrap();
}

#[test]
fn changed_header_cannot_evade_held_path_through_unsaved_adoption() {
    let f = Fixture::new();
    let file = f.file("held.jsonl", "old", 0);
    let (deps, count, _, marker) = policy(&f);
    let authority = deps.execution_reservations();
    let claim = authority
        .admit(owner(0, "old"), &f.projects[0], &f.root, Some(&file))
        .unwrap();
    f.file("held.jsonl", "replacement", 1);
    let refusal = authority
        .admit(owner(1, "replacement"), &f.projects[1], &f.root, None)
        .unwrap_err();
    assert_eq!(refusal.code, ErrorCode::Busy);
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(!marker.exists());
    authority.verify(&claim, &owner(0, "old"), None).unwrap();
    assert_eq!(
        fs::read_to_string(file)
            .unwrap()
            .matches("replacement")
            .count(),
        1
    );
}

#[test]
fn configured_shared_root_filters_candidates_by_canonical_project() {
    let f = Fixture::new();
    f.file("other-project.jsonl", "s", 1);
    let (deps, _, trace, _) = policy(&f);
    let authority = deps.execution_reservations();
    let claim = authority
        .admit(owner(0, "s"), &f.projects[0], &f.root, None)
        .unwrap();
    let (_runtime, _) = deps
        .start_reserved(&claim, &owner(0, "s"), &RecordedSelection::default())
        .unwrap();
    assert_eq!(trace.lock().unwrap().starts[0].3, None);
    assert_eq!(
        authority
            .admit(owner(1, "s"), &f.projects[1], &f.root, None)
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
}

#[test]
fn ambiguous_and_malformed_candidates_refuse_before_effects() {
    let f = Fixture::new();
    f.file("one.jsonl", "s", 0);
    let second = f.file("two.jsonl", "s", 0);
    let (deps, count, _, marker) = policy(&f);
    let authority = deps.execution_reservations();
    assert_eq!(
        authority
            .admit(owner(0, "s"), &f.projects[0], &f.root, None)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    fs::remove_file(second).unwrap();
    fs::write(f.root.join("broken.jsonl"), "not-json\n").unwrap();
    assert_eq!(
        authority
            .admit(owner(0, "s"), &f.projects[0], &f.root, None)
            .unwrap_err()
            .code,
        ErrorCode::ReadFailed
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(!marker.exists());
}

#[cfg(unix)]
#[test]
fn unreadable_candidates_and_dangling_root_ancestry_are_errors() {
    let f = Fixture::new();
    std::os::unix::fs::symlink(f.root.join("missing"), f.root.join("unreadable.jsonl")).unwrap();
    let (deps, count, _, marker) = policy(&f);
    let authority = deps.execution_reservations();
    assert_eq!(
        authority
            .admit(owner(0, "s"), &f.projects[0], &f.root, None)
            .unwrap_err()
            .code,
        ErrorCode::ReadFailed
    );
    let root = f._dir.path().join("dangling-root");
    std::os::unix::fs::symlink(f._dir.path().join("absent"), &root).unwrap();
    assert_eq!(
        authority
            .admit(owner(0, "s"), &f.projects[0], &root, None)
            .unwrap_err()
            .code,
        ErrorCode::ReadFailed
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(!marker.exists());
    assert!(!f._dir.path().join("absent").exists());
}

#[test]
fn missing_roots_and_eventual_leaves_use_validated_existing_ancestry() {
    let f = Fixture::new();
    let root = f._dir.path().canonicalize().unwrap().join("missing/nested");
    let (deps, count, _, _) = policy(&f);
    let authority = deps.execution_reservations();
    let claim = authority
        .admit(owner(0, "s"), &f.projects[0], &root, None)
        .unwrap();
    assert!(!root.exists());
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let (_runtime, generation) = deps
        .start_reserved(&claim, &owner(0, "s"), &RecordedSelection::default())
        .unwrap();
    let leaf = root.join("eventual.jsonl");
    assert_eq!(
        authority
            .bind_saved(&claim, &owner(0, "s"), generation, &leaf)
            .unwrap(),
        leaf
    );
    assert!(!leaf.exists());
    assert!(root.is_dir());
}

#[test]
fn capacity_and_checked_sequence_exhaustion_leave_no_effects_or_new_claim() {
    let f = Fixture::new();
    let authority = ExecutionReservations::new(NonZeroUsize::new(1).unwrap());
    let claim = authority
        .admit(owner(0, "a"), &f.projects[0], &f.root, None)
        .unwrap();
    assert_eq!(
        authority
            .admit(owner(1, "b"), &f.projects[1], &f.root, None)
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    authority.verify(&claim, &owner(0, "a"), None).unwrap();
    let (deps, count, _, marker) = policy(&f);
    let exhausted = deps.execution_reservations();
    exhausted.0.lock().unwrap().next = u64::MAX;
    assert_eq!(
        exhausted
            .admit(owner(0, "s"), &f.projects[0], &f.root, None)
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    assert!(exhausted.0.lock().unwrap().claims.is_empty());
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(!marker.exists());
}

#[test]
fn multiple_unsaved_barriers_narrow_atomically_and_do_not_suspend_existing_holders() {
    let f = Fixture::new();
    let saved = f.file("live.jsonl", "live", 0);
    let other = f.file("other.jsonl", "other", 0);
    let (deps, _, trace, _) = policy(&f);
    let authority = deps.execution_reservations();
    let live = authority
        .admit(owner(0, "live"), &f.projects[0], &f.root, Some(&saved))
        .unwrap();
    let (mut runtime, generation) = deps
        .start_reserved(&live, &owner(0, "live"), &RecordedSelection::default())
        .unwrap();
    let a = authority
        .admit(owner(1, "a"), &f.projects[0], &f.root, None)
        .unwrap();
    let b = authority
        .admit(owner(2, "b"), &f.projects[1], &f.root, None)
        .unwrap();
    assert_eq!(
        authority
            .admit(owner(3, "other"), &f.projects[0], &f.root, Some(&other))
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    authority
        .verify(&live, &owner(0, "live"), Some(generation))
        .unwrap();
    assert_eq!(
        runtime
            .send(
                &SessionId::new("live"),
                crate::pi::agent::commands::intent_from_command(
                    serde_json::json!({"type":"set_session_name","name":"kept"})
                )
                .unwrap()
            )
            .map(|receipt| receipt.0)
            .unwrap(),
        "actual-owned-receipt"
    );
    assert_eq!(trace.lock().unwrap().commands[0]["name"], "kept");
    authority
        .with_start(&a, &owner(1, "a"), |_, _, _| Ok(11))
        .unwrap();
    authority
        .with_start(&b, &owner(2, "b"), |_, _, _| Ok(12))
        .unwrap();
    let a_path = f.root.join("a-future.jsonl");
    authority
        .bind_saved(&a, &owner(1, "a"), 11, &a_path)
        .unwrap();
    assert_eq!(
        authority
            .admit(owner(3, "other"), &f.projects[0], &f.root, Some(&other))
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    authority
        .bind_saved(&b, &owner(2, "b"), 12, &f.root.join("b-future.jsonl"))
        .unwrap();
    authority
        .admit(owner(3, "other"), &f.projects[0], &f.root, Some(&other))
        .unwrap();
    assert_eq!(
        authority
            .admit(owner(4, "a"), &f.projects[1], &f.root, None)
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    assert_eq!(
        authority
            .bind_saved(&b, &owner(2, "b"), 12, &a_path)
            .unwrap_err()
            .code,
        ErrorCode::ChangedDuringOperation
    );
}

#[test]
fn wrong_owner_generation_and_foreign_token_cannot_mutate_claims() {
    let f = Fixture::new();
    let authority = ExecutionReservations::default();
    let claim = authority
        .admit(owner(0, "s"), &f.projects[0], &f.root, None)
        .unwrap();
    authority
        .with_start(&claim, &owner(0, "s"), |_, _, _| Ok(21))
        .unwrap();
    let path = f.root.join("future.jsonl");
    assert_eq!(
        authority
            .bind_saved(&claim, &owner(1, "s"), 21, &path)
            .unwrap_err()
            .code,
        ErrorCode::StaleGeneration
    );
    assert_eq!(
        authority
            .bind_saved(&claim, &owner(0, "s"), 22, &path)
            .unwrap_err()
            .code,
        ErrorCode::StaleGeneration
    );
    assert_eq!(
        ExecutionReservations::default()
            .verify(&claim, &owner(0, "s"), Some(21))
            .unwrap_err()
            .code,
        ErrorCode::StaleService
    );
    let forged = ExecutionClaim {
        authority: Arc::clone(&authority.0),
        sequence: NonZeroU64::new(claim.sequence().get() + 1).unwrap(),
    };
    assert_eq!(
        authority
            .bind_saved(&forged, &owner(0, "s"), 21, &path)
            .unwrap_err()
            .code,
        ErrorCode::StaleGeneration
    );
    authority.verify(&claim, &owner(0, "s"), Some(21)).unwrap();
    assert!(authority.0.lock().unwrap().claims[0].saved.is_none());
    assert!(!path.exists());
}

#[test]
fn binding_conflict_retains_original_unsaved_barrier_and_header_checks() {
    let f = Fixture::new();
    let held_path = f.file("held.jsonl", "held", 0);
    let authority = ExecutionReservations::default();
    authority
        .admit(owner(0, "held"), &f.projects[0], &f.root, Some(&held_path))
        .unwrap();
    let claim = authority
        .admit(owner(1, "new"), &f.projects[0], &f.root, None)
        .unwrap();
    authority
        .with_start(&claim, &owner(1, "new"), |_, _, _| Ok(31))
        .unwrap();
    f.file("held.jsonl", "new", 0);
    assert_eq!(
        authority
            .bind_saved(&claim, &owner(1, "new"), 31, &held_path)
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    assert!(authority.0.lock().unwrap().claims[1].saved.is_none());
    let mismatch = f.file("mismatch.jsonl", "wrong", 0);
    assert_eq!(
        authority
            .bind_saved(&claim, &owner(1, "new"), 31, &mismatch)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        authority
            .bind_saved(
                &claim,
                &owner(1, "new"),
                31,
                &f.projects[0].join("outside.jsonl")
            )
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn changed_preflight_and_failed_start_remain_owned_without_automatic_replay() {
    let f = Fixture::new();
    let file = f.file("candidate.jsonl", "s", 0);
    let (deps, count, _, marker) = policy(&f);
    let authority = deps.execution_reservations();
    let claim = authority
        .admit(owner(0, "s"), &f.projects[0], &f.root, None)
        .unwrap();
    fs::write(
        &file,
        format!(
            "{}\n",
            serde_json::json!({"type":"session","version":2,"id":"s","cwd":f.projects[0]})
        ),
    )
    .unwrap();
    assert_eq!(
        deps.start_reserved(&claim, &owner(0, "s"), &RecordedSelection::default())
            .err()
            .unwrap()
            .code,
        ErrorCode::ChangedDuringOperation
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(!marker.exists());
    f.file("candidate.jsonl", "s", 0);
    assert_eq!(
        authority
            .with_start(&claim, &owner(0, "s"), |_, _, _| Err(error(
                ErrorCode::WorkerFailed,
                "injected startup failure"
            )))
            .unwrap_err()
            .code,
        ErrorCode::WorkerFailed
    );
    assert_eq!(
        deps.start_reserved(&claim, &owner(0, "s"), &RecordedSelection::default())
            .err()
            .unwrap()
            .code,
        ErrorCode::Busy
    );
    assert_eq!(
        authority
            .admit(owner(1, "s"), &f.projects[0], &f.root, Some(&file))
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(!marker.exists());
}
