use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use octarium_api::{Command, CommandResult, Query, QueryResult, RequestPoll};

use super::*;
use crate::domain::SessionId;
use crate::domain::workspace::ProjectId;
use crate::domain::workspace::ProjectMetadata;
use crate::domain::workspace::WorkspaceDefinition;
use crate::domain::workspace::WorkspaceId;
use crate::persistence::UiStateV3;
use crate::runtime::RuntimeCommandError;
use crate::runtime::RuntimeStatus;
use crate::runtime::RuntimeStopOutcome;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

#[test]
fn reservation_without_a_directory_refuses_without_acquiring_or_reading_settings() {
    let (_directory, owner, keys, count) = fixture(2);
    let octarium_store::workspaces::RegistryAccess::Ready((before_revision, registry)) =
        owner.registry().try_snapshot_with_revision().unwrap()
    else {
        panic!("isolated fixture registry must be immediately readable");
    };
    let before_workspaces = registry.workspaces.len();
    let project = registry
        .workspaces
        .iter()
        .find(|row| row.id == keys[0].workspace)
        .unwrap()
        .project_id
        .clone();
    let port = owner.workspace_reservation_preflight(&project);
    let result = port.validate_session(
        "pi",
        &octarium_api::workspace::drafts::WorkspaceDraftSettings::default(),
        &octarium_api::workspace::drafts::WorkspaceDraftPayload {
            text: "original".into(),
            attachments: vec![],
        },
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(owner.workspace_tokens().is_empty());
    let octarium_store::workspaces::RegistryAccess::Ready((after_revision, after)) =
        owner.registry().try_snapshot_with_revision().unwrap()
    else {
        panic!("preflight must leave the registry immediately readable");
    };
    assert_eq!(after_revision, before_revision);
    assert_eq!(after.workspaces.len(), before_workspaces);
}

struct DormantRuntime;
impl RuntimeAdapter for DormantRuntime {
    fn status(&self, _: &SessionId) -> RuntimeStatus {
        RuntimeStatus::NotRunning
    }
    fn start(
        &mut self,
        _request: octarium_agent_protocol::AgentLaunchRequest,
    ) -> Result<octarium_agent_protocol::AgentStartResult, octarium_agent_protocol::AgentStartError>
    {
        panic!("acquisition cannot start Pi")
    }
    fn send(
        &mut self,
        _: &SessionId,
        _: octarium_agent_protocol::SessionIntent,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        panic!("acquisition cannot send")
    }
    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: octarium_agent_protocol::ExtensionReply,
    ) -> Result<(), RuntimeCommandError> {
        panic!("acquisition cannot answer extensions")
    }
    fn stop(&mut self, _: &SessionId, _: Duration) -> RuntimeStopOutcome {
        panic!("acquisition cannot stop")
    }
    fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
        let events: Vec<crate::pi::process::RuntimeEvent> = vec![];
        events.into_iter().map(Into::into).collect()
    }
}

fn fixture(
    capacity: usize,
) -> (
    tempfile::TempDir,
    LocalBackendOwner,
    [WorkspaceKey; 2],
    Arc<AtomicUsize>,
) {
    let dir = tempfile::tempdir().unwrap();
    let mut state = UiStateV3::default();
    let ids = [
        WorkspaceId::parse("owner-a").unwrap(),
        WorkspaceId::parse("owner-b").unwrap(),
    ];
    for (index, id) in ids.iter().enumerate() {
        let root = dir.path().join(format!("project-{index}"));
        std::fs::create_dir(&root).unwrap();
        let project = ProjectId::from_persisted_path(&root).unwrap();
        state.projects.insert(
            project.clone(),
            ProjectMetadata {
                id: project.clone(),
                display_name: format!("Project {index}"),
                description: None,
            },
        );
        state.project_order.push(project.clone());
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
        state.workspace_order.push(id.clone());
        state.snapshots.insert(
            id.clone(),
            crate::workspaces::dock::WorkspaceSnapshot::for_workspace(id.clone(), &root),
        );
    }
    let store = UiMetadataStore::new(dir.path().join("metadata.json"));
    store.save(&state).unwrap();
    let drafts = DraftStore::for_metadata_path(store.path());
    let count = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&count);
    let dependencies = RuntimeDependencies::new(
        move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Box::new(DormantRuntime)
        },
        Arc::new(|_| panic!("acquisition cannot read SDK")),
    );
    let owner = LocalBackendOwner::open(
        &store,
        &drafts,
        Some(dir.path().join("sessions")),
        dependencies,
        NonZeroUsize::new(capacity).unwrap(),
    )
    .unwrap();
    let keys = ids.map(|workspace| WorkspaceKey {
        backend: owner.backend_id().clone(),
        workspace,
    });
    (dir, owner, keys, count)
}

