use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use super::super::*;
use crate::domain::SessionId;
use crate::runtime::RuntimeCommandError;
use crate::runtime::RuntimeStatus;
use crate::runtime::RuntimeStopOutcome;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

struct ObservedRuntime;

impl RuntimeAdapter for ObservedRuntime {
    fn status(&self, _: &SessionId) -> RuntimeStatus {
        RuntimeStatus::NotRunning
    }
    fn start(
        &mut self,
        _request: octarium_agent_protocol::AgentLaunchRequest,
    ) -> Result<octarium_agent_protocol::AgentStartResult, octarium_agent_protocol::AgentStartError>
    {
        panic!("construction control must not start a session")
    }
    fn send(
        &mut self,
        _: &SessionId,
        _: octarium_agent_protocol::SessionIntent,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        panic!("construction control must not deliver a command")
    }
    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: octarium_agent_protocol::ExtensionReply,
    ) -> Result<(), RuntimeCommandError> {
        panic!("construction control must not deliver an extension response")
    }
    fn stop(&mut self, _: &SessionId, _: Duration) -> RuntimeStopOutcome {
        panic!("construction control owns no runtime lease")
    }
    fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
        let events: Vec<crate::pi::process::RuntimeEvent> = Vec::new();
        events.into_iter().map(Into::into).collect()
    }
}

#[test]
fn services_keep_lazy_dependencies_and_forward_them_to_actual_scoped_host() {
    exercise_services_dependencies(false, false);
}

#[test]
fn services_clone_opening_executor_is_lazy_and_controls_public_discovery() {
    exercise_services_dependencies(true, false);
}

#[test]
fn services_clone_discovery_executor_controls_public_discovery() {
    exercise_services_dependencies(true, true);
}

fn exercise_services_dependencies(controlled: bool, separate_discovery: bool) {
    use crate::{
        domain::workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId},
        persistence::UiStateV3,
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let project = ProjectId::from_persisted_path(&root).unwrap();
    let workspace = WorkspaceId::parse("services-injected").unwrap();
    let mut state = UiStateV3::default();
    state.project_order.push(project.clone());
    state.projects.insert(
        project.clone(),
        ProjectMetadata {
            id: project.clone(),
            display_name: "Injected".into(),
            description: None,
        },
    );
    state.workspace_order.push(workspace.clone());
    state.workspaces.insert(
        workspace.clone(),
        WorkspaceDefinition {
            id: workspace.clone(),
            project_id: project,
            checkout: None,
            name: "Injected".into(),
            session_ids: vec![],
        },
    );
    state.snapshots.insert(
        workspace.clone(),
        crate::workspaces::dock::WorkspaceSnapshot::for_workspace(workspace.clone(), &root),
    );
    let count = Arc::new(AtomicUsize::new(0));
    let called = Arc::clone(&count);
    let reader = Arc::new(AtomicUsize::new(0));
    let read = Arc::clone(&reader);
    let sessions = directory.path().join("captured/../sessions");
    let jobs = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::<
        crate::sessions::service::WorkerJob,
    >::new()));
    let queue = jobs.clone();
    let executor =
        crate::sessions::WorkerSpawner::new(move |job| queue.lock().unwrap().push_back(job));
    let mut services = AppServices::from_config_with_runtime_dependencies(
        StartupConfig {
            session_root_override: Some(sessions.clone()),
            metadata_path: directory.path().join("metadata.json"),
        },
        {
            let dependencies = RuntimeDependencies::new(
                move || {
                    called.fetch_add(1, Ordering::SeqCst);
                    Box::new(ObservedRuntime)
                },
                Arc::new(move |_| {
                    read.fetch_add(1, Ordering::SeqCst);
                    Err("isolated reader".into())
                }),
            );
            if separate_discovery {
                dependencies
                    .with_opening_executor(crate::sessions::WorkerSpawner::new(|_| {
                        panic!("discovery entered opening executor")
                    }))
                    .with_discovery_executor(executor)
                    .clone()
            } else if controlled {
                dependencies.with_opening_executor(executor).clone()
            } else {
                dependencies
            }
        },
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(jobs.lock().unwrap().is_empty());
    services.metadata_store.save(&state).unwrap();
    let rollback = std::fs::read(services.metadata_store.path()).unwrap();
    let mut none = services.open_backend(None).unwrap();
    assert!(none.handle().is_none());
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let key = octarium_api::WorkspaceKey {
        backend: none.backend_id().clone(),
        workspace,
    };
    none.shutdown(Duration::from_secs(2)).unwrap();
    let mut host = services.open_backend(Some(key.clone())).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(host.workspace(), Some(&key));
    assert_eq!(
        host.handle().unwrap().identity(),
        host.service_id().unwrap()
    );
    let request = host
        .handle()
        .unwrap()
        .query(octarium_api::Query::DiscoverSessions { workspace: key })
        .unwrap();
    if controlled {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let job = loop {
            if let Some(job) = jobs.lock().unwrap().pop_front() {
                break job;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "actual host discovery dispatch"
            );
            std::thread::yield_now();
        };
        assert!(matches!(
            request.try_poll().unwrap(),
            octarium_api::RequestPoll::Pending
        ));
        std::thread::spawn(job).join().unwrap();
    }
    assert!(
        matches!(request.wait_timeout(Duration::from_secs(2)).unwrap(), octarium_api::RequestPoll::Ready(Ok(octarium_api::QueryResult::Sessions(records))) if records.is_empty())
    );
    assert_eq!(reader.load(Ordering::SeqCst), 0);
    assert_eq!(
        std::fs::read(services.metadata_store.path()).unwrap(),
        rollback
    );
    host.shutdown(Duration::from_secs(2)).unwrap();
    services
        .persistence
        .shutdown(Duration::from_secs(2))
        .unwrap();
}
