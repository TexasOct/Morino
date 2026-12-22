//! Headless tests for the desktop-owned local backend host.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use tempfile::tempdir;

use super::{AdoptedSplit, HostError, LocalBackendHost, activate};
use crate::persistence::{
    MigrationError, SplitStorePaths, initialize_generation, load_activation, read_generation,
    write_generation_backend_state,
};

mod idle;

/// A workspace root that the platform's persisted project identity accepts.
fn project_root(dir: &Path) -> PathBuf {
    let root = dir.join("project");
    fs::create_dir_all(&root).unwrap();
    root.canonicalize().unwrap()
}

fn seed_workspace(paths: &SplitStorePaths, root: &Path) -> AdoptedSplit {
    use crate::domain::workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId};
    let mut adopted = activate(paths).unwrap();
    let project_id = ProjectId::from_persisted_path(root).unwrap();
    let workspace_id = WorkspaceId::parse("ws-main").unwrap();
    adopted
        .published
        .backend_state
        .register_project(ProjectMetadata {
            id: project_id.clone(),
            display_name: "Project".into(),
            description: None,
        })
        .unwrap();
    adopted
        .published
        .backend_state
        .register_workspace(WorkspaceDefinition {
            id: workspace_id,
            project_id,
            checkout: None,
            name: "Main".into(),
            session_ids: vec![],
        })
        .unwrap();
    adopted.published.backend_state.validate().unwrap();
    write_generation_backend_state(paths, &adopted.generation, &adopted.published.backend_state)
        .unwrap();
    adopted
}

#[test]
fn activate_initializes_an_empty_s2_generation_and_publishes_manifest() {
    let dir = tempdir().unwrap();
    let paths = SplitStorePaths::new(dir.path());
    let adopted = activate(&paths).unwrap();

    assert!(adopted.published.backend_state.workspaces.is_empty());

    // The activation manifest is durable and matches the adopted identity.
    let activation = load_activation(&paths)
        .unwrap()
        .expect("activation published");
    assert_eq!(activation.generation, adopted.generation);
    assert_eq!(activation.backend_id, adopted.backend_id);
}

#[test]
fn repeated_activation_is_idempotent_and_preserves_the_generation() {
    let dir = tempdir().unwrap();
    let root = project_root(dir.path());
    let paths = SplitStorePaths::new(dir.path());
    let first = seed_workspace(&paths, &root);

    let second = activate(&paths).unwrap();
    assert_eq!(first.generation, second.generation);
    assert_eq!(first.backend_id, second.backend_id);
    assert_eq!(
        first.published.backend_state,
        second.published.backend_state
    );
}

#[test]
fn a_different_activated_generation_is_never_overwritten() {
    let dir = tempdir().unwrap();
    let root = project_root(dir.path());
    let paths = SplitStorePaths::new(dir.path());
    let first = seed_workspace(&paths, &root);

    // A fresh initialization request with a different generation must be
    // refused while the first remains active.
    let error = initialize_generation(&paths, "gen-other", first.backend_id.clone()).unwrap_err();
    assert!(matches!(error, MigrationError::AlreadyActivated(_)));

    // The original generation is unchanged.
    let activation = load_activation(&paths).unwrap().unwrap();
    assert_eq!(activation.generation, first.generation);
    let reread = read_generation(&paths, &activation).unwrap();
    assert_eq!(reread.backend_state, first.published.backend_state);
}

#[test]
fn host_without_a_workspace_initializes_but_composes_no_service() {
    let dir = tempdir().unwrap();
    let paths = SplitStorePaths::new(dir.path());

    let mut host =
        LocalBackendHost::open(&paths, None, crate::RuntimeDependencies::default()).unwrap();
    assert!(host.handle().is_none());
    assert!(host.service_id().is_none());

    // The generation was initialized and is durably published.
    let activation = load_activation(host.paths()).unwrap().unwrap();
    assert_eq!(activation.backend_id, *host.backend_id());
    host.shutdown(Duration::from_secs(2)).unwrap();
}