fn ready(
    owner: &mut LocalBackendOwner,
    token: &WorkspaceAcquireToken,
) -> (HostBinding, BackendHandle) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match owner.poll_workspace(token).unwrap() {
            WorkspaceAcquirePoll::Ready { binding, handle } => return (binding, handle),
            WorkspaceAcquirePoll::Pending => {
                assert!(Instant::now() < deadline, "acquisition stalled")
            }
            WorkspaceAcquirePoll::Failed(error) => panic!("acquisition failed: {error}"),
        }
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn held_registry_leaves_original_acquisition_unstarted_and_owner_available() {
    let (_directory, owner, keys, count) = fixture(2);
    let registry = owner.registry();
    let owner = Arc::new(Mutex::new(owner));
    let (signal, ready_signal) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    let worker =
        thread::spawn(move || registry.hold_state_for_test(signal, held, Duration::from_secs(3)));
    ready_signal.recv_timeout(Duration::from_secs(1)).unwrap();
    let original_deadline = Instant::now() + Duration::from_secs(2);
    for _ in 0..3 {
        let mut guard = owner.try_lock().expect("registry cannot monopolize owner");
        assert!(
            guard
                .try_acquire_workspace(keys[0].clone())
                .unwrap()
                .is_none()
        );
        assert!(guard.workspace_tokens().is_empty());
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(Instant::now() < original_deadline);
    }
    release.send(()).unwrap();
    worker.join().unwrap();
    let mut owner = owner.lock().unwrap();
    let token = owner
        .try_acquire_workspace(keys[0].clone())
        .unwrap()
        .unwrap();
    let (_, handle) = ready(&mut owner, &token);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let same = owner
        .try_acquire_workspace(keys[0].clone())
        .unwrap()
        .unwrap();
    assert_eq!(same, token);
    assert_eq!(ready(&mut owner, &same).1.identity(), handle.identity());
    assert_eq!(count.load(Ordering::SeqCst), 1);
    cleanup(&mut owner);
}

