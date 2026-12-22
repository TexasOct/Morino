//! Project preference and fresh-session ownership share the registry commit.
use octarium_agent_protocol::AgentKey;
use octarium_agents::{
    AgentDirectory,
    test_support::{Fixture, Trace, fixture, registry},
};
use octarium_store::persistence::BackendState;

use super::*;

struct AgentCreationHarness {
    fixture: Fixture,
    backend: LocalBackend,
    worker: FixtureWorker,
    directory: AgentDirectory,
    trace: Arc<Mutex<RuntimeTrace>>,
    agent_trace: Arc<Trace>,
}

fn agent_creation_harness() -> AgentCreationHarness {
    harness_with_fixture(fixture())
}

fn harness_with_fixture(fixture: Fixture) -> AgentCreationHarness {
    let agent_trace = Arc::new(Trace::default());
    let directory = AgentDirectory::new(registry(&agent_trace, [&[], &[]]), AgentKey::new("first"))
        .unwrap()
        .scoped(fixture.registry.clone(), fixture.workspace.clone());
    let catalog = directory.composite_catalog();
    let jobs: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
    let trace = Arc::new(Mutex::new(RuntimeTrace::default()));
    // Only runtime orchestration is fake. Agent selection, durable ownership,
    // catalog routing and the registry use their production implementations.
    let runtime = RuntimeService::with_catalog_runtime(
        super::super::allocate_service_id(fixture.workspace.backend.clone()),
        FakeRuntime {
            trace: trace.clone(),
            ..Default::default()
        },
        WorkerSpawner::queued(jobs.clone()),
        fixture.root.clone(),
        catalog.clone(),
    )
    .with_agent_directory(Some(Arc::new(directory.clone())))
    .with_opening_executor(WorkerSpawner::queued(jobs.clone()))
    .with_discovery_executor(WorkerSpawner::queued(jobs.clone()));
    let files = FileServiceAdapter::new(
        WorkspaceService::for_workspace(
            fixture.project.as_path(),
            fixture.workspace.workspace.clone(),
        )
        .unwrap(),
        fixture.workspace.clone(),
    );
    let config = LocalBackendConfig {
        backend_id: fixture.workspace.backend.clone(),
        workspace: fixture.workspace.clone(),
        offline_reader: Arc::new(move |workspace| {
            catalog
                .model_catalog(workspace)
                .map_err(|error| error.to_string())
        }),
        capabilities: octarium_api::Capabilities {
            sessions: true,
            settings: true,
            extensions: true,
            files: true,
            file_save: true,
            workspace_registry: true,
            request_capacity: std::num::NonZeroUsize::new(REQUEST_CAPACITY).unwrap(),
            subscription_capacity: std::num::NonZeroUsize::new(256).unwrap(),
            lifetime: octarium_api::LocalLifetimePolicy::desktop(),
        },
    };
    let (backend, inner) = LocalBackend::new(config, runtime, files, fixture.registry.clone());
    AgentCreationHarness {
        fixture,
        backend,
        worker: FixtureWorker { inner, jobs },
        directory,
        trace,
        agent_trace,
    }
}

impl AgentCreationHarness {
    fn registry_path(&self) -> std::path::PathBuf {
        self.fixture
            .paths
            .backend_registry_path(&self.fixture.registry.key().generation)
    }

    fn document(&self) -> BackendState {
        crate::persistence::read_generation_backend_state(
            &self.fixture.paths,
            &self.fixture.registry.key().generation,
        )
        .unwrap()
        .unwrap()
    }

    fn snapshot(&self) -> octarium_api::snapshots::BackendSnapshot {
        self.backend
            .snapshot_subscribe(
                vec![octarium_api::identity::ResourceKey::Workspace(
                    self.fixture.workspace.clone(),
                )],
                None,
            )
            .unwrap()
            .snapshot
    }

    fn assert_no_runtime_work(&self) {
        let trace = self.trace.lock().unwrap();
        assert_eq!(trace.start_calls, 0);
        assert!(trace.starts.is_empty());
        assert!(trace.commands.is_empty());
        assert!(self.agent_trace.launches.lock().unwrap().is_empty());
    }
}