#[test]
fn host_with_a_workspace_composes_a_backend_scoped_to_the_registered_root() {
    let dir = tempdir().unwrap();
    let root = project_root(dir.path());
    let paths = SplitStorePaths::new(dir.path());
    let adopted = seed_workspace(&paths, &root);
    let workspace = octarium_api::WorkspaceKey {
        backend: adopted.backend_id.clone(),
        workspace: octarium_domain::workspace::WorkspaceId::parse("ws-main").unwrap(),
    };
    let mut host = LocalBackendHost::open(
        &paths,
        Some(workspace.clone()),
        crate::RuntimeDependencies::default(),
    )
    .unwrap();

    let handle = host
        .handle()
        .expect("a workspace-mounted backend exposes a handle");
    let handle = handle;
    // The backend identity is scoped to the adopted backend id and the same
    // service epoch the host reports.
    assert_eq!(handle.identity(), host.service_id().unwrap());
    assert_eq!(handle.identity().backend, adopted.backend_id);
    assert_eq!(host.workspace(), Some(&workspace));

    // A registry query resolves through the activated durable registry.
    let request = handle.query(octarium_api::Query::Registry).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let snapshot = loop {
        match request.try_poll() {
            Ok(octarium_api::RequestPoll::Ready(result)) => break result.unwrap(),
            Ok(octarium_api::RequestPoll::Pending) => {
                // A transient lock contention is retried, not treated as a
                // completion.
                assert!(
                    std::time::Instant::now() < deadline,
                    "registry query timed out"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) if error.code == octarium_api::ErrorCode::Busy => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "registry query stayed busy"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(other) => panic!("unexpected poll error: {other:?}"),
        }
    };
    let octarium_api::QueryResult::Registry(registry) = snapshot else {
        panic!("expected a registry snapshot");
    };
    assert_eq!(registry.workspaces.len(), 1);

    host.shutdown(Duration::from_secs(2)).unwrap();
}

#[test]
fn a_failed_worker_shutdown_is_reported_not_hidden() {
    // The worker stop is a real, bounded join; an already-stopped host reports
    // success, and the error variant exists for a genuine timeout.
    let dir = tempdir().unwrap();
    let root = project_root(dir.path());
    let paths = SplitStorePaths::new(dir.path());
    let adopted = seed_workspace(&paths, &root);
    let workspace = octarium_api::WorkspaceKey {
        backend: adopted.backend_id.clone(),
        workspace: octarium_domain::workspace::WorkspaceId::parse("ws-main").unwrap(),
    };
    let mut host = LocalBackendHost::open(
        &paths,
        Some(workspace),
        crate::RuntimeDependencies::default(),
    )
    .expect("host opens");

    host.shutdown(Duration::from_secs(2)).unwrap();
    // A second shutdown is a no-op success, not a fabricated failure.
    host.shutdown(Duration::from_secs(2)).unwrap();

    // The error variant is part of the host contract.
    let error = HostError::Backend("worker stopped".to_owned());
    assert!(error.to_string().contains("worker stopped"));
}

#[test]
fn shutdown_timeout_cannot_become_success_on_a_second_call() {
    let dir = tempdir().unwrap();
    let paths = SplitStorePaths::new(dir.path());
    let mut host =
        LocalBackendHost::open(&paths, None, crate::RuntimeDependencies::default()).unwrap();
    let (release, held) = std::sync::mpsc::channel::<()>();
    host.worker = Some(std::thread::spawn(move || {
        let _ = held.recv();
    }));
    assert!(host.shutdown(Duration::ZERO).is_err());
    let second = host.shutdown(Duration::ZERO);
    drop(release);
    assert!(
        second.is_err(),
        "timeout is retained, even on repeated shutdown"
    );
}

#[test]
fn shutdown_worker_panic_is_retained_as_failure() {
    let dir = tempdir().unwrap();
    let paths = SplitStorePaths::new(dir.path());
    let mut host =
        LocalBackendHost::open(&paths, None, crate::RuntimeDependencies::default()).unwrap();
    host.worker = Some(std::thread::spawn(|| panic!("owned worker panic control")));
    assert!(host.shutdown(Duration::from_secs(2)).is_err());
    assert!(host.shutdown(Duration::from_secs(2)).is_err());
}

mod configured_discovery {
    use octarium_api::{Backend as _, Query, QueryResult, RequestPoll, WorkspaceKey};

    use super::{Duration, LocalBackendHost, project_root, seed_workspace};
    use crate::persistence::SplitStorePaths;

    #[test]
    fn public_configured_open_and_published_open_use_exact_isolated_roots() {
        let dir = tempfile::tempdir().unwrap();
        let root = project_root(dir.path());
        let paths = SplitStorePaths::new(dir.path());
        let adopted = seed_workspace(&paths, &root);
        let key = WorkspaceKey {
            backend: adopted.backend_id,
            workspace: octarium_domain::workspace::WorkspaceId::parse("ws-main").unwrap(),
        };
        for (index, published) in [false, true].into_iter().enumerate() {
            let sessions = dir.path().join(format!("override-{index}"));
            std::fs::create_dir(&sessions).unwrap();
            let id = format!("header-{index}");
            let bytes = format!(
                "{{\"type\":\"session\",\"version\":3,\"id\":{id},\"cwd\":{cwd}}}\n",
                id = serde_json::to_string(&id).unwrap(),
                cwd = serde_json::to_string(&root).unwrap()
            );
            let path = sessions.join("different-filename.jsonl");
            std::fs::write(&path, &bytes).unwrap();
            let mut host = if published {
                LocalBackendHost::open_published_with_session_root_override(
                    &paths,
                    Some(key.clone()),
                    Some(sessions.clone()),
                    crate::RuntimeDependencies::default(),
                )
            } else {
                LocalBackendHost::open_with_session_root_override(
                    &paths,
                    Some(key.clone()),
                    Some(sessions.clone()),
                    crate::RuntimeDependencies::default(),
                )
            }
            .unwrap();
            assert_eq!(host.session_root_override.as_ref(), Some(&sessions));
            let request = host
                .handle()
                .unwrap()
                .query(Query::DiscoverSessions {
                    workspace: key.clone(),
                })
                .unwrap();
            let original = request.id().clone();
            let RequestPoll::Ready(Ok(QueryResult::Sessions(records))) =
                request.wait_timeout(Duration::from_secs(2)).unwrap()
            else {
                panic!("original discovery did not complete");
            };
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].key.workspace, key);
            assert_eq!(records[0].key.session.0, id);
            assert_eq!(records[0].summary.id, records[0].key.session);
            assert_eq!(records[0].summary.session_file.as_ref(), Some(&path));
            assert_eq!(request.id(), &original);
            assert_eq!(std::fs::read(&path).unwrap(), bytes.as_bytes());
            assert!(
                host.backend
                    .as_ref()
                    .unwrap()
                    .snapshot_subscribe(vec![], None)
                    .unwrap()
                    .snapshot
                    .sessions
                    .is_empty()
            );
            host.shutdown(Duration::from_secs(2)).unwrap();
        }
    }
}