#[test]
fn admitted_unexposed_slots_remain_owned_until_explicit_all_owner_shutdown() {
    let (_directory, mut owner, keys, count) = fixture(2);
    let a = owner.acquire_workspace(keys[0].clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let b = loop {
        if let Some(token) = owner.try_acquire_workspace(keys[1].clone()).unwrap() {
            break token;
        }
        assert!(Instant::now() < deadline, "second acquisition stalled");
        thread::yield_now();
    };
    let (_, handle_a) = ready(&mut owner, &a);
    let (_, handle_b) = ready(&mut owner, &b);
    let identity = handle_b.identity();
    drop(handle_b); // no UI publication/subscription owns this slot
    assert_eq!(owner.workspace_tokens().len(), 2);
    let reused = owner.acquire_workspace(keys[1].clone()).unwrap();
    assert_eq!(reused, b);
    assert_eq!(ready(&mut owner, &reused).1.identity(), identity);
    assert_eq!(count.load(Ordering::SeqCst), 2);
    drop(handle_a);
    cleanup(&mut owner);
    assert!(matches!(
        owner.poll_shutdown().unwrap(),
        OwnerShutdownPoll::Complete
    ));
}

fn cleanup(owner: &mut LocalBackendOwner) {
    owner.begin_shutdown(Duration::from_secs(2)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match owner.poll_shutdown().unwrap() {
            OwnerShutdownPoll::Complete => break,
            OwnerShutdownPoll::Failed(error) => panic!("shutdown failed: {error}"),
            OwnerShutdownPoll::Pending => assert!(Instant::now() < deadline),
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(!owner.shutdown_workers_pending());
    assert!(
        owner
            .slots
            .values()
            .all(|slot| matches!(slot.state, SlotState::Retired | SlotState::Failed(_)))
    );
}

#[test]
fn reacquisition_keeps_both_original_services_and_hidden_requests() {
    let (dir, mut owner, keys, count) = fixture(2);
    let first = owner.acquire_workspace(keys[0].clone()).unwrap();
    assert_eq!(owner.acquire_workspace(keys[0].clone()).unwrap(), first);
    let (binding_a, handle_a) = ready(&mut owner, &first);
    drop(handle_a.snapshot_subscribe(vec![], None).unwrap());
    let original = handle_a
        .query(Query::DiscoverSessions {
            workspace: keys[0].clone(),
        })
        .unwrap();
    let request_id = original.id().clone();
    let second = owner.acquire_workspace(keys[1].clone()).unwrap();
    let (binding_b, _) = ready(&mut owner, &second);
    assert_ne!(binding_a.service(), binding_b.service());
    let (returned, _) = ready(&mut owner, &first);
    assert_eq!(returned.service(), binding_a.service());
    assert_eq!(original.id(), &request_id);
    assert!(
        matches!(original.wait_timeout(Duration::from_secs(2)).unwrap(), RequestPoll::Ready(Ok(QueryResult::Sessions(ref sessions))) if sessions.is_empty())
    );
    assert_eq!(count.load(Ordering::SeqCst), 2);
    let added = dir.path().join("added-project");
    std::fs::create_dir(&added).unwrap();
    let RequestPoll::Ready(Ok(CommandResult::ProjectRegistered(project))) = handle_a
        .command(Command::RegisterProject {
            root: added,
            display_name: "Added".into(),
            description: None,
        })
        .unwrap()
        .wait_timeout(Duration::from_secs(2))
        .unwrap()
    else {
        panic!("registration did not settle");
    };
    assert!(owner.registry.snapshot().projects.contains(&project));
    let SlotState::Ready(host_b) = &owner.slots[&keys[1]].state else {
        panic!("ready slot lost");
    };
    assert!(
        host_b
            .shared_registry
            .as_ref()
            .unwrap()
            .snapshot()
            .projects
            .contains(&project)
    );
    assert_eq!(
        host_b.session_root_override,
        Some(dir.path().join("sessions"))
    );
    assert_eq!(host_b.generation(), owner.generation());
    cleanup(&mut owner);
}

#[test]
fn refused_capacity_foreign_and_exhausted_tokens_leave_original_scope_intact() {
    let (_dir, mut owner, keys, count) = fixture(1);
    let foreign = WorkspaceKey {
        backend: BackendId::parse("foreign-owner").unwrap(),
        workspace: keys[0].workspace.clone(),
    };
    assert_eq!(
        owner.acquire_workspace(foreign).unwrap_err().code,
        ErrorCode::WrongBackend
    );
    let token = owner.acquire_workspace(keys[0].clone()).unwrap();
    let (binding, _) = ready(&mut owner, &token);
    assert_eq!(
        owner.acquire_workspace(keys[1].clone()).unwrap_err().code,
        ErrorCode::Busy
    );
    let mut wrong_owner = token.clone();
    wrong_owner.owner += 1;
    assert!(
        matches!(owner.poll_workspace(&wrong_owner), Err(error) if error.code == ErrorCode::StaleService)
    );
    let mut stale = token.clone();
    stale.sequence += 1;
    assert!(
        matches!(owner.poll_workspace(&stale), Err(error) if error.code == ErrorCode::StaleRevision)
    );
    owner.capacity = NonZeroUsize::new(2).unwrap();
    owner.sequence = u64::MAX;
    assert_eq!(
        owner.acquire_workspace(keys[1].clone()).unwrap_err().code,
        ErrorCode::Closed
    );
    assert_eq!(owner.acquire_workspace(keys[0].clone()).unwrap(), token);
    assert_eq!(ready(&mut owner, &token).0.service(), binding.service());
    assert_eq!(count.load(Ordering::SeqCst), 1);
    cleanup(&mut owner);
}

#[test]
fn missing_workspace_settles_as_the_original_failure_without_new_composition() {
    let (dir, mut owner, keys, count) = fixture(1);
    std::fs::remove_dir(dir.path().join("project-0")).unwrap();
    let token = owner.acquire_workspace(keys[0].clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let error = loop {
        match owner.poll_workspace(&token).unwrap() {
            WorkspaceAcquirePoll::Pending => assert!(Instant::now() < deadline),
            WorkspaceAcquirePoll::Failed(error) => break error,
            WorkspaceAcquirePoll::Ready { .. } => panic!("missing workspace cannot become ready"),
        }
        thread::sleep(Duration::from_millis(2));
    };
    assert_eq!(owner.acquire_workspace(keys[0].clone()).unwrap(), token);
    assert!(
        matches!(owner.poll_workspace(&token).unwrap(), WorkspaceAcquirePoll::Failed(repeated) if repeated == error)
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);
    cleanup(&mut owner);
}

struct ReleaseGate(Arc<(Mutex<bool>, Condvar)>);
impl Drop for ReleaseGate {
    fn drop(&mut self) {
        *self
            .0
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.0.1.notify_all();
    }
}

#[test]
fn native_admission_hold_is_exact_cancellable_and_keeps_original_shutdown_deadline() {
    let (_dir, mut owner, keys, count) = fixture(2);
    let a = owner.acquire_workspace(keys[0].clone()).unwrap();
    let b = owner.acquire_workspace(keys[1].clone()).unwrap();
    ready(&mut owner, &a);
    let (_, handle_b) = ready(&mut owner, &b);
    let before = handle_b.snapshot_subscribe(Vec::new(), None).unwrap();
    let compositions = count.load(Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(7);
    let first = owner.hold_shutdown_admission(deadline).unwrap();
    assert_eq!(owner.hold_shutdown_admission(deadline).unwrap(), first);
    assert!(
        owner
            .hold_shutdown_admission(deadline + Duration::from_secs(1))
            .is_err()
    );
    assert_eq!(
        owner.acquire_workspace(keys[1].clone()).unwrap_err().code,
        ErrorCode::Closed
    );
    assert_eq!(
        handle_b
            .snapshot_subscribe(Vec::new(), None)
            .unwrap()
            .snapshot
            .cursor
            .service,
        before.snapshot.cursor.service
    );
    assert_eq!(count.load(Ordering::SeqCst), compositions);
    let (_foreign_dir, mut foreign, _, _) = fixture(1);
    let foreign_token = foreign.hold_shutdown_admission(deadline).unwrap();
    assert!(!owner.cancel_shutdown_admission(&foreign_token));
    assert!(owner.cancel_shutdown_admission(&first));
    assert_eq!(owner.acquire_workspace(keys[1].clone()).unwrap(), b);
    let second = owner.hold_shutdown_admission(deadline).unwrap();
    assert_ne!(first, second);
    assert!(!owner.cancel_shutdown_admission(&first));
    owner
        .begin_shutdown_until(deadline + Duration::from_secs(30))
        .unwrap();
    assert_eq!(owner.shutdown.as_ref().unwrap().deadline, deadline);
    assert!(!owner.cancel_shutdown_admission(&second));
    cleanup(&mut owner);
    cleanup(&mut foreign);
}

#[test]
fn unselected_registration_and_scoped_retirement_preserve_shared_authority_and_other_scope() {
    let (dir, mut owner, keys, _) = fixture(2);
    let root = dir.path().join("first-unselected");
    std::fs::create_dir(&root).unwrap();
    let registry = owner.registry();
    registry
        .register_project(root, "First".into(), None)
        .unwrap();
    assert_eq!(
        registry.snapshot().projects,
        owner.registry().snapshot().projects
    );
    assert_eq!(
        registry.snapshot().workspaces,
        owner.registry().snapshot().workspaces
    );
    let a = owner.acquire_workspace(keys[0].clone()).unwrap();
    let b = owner.acquire_workspace(keys[1].clone()).unwrap();
    let (old_a, _) = ready(&mut owner, &a);
    let (original_b, handle_b) = ready(&mut owner, &b);
    let deadline = Instant::now() + Duration::from_secs(2);
    owner.begin_workspace_retirement(&a, deadline).unwrap();
    owner
        .begin_workspace_retirement(&a, deadline + Duration::from_secs(60))
        .unwrap();
    assert_eq!(
        owner.slots[&keys[0]].retirement.as_ref().unwrap().deadline,
        deadline
    );
    loop {
        match owner.poll_workspace_retirement(&a).unwrap() {
            OwnerShutdownPoll::Complete => break,
            OwnerShutdownPoll::Failed(error) => panic!("{error}"),
            OwnerShutdownPoll::Pending => assert!(Instant::now() < deadline),
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(ready(&mut owner, &b).0, original_b);
    assert!(matches!(
        handle_b
            .query(Query::Registry)
            .unwrap()
            .wait_timeout(Duration::from_secs(2))
            .unwrap(),
        RequestPoll::Ready(Ok(QueryResult::Registry(_)))
    ));
    let replacement = owner.acquire_workspace(keys[0].clone()).unwrap();
    assert_ne!(a, replacement);
    assert_ne!(ready(&mut owner, &replacement).0.service(), old_a.service());
    assert!(
        matches!(owner.poll_workspace_retirement(&a), Err(error) if error.code == ErrorCode::StaleRevision)
    );
    assert_eq!(
        owner.acquire_workspace(keys[0].clone()).unwrap(),
        replacement
    );
    cleanup(&mut owner);
}

#[test]
fn shutdown_retains_late_composition_and_does_not_renew_its_shared_deadline() {
    let (_dir, mut owner, keys, _) = fixture(2);
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let release = ReleaseGate(Arc::clone(&gate));
    let entered = Arc::new(AtomicUsize::new(0));
    let entering = Arc::clone(&entered);
    owner.runtime_dependencies = RuntimeDependencies::new(
        move || {
            entering.fetch_add(1, Ordering::SeqCst);
            let mut opened = gate.0.lock().unwrap();
            while !*opened {
                opened = gate.1.wait(opened).unwrap();
            }
            Box::new(DormantRuntime)
        },
        Arc::new(|_| panic!("composition cannot read SDK")),
    );
    let token = owner.acquire_workspace(keys[0].clone()).unwrap();
    let waiting = Instant::now() + Duration::from_secs(2);
    while entered.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < waiting);
        thread::sleep(Duration::from_millis(2));
    }
    owner.begin_shutdown(Duration::from_millis(30)).unwrap();
    let deadline = owner.shutdown.as_ref().unwrap().deadline;
    owner.begin_shutdown(Duration::from_secs(60)).unwrap();
    assert_eq!(owner.shutdown.as_ref().unwrap().deadline, deadline);
    assert_eq!(
        owner.acquire_workspace(keys[1].clone()).unwrap_err().code,
        ErrorCode::Closed
    );
    assert!(matches!(owner.poll_workspace(&token), Err(error) if error.code == ErrorCode::Closed));
    thread::sleep(Duration::from_millis(40));
    assert!(
        matches!(owner.poll_shutdown().unwrap(), OwnerShutdownPoll::Failed(error) if error.code == ErrorCode::DeadlineExceeded)
    );
    assert!(owner.shutdown_workers_pending());
    drop(release);
    let waiting = Instant::now() + Duration::from_secs(2);
    while owner.shutdown_workers_pending() {
        assert!(matches!(
            owner.poll_shutdown().unwrap(),
            OwnerShutdownPoll::Failed(_)
        ));
        assert!(
            Instant::now() < waiting,
            "late physical worker must be joined"
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        owner
            .slots
            .values()
            .all(|slot| matches!(slot.state, SlotState::Retired))
    );
    assert_eq!(owner.shutdown.as_ref().unwrap().deadline, deadline);
    assert_eq!(entered.load(Ordering::SeqCst), 1);
}

#[test]
fn project_settings_reader_uses_captured_policy_without_acquiring_workspace_or_session() {
    let (dir, mut owner, _, runtime_count) = fixture(2);
    let roots = Arc::new(Mutex::new(Vec::new()));
    let read_roots = roots.clone();
    owner.runtime_dependencies = RuntimeDependencies::new(
        || Box::new(DormantRuntime),
        Arc::new(move |root| {
            read_roots.lock().unwrap().push(root.to_path_buf());
            Ok(octarium_agent_protocol::ModelCatalog {
                models: vec![],
                capabilities: vec![],
                default: octarium_agent_protocol::ModelDefaults {
                    model: None,
                    thinking: None,
                },
                session_options: Vec::new(),
            })
        }),
    );
    let before = owner.registry.snapshot();
    let reader = owner.project_settings_reader();
    let root = dir.path().join("project-1");
    reader(&root).unwrap();
    assert_eq!(*roots.lock().unwrap(), vec![root]);
    assert!(reader(&dir.path().join("unregistered")).is_err());
    assert_eq!(
        roots.lock().unwrap().len(),
        1,
        "unregistered roots cannot invoke the reader"
    );
    assert_eq!(runtime_count.load(Ordering::SeqCst), 0);
    assert!(owner.workspace_tokens().is_empty());
    let after = owner.registry.snapshot();
    assert_eq!(before.projects, after.projects);
    assert_eq!(before.workspaces, after.workspaces);
    assert!(!dir.path().join("sessions").exists());
}

mod neutral;
mod provisioning;