#[test]
fn composer_survives_worker_and_registry_restart_without_leaking_between_tabs() {
    use octarium_api::commands::{
        SessionInitialState, SessionOpenSource, SettingsIntent, ThinkingChoice,
    };
    use octarium_domain::session::settings::{SessionOption, SessionOptionChange};

    let mut h = agent_creation_harness();
    let initial = SessionInitialState {
        options: vec![SessionOptionChange::new("mode", "plan")],
        ..Default::default()
    };
    let octarium_api::CommandResult::SessionCreated(key) = h
        .worker
        .create_session_initialized(h.fixture.workspace.clone(), initial)
        .unwrap()
    else {
        panic!("expected session")
    };
    h.worker.settle_opening();
    assert_eq!(
        h.document().session_composer[&key.session].options[0].value,
        "plan"
    );
    let model = h.snapshot().sessions[0].settings.models[0].identity.clone();
    h.worker
        .settings(key.clone(), SettingsIntent::Model(model))
        .unwrap();
    h.worker
        .settings(
            key.clone(),
            SettingsIntent::Thinking(ThinkingChoice("off".into())),
        )
        .unwrap();
    h.worker
        .state
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .catalog_options
        .push(SessionOption::boolean("fast", "Fast", false));
    h.worker
        .settings(
            key.clone(),
            SettingsIntent::Option(SessionOptionChange::new("fast", "true")),
        )
        .unwrap();
    let saved = h.document().session_composer[&key.session].clone();
    assert_eq!(saved.options.len(), 2);
    assert!(
        h.worker
            .settings(
                key.clone(),
                SettingsIntent::Option(SessionOptionChange::new("fast", "bad"))
            )
            .is_err()
    );
    assert_eq!(h.document().session_composer[&key.session], saved);
    h.assert_no_runtime_work();

    let AgentCreationHarness { mut fixture, .. } = h;
    fixture.registry = WorkspaceRegistryAdapter::open_published(
        fixture.paths.clone(),
        fixture.registry.key().generation.clone(),
        fixture.workspace.backend.clone(),
    )
    .unwrap();
    let mut h = harness_with_fixture(fixture);
    h.worker
        .open_session_initialized(
            key.clone(),
            SessionOpenSource::Pathless,
            h.fixture.root.clone(),
            SessionInitialState {
                thinking: Some(ThinkingChoice("low".into())),
                options: vec![SessionOptionChange::new("mode", "other")],
                ..Default::default()
            },
        )
        .unwrap();
    h.worker.settle_opening();
    let settings = &h.worker.state.sessions.sessions[&key.session].settings;
    assert_eq!(settings.composer_settings(), saved);
    assert_eq!(
        settings.displayed().unwrap().model.as_ref().unwrap().name,
        "first"
    );
    let selection = h.worker.startup_selection(&key.session);
    assert_eq!(selection.model.unwrap().id, "first-model");
    assert_eq!(
        selection.thinking,
        Some(octarium_agent_protocol::ThinkingLevel::Off)
    );
    assert_eq!(selection.options, saved.options);
    let octarium_api::CommandResult::SessionCreated(other) = h
        .worker
        .create_session_initialized(h.fixture.workspace.clone(), Default::default())
        .unwrap()
    else {
        panic!("expected another session")
    };
    h.worker.settle_opening();
    assert!(!h.document().session_composer.contains_key(&other.session));
    assert!(
        h.worker
            .startup_selection(&other.session)
            .options
            .is_empty()
    );
    h.assert_no_runtime_work();
}

