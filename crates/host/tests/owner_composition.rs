//! Composition tests: durable agent bindings survive owner admission and
//! shutdown without constructing a runtime. The fakes they compose live with
//! `octarium-agents` behind its `test-support` feature.
#[path = "owner_composition/discovery_retention.rs"]
mod discovery_retention;

use std::{num::NonZeroUsize, sync::Arc, time::Duration};

use octarium_agent_protocol::AgentKey;
use octarium_agents::test_support::{Trace, fixture, registry};
use octarium_api::{
    Command, CommandResult, ErrorCode, Query, QueryResult, RequestPoll, SessionKey,
    commands::{SessionInitialState, SessionOpenSource},
};
use octarium_domain::SessionId;

use octarium_host::{
    LocalBackendOwner, OwnerShutdownPoll, RuntimeDependencies, WorkspaceAcquirePoll,
};

#[test]
fn owner_creates_durable_agent_bound_sessions_without_constructing_runtime() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let dependencies =
        RuntimeDependencies::from_registry(registry(&trace, [&[], &[]]), AgentKey::new("first"))
            .unwrap();
    let mut owner = LocalBackendOwner::open(
        &f.store,
        &f.drafts,
        None,
        dependencies,
        NonZeroUsize::new(2).unwrap(),
    )
    .unwrap();
    let token = owner.acquire_workspace(f.workspace.clone()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let handle = loop {
        match owner.poll_workspace(&token).unwrap() {
            WorkspaceAcquirePoll::Ready { handle, .. } => break handle,
            WorkspaceAcquirePoll::Pending => {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            WorkspaceAcquirePoll::Failed(error) => panic!("{error}"),
        }
    };
    let admit = |command: Command| {
        let until = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            match handle.command(command.clone()) {
                Ok(request) => break request,
                Err(error) if error.code == ErrorCode::Busy => {
                    assert!(std::time::Instant::now() < until);
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(error) => panic!("{error}"),
            }
        }
    };
    let command = |command| match admit(command).wait_timeout(Duration::from_secs(3)).unwrap() {
        RequestPoll::Ready(Ok(result)) => result,
        result => panic!("{result:?}"),
    };
    let refused = SessionKey {
        workspace: f.workspace.clone(),
        session: SessionId::new("refused-source"),
    };
    let result = admit(Command::OpenSessionInitialized {
        session: refused.clone(),
        source: SessionOpenSource::SavedFile(f.root.join("foreign-source")),
        workspace_root: f.root.clone(),
        initial: SessionInitialState {
            agent: Some("second".into()),
            ..Default::default()
        },
    })
    .wait_timeout(Duration::from_secs(3))
    .unwrap();
    assert!(
        matches!(result, RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Unsupported)
    );
    assert!(
        owner
            .registry()
            .session_agent(&f.workspace.workspace, &refused.session, "first")
            .unwrap()
            .is_none(),
        "a refused source must not acquire durable ownership"
    );
    let CommandResult::SessionCreated(second) = command(Command::CreateSessionInitialized {
        workspace: f.workspace.clone(),
        initial: SessionInitialState {
            agent: Some("second".into()),
            ..Default::default()
        },
    }) else {
        panic!("created")
    };
    command(Command::SetProjectAgent {
        project: f.project.clone(),
        agent: "first".into(),
    });
    let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) = handle
        .query(Query::Session {
            session: second.clone(),
        })
        .unwrap()
        .wait_timeout(Duration::from_secs(3))
        .unwrap()
    else {
        panic!("snapshot")
    };
    assert_eq!(snapshot.settings.agent.as_deref(), Some("second"));
    assert_eq!(snapshot.settings.project_agent.as_deref(), Some("first"));
    let read = owner.project_agent_settings_reader();
    assert_eq!(
        read(f.project.clone(), Some("second".into()))
            .unwrap()
            .settings
            .models[0]
            .identity
            .provider,
        "second"
    );
    assert_eq!(
        owner.project_settings_reader()(&f.root).unwrap().models[0].provider,
        "first",
        "catalog reads never mutate the project default"
    );
    owner.project_agent_selection()(f.project.clone(), "second".into()).unwrap();
    assert_eq!(
        owner.project_settings_reader()(&f.root).unwrap().models[0].provider,
        "second"
    );
    let persisted: octarium_store::persistence::BackendStateV2 = serde_json::from_slice(
        &std::fs::read(owner.paths().backend_state_path(owner.generation())).unwrap(),
    )
    .unwrap();
    assert_eq!(
        persisted
            .session_agents
            .get(&second.session)
            .map(String::as_str),
        Some("second")
    );
    assert!(trace.launches.lock().unwrap().is_empty());
    owner.begin_shutdown(Duration::from_secs(3)).unwrap();
    loop {
        match owner.poll_shutdown().unwrap() {
            OwnerShutdownPoll::Complete => break,
            OwnerShutdownPoll::Pending => {
                assert!(std::time::Instant::now() < deadline + Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(2));
            }
            OwnerShutdownPoll::Failed(error) => panic!("{error}"),
        }
    }
}