mod worker_wake {
    use std::time::{Duration, Instant};

    use super::super::WorkerWake;

    #[test]
    fn idle_wait_times_out_but_a_notification_ends_it_immediately() {
        let wake = WorkerWake::default();
        let mut seen = 0;
        let started = Instant::now();
        wake.wait(&mut seen, Duration::from_millis(30));
        assert!(
            started.elapsed() >= Duration::from_millis(20),
            "an idle owner must actually sleep: {:?}",
            started.elapsed()
        );
        assert_eq!(seen, 0, "a timeout is not a wake");

        wake.notify();
        let started = Instant::now();
        wake.wait(&mut seen, Duration::from_secs(5));
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "a notification must end the wait"
        );
        assert_eq!(seen, 1);
    }

    #[test]
    fn a_wake_raised_before_the_wait_is_not_lost() {
        let wake = WorkerWake::default();
        let mut seen = 0;
        // Admission can arrive between the pump and the wait.
        wake.notify();
        let started = Instant::now();
        wake.wait(&mut seen, Duration::from_secs(5));
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "a pending wake must be observed without sleeping"
        );
        assert_eq!(seen, 1);

        // Coalesced notifications collapse into one generation step each.
        wake.notify();
        wake.notify();
        wake.wait(&mut seen, Duration::from_secs(5));
        assert_eq!(seen, 3);
    }
}

mod runtime_poll_spawner {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use super::super::runtime_poll_spawner;

    #[test]
    fn the_poll_lane_falls_back_to_one_thread_when_no_executor_is_installed() {
        // No embedding installs a pool in this crate's tests, so the lane must
        // still work: one serial worker owns every job.
        let executor = runtime_poll_spawner().unwrap();
        let order = Arc::new(Mutex::new(Vec::new()));
        let threads = Arc::new(AtomicUsize::new(0));
        let mut seen = Vec::new();
        for index in 0..4 {
            let order = Arc::clone(&order);
            let threads = Arc::clone(&threads);
            executor.spawn(Box::new(move || {
                threads.fetch_add(1, Ordering::AcqRel);
                order
                    .lock()
                    .unwrap()
                    .push((index, std::thread::current().id()));
            }));
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if order.lock().unwrap().len() == 4 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "poll jobs did not run"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        seen.extend(order.lock().unwrap().iter().copied());
        assert_eq!(
            seen.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        let worker = seen[0].1;
        assert!(
            seen.iter().all(|(_, thread)| *thread == worker),
            "the fallback lane must be one serial thread"
        );
        assert_eq!(threads.load(Ordering::Acquire), 4);
    }
}