#[test]
fn draft_agent_switch_preserves_session_and_reloads_its_catalog_before_prompt() {
    use octarium_api::{
        commands::{PromptMode, SettingsIntent},
        snapshots::SettingAction,
    };

    let mut h = agent_creation_harness();
    let handle = h
        .backend
        .command(Command::CreateSession {
            workspace: h.fixture.workspace.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionCreated(key))) =
        handle.try_poll().unwrap()
    else {
        panic!("expected fresh session")
    };
    let before = h.document();
    let observed = h.snapshot();
    let original = &observed.sessions[0];
    assert_eq!(original.settings.agent.as_deref(), Some("first"));
    assert_eq!(original.settings.models[0].identity.provider, "first");
    let assert_thinking = |snapshot: &octarium_api::snapshots::SessionSnapshot, chosen: &str| {
        let control = snapshot.settings.controls.thinking.as_ref().unwrap();
        let levels: Vec<_> = control
            .choices
            .iter()
            .filter_map(|choice| {
                let SettingAction::Settings(SettingsIntent::Thinking(level)) = &choice.action
                else {
                    return None;
                };
                Some((level.0.as_str(), choice.selected))
            })
            .collect();
        assert_eq!(levels, [("off", false), (chosen, true)]);
    };
    assert_thinking(original, "low");
    let advertised = |snapshot: &octarium_api::snapshots::SessionSnapshot| -> SettingsIntent {
        let option = snapshot
            .settings
            .controls
            .agent
            .as_ref()
            .unwrap()
            .choices
            .iter()
            .find(|option| option.enabled)
            .unwrap();
        let SettingAction::Settings(intent) = &option.action else {
            panic!("expected settings action")
        };
        intent.clone()
    };
    h.worker
        .settings(
            key.clone(),
            SettingsIntent::Thinking(octarium_api::commands::ThinkingChoice("off".into())),
        )
        .unwrap();
    let previous = h.document().session_composer[&key.session].clone();
    let stale = advertised(original);
    let handle = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: stale.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Ok(octarium_api::CommandResult::Applied { .. }))
    ));
    let committed = h.document();
    assert!(!committed.session_composer.contains_key(&key.session));
    assert!(
        h.fixture
            .registry
            .set_session_composer(&key.session, before.session_epochs[&key.session], previous,)
            .is_err()
    );
    assert_eq!(committed.project_agents, before.project_agents);
    assert_eq!(
        committed.workspaces[&key.workspace.workspace].session_ids,
        before.workspaces[&key.workspace.workspace].session_ids
    );
    assert_eq!(committed.session_agents[&key.session], "second");
    assert_ne!(
        committed.session_epochs[&key.session],
        before.session_epochs[&key.session]
    );
    let observed = h.snapshot();
    assert_eq!(observed.sessions.len(), 1);
    let switched = &observed.sessions[0];
    assert_eq!(switched.key, key);
    assert_eq!(
        switched.opening.as_ref().unwrap().incarnation,
        original.opening.as_ref().unwrap().incarnation
    );
    assert_eq!(switched.settings.agent.as_deref(), Some("second"));
    assert_eq!(switched.settings.models[0].identity.provider, "second");
    assert_thinking(switched, "high");
    let switch_back = advertised(switched);
    assert!(h.worker.settings(key.clone(), stale).is_err());
    h.assert_no_runtime_work();

    let _prompt = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "first message".into(),
            mode: PromptMode::Prompt,
        })
        .unwrap();
    h.worker.run_once();
    assert!(h.snapshot().sessions[0].settings.controls.agent.is_none());
    assert!(h.worker.settings(key.clone(), switch_back).is_err());
    assert_eq!(h.directory.key(&key.session).unwrap().as_str(), "second");
}

#[test]
fn atomic_agent_creation_commits_default_owner_and_membership_once_without_starting() {
    let mut h = agent_creation_harness();
    let old = SessionId::new("already-bound");
    h.fixture
        .registry
        .bind_session_launch(
            &h.fixture.workspace.workspace,
            old.clone(),
            Some("first"),
            "first",
        )
        .unwrap();
    let before = h.document();
    let handle = h
        .backend
        .command(Command::CreateSessionWithProjectAgent {
            workspace: h.fixture.workspace.clone(),
            agent: "second".into(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionCreated(key))) =
        handle.try_poll().unwrap()
    else {
        panic!(
            "expected the original atomic creation receipt: {:?}",
            handle.try_poll()
        );
    };
    assert_eq!(key.workspace, h.fixture.workspace);
    let committed = h.document();
    assert_eq!(committed.revision, before.revision + 1);
    assert_eq!(committed.project_agents[&h.fixture.project], "second");
    assert_eq!(committed.session_agents[&key.session], "second");
    assert_eq!(committed.session_agents[&old], "first");
    assert_eq!(committed.session_epochs[&key.session], committed.revision);
    assert!(
        committed.workspaces[&h.fixture.workspace.workspace]
            .session_ids
            .contains(&key.session)
    );
    assert_eq!(h.directory.key(&key.session).unwrap().as_str(), "second");
    let registry_key = h.fixture.registry.key();
    let reopened = WorkspaceRegistryAdapter::open_published(
        h.fixture.paths.clone(),
        registry_key.generation.clone(),
        registry_key.backend_id.clone(),
    )
    .unwrap();
    assert_eq!(
        reopened.project_agent(&h.fixture.project, "first").unwrap(),
        "second"
    );
    assert_eq!(
        reopened
            .session_agent(&h.fixture.workspace.workspace, &key.session, "first")
            .unwrap()
            .as_deref(),
        Some("second")
    );
    let snapshot = h
        .backend
        .snapshot_subscribe(
            vec![octarium_api::identity::ResourceKey::Workspace(
                h.fixture.workspace.clone(),
            )],
            None,
        )
        .unwrap()
        .snapshot;
    assert_eq!(
        snapshot
            .sessions
            .iter()
            .find(|session| session.key == key)
            .unwrap()
            .settings
            .agent
            .as_deref(),
        Some("second")
    );
    h.assert_no_runtime_work();

    // Ordinary initialized creation binds its agent without changing the default.
    let ordinary = h
        .backend
        .command(Command::CreateSessionInitialized {
            workspace: h.fixture.workspace.clone(),
            initial: octarium_api::commands::SessionInitialState {
                agent: Some("first".into()),
                ..Default::default()
            },
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionCreated(ordinary))) =
        ordinary.try_poll().unwrap()
    else {
        panic!("ordinary creation");
    };
    assert_eq!(h.document().project_agents[&h.fixture.project], "second");
    assert_eq!(
        h.directory.key(&ordinary.session).unwrap().as_str(),
        "first"
    );
    h.assert_no_runtime_work();
}

#[test]
fn atomic_agent_creation_refuses_before_any_partial_default_or_session_publication() {
    let mut h = agent_creation_harness();
    for missing_workspace in [false, true] {
        if missing_workspace {
            h.fixture
                .registry
                .remove_workspace(&h.fixture.workspace.workspace)
                .unwrap();
        }
        let before = fs::read(h.registry_path()).unwrap();
        let handle = h
            .backend
            .command(Command::CreateSessionWithProjectAgent {
                workspace: h.fixture.workspace.clone(),
                agent: if missing_workspace {
                    "second"
                } else {
                    "not-registered"
                }
                .into(),
            })
            .unwrap();
        h.worker.run_once();
        let RequestPoll::Ready(Err(error)) = handle.try_poll().unwrap() else {
            panic!("creation must refuse");
        };
        assert_eq!(
            error.code,
            if missing_workspace {
                ErrorCode::NotFound
            } else {
                ErrorCode::Unsupported
            }
        );
        assert_eq!(fs::read(h.registry_path()).unwrap(), before);
        assert!(
            h.backend
                .snapshot_subscribe(
                    vec![octarium_api::identity::ResourceKey::Workspace(
                        h.fixture.workspace.clone()
                    )],
                    None
                )
                .unwrap()
                .snapshot
                .sessions
                .is_empty()
        );
        assert!(h.worker.state.sessions.is_empty());
        h.assert_no_runtime_work();
    }
}

struct SessionDiscoveredProfile;
impl octarium_agent_protocol::AgentProfile for SessionDiscoveredProfile {
    fn identity(&self) -> octarium_agent_protocol::AgentIdentity {
        octarium_agent_protocol::AgentIdentity {
            key: AgentKey::new("pi"),
            display_name: "Session discovered".into(),
            version: Default::default(),
        }
    }
    fn capabilities(&self) -> octarium_agent_protocol::AgentCapabilities {
        octarium_agent_protocol::AgentCapabilities::none()
    }
    fn settings_discovery(&self) -> octarium_agent_protocol::SettingsDiscovery {
        octarium_agent_protocol::SettingsDiscovery::Session
    }
}

#[test]
fn creating_a_session_for_a_session_discovered_agent_attaches_without_a_connect_command() {
    let mut h =
        harness_with_agent_policy(None, None, None, None, Arc::new(SessionDiscoveredProfile));
    let create = h
        .backend
        .command(Command::CreateSession {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionCreated(_))) =
        create.try_poll().unwrap()
    else {
        panic!("expected the creation receipt");
    };
    h.run_jobs();
    assert_eq!(
        h.trace.lock().unwrap().start_calls,
        1,
        "creating a session for a live-settings agent must attach it"
    );
}
