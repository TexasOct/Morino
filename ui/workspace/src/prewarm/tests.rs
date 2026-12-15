use super::*;

#[test]
fn candidates_preserve_first_row_eligibility_and_order_equal_activity() {
    use octarium_domain::workspace::{ProjectId, WorkspaceId};
    let row = |backend: &str, workspace: &str, root: &str| WorkspaceRow {
        key: WorkspaceKey {
            backend: BackendId::parse(backend).unwrap(),
            workspace: WorkspaceId::parse(workspace).unwrap(),
        },
        title: workspace.into(),
        project: root.into(),
        project_id: ProjectId::from_persisted_path(std::path::Path::new(root)).unwrap(),
        checkout: None,
        naming: None,
    };
    let archived = row("local", "duplicate", "/tmp/archived");
    let duplicate = row("local", "duplicate", "/tmp/active");
    let idle = row("local", "shared", "/tmp/active");
    let remote = row("remote", "shared", "/tmp/active");
    let tied = row("local", "active", "/tmp/active");
    let wrong_route = row("foreign", "active", "/tmp/active");
    let projects = [ProjectRow {
        id: archived.project_id.clone(),
        title: "Archived".into(),
        archived: true,
        version: None,
    }];
    let picked = candidates(
        [&archived, &duplicate, &idle, &remote, &tied, &wrong_route],
        |_| &projects,
        |backend| {
            let (lane, epoch, owner) = if backend == &remote.key.backend {
                ("remote", 9, &remote.key.backend)
            } else {
                ("local", 7, &idle.key.backend)
            };
            Some((
                lane,
                ServiceId {
                    backend: owner.clone(),
                    epoch,
                },
            ))
        },
        |key| usize::from(key != &idle.key),
    );
    let actual: Vec<_> = picked
        .iter()
        .map(|(row, lane, daemon)| (&row.key, *lane, daemon.epoch))
        .collect();
    assert_eq!(
        actual,
        [
            (&remote.key, "remote", 9),
            (&tied.key, "local", 7),
            (&idle.key, "local", 7)
        ]
    );
}

fn source(epoch: u128) -> (WorkspaceKey, ServiceId) {
    let backend = octarium_api::BackendId::parse("prewarm-test").unwrap();
    let key = WorkspaceKey {
        backend: backend.clone(),
        workspace: octarium_domain::workspace::WorkspaceId::parse("target").unwrap(),
    };
    (key, ServiceId { backend, epoch })
}

fn selection(key: &WorkspaceKey, request: u64) -> SelectionRequest {
    SelectionRequest {
        key: key.clone(),
        request,
        hints: vec![],
    }
}

fn opening(key: &WorkspaceKey, request: u64) -> Opening<'_> {
    Opening {
        admitted_request: request,
        worker_request: request,
        target: Some(key),
    }
}

#[test]
fn clicking_an_acquiring_workspace_transfers_the_existing_task() {
    let (key, daemon) = source(1);
    let mut prewarm = Prewarm::<()>::default();
    let ticket = prewarm.admit(&key, &daemon, None).unwrap();
    assert!(matches!(
        prewarm.claim(selection(&key, 4), &daemon, |_| true),
        Claim::Pending
    ));
    assert!(matches!(
        prewarm.complete(&key, &daemon, ticket, opening(&key, 4), Some(&daemon)),
        Completion::Foreground(SelectionRequest { request: 4, .. })
    ));
}

#[test]
fn old_completion_cannot_claim_a_replacement_acquire() {
    let (key, old) = source(1);
    let (_, current) = source(2);
    let mut prewarm = Prewarm::<()>::default();
    let first = prewarm.admit(&key, &old, None).unwrap();
    assert!(matches!(
        prewarm.complete(&key, &old, first, opening(&key, 4), Some(&current)),
        Completion::Discard
    ));
    prewarm.poll_ready(|_, daemon| daemon == &current, |_| Some(true), |_| false);
    let second = prewarm.admit(&key, &current, None).unwrap();
    assert!(matches!(
        prewarm.claim(selection(&key, 4), &old, |_| true),
        Claim::Miss(_)
    ));
    assert!(matches!(
        prewarm.claim(selection(&key, 5), &current, |_| true),
        Claim::Pending
    ));
    assert!(matches!(
        prewarm.complete(&key, &old, first, opening(&key, 4), Some(&current)),
        Completion::Discard
    ));
    assert!(matches!(
        prewarm.complete(&key, &current, second, opening(&key, 5), Some(&current)),
        Completion::Foreground(SelectionRequest { request: 5, .. })
    ));
}

#[test]
fn same_key_new_request_cannot_inherit_an_unclaimed_prewarm_completion() {
    let (key, daemon) = source(1);
    let mut prewarm = Prewarm::<()>::default();
    let ticket = prewarm.admit(&key, &daemon, None).unwrap();
    assert!(matches!(
        prewarm.claim(selection(&key, 1), &daemon, |_| true),
        Claim::Pending
    ));
    assert!(matches!(
        prewarm.complete(&key, &daemon, ticket, opening(&key, 3), Some(&daemon)),
        Completion::Background
    ));
}

#[test]
fn reconnect_reclaims_cancelled_slots_and_preserves_queued_completions() {
    let (key, daemon) = source(1);
    let other = WorkspaceKey {
        workspace: octarium_domain::workspace::WorkspaceId::parse("other").unwrap(),
        ..key.clone()
    };
    let mut prewarm = Prewarm::<()>::default();
    let cancelled = prewarm.admit(&key, &daemon, None).unwrap();
    let queued = prewarm.admit(&other, &daemon, None).unwrap();
    prewarm.cancel_pending(|key, ticket| key == &other && ticket == queued);
    let replacement = prewarm.admit(&key, &daemon, None).unwrap();
    assert_ne!(replacement, cancelled);
    assert!(matches!(
        prewarm.complete(&key, &daemon, cancelled, opening(&key, 3), Some(&daemon)),
        Completion::Discard
    ));
    assert!(matches!(
        prewarm.complete(&other, &daemon, queued, opening(&key, 3), Some(&daemon)),
        Completion::Background
    ));
}

#[test]
fn prewarm_resources_settles_and_cancels_at_deadline() {
    use std::sync::Arc;

    use octarium_ui_core::runtime::tasks::{FeatureTasks, TaskRunner};
    use octarium_ui_core::runtime::worker::WorkerPlugin;
    use tokio::sync::Notify;

    #[derive(Default)]
    struct TestWorker {
        polls_remaining: usize,
    }

    impl WorkerPlugin for TestWorker {
        fn id(&self) -> &'static str {
            "prewarm-test-worker"
        }

        fn event(&mut self, _event: WorkerEvent<'_>, _host: &mut dyn WorkerHost) {}

        fn poll(&mut self, _host: &mut dyn WorkerHost) -> bool {
            if self.polls_remaining > 0 {
                self.polls_remaining -= 1;
                true
            } else {
                false
            }
        }
    }

    struct DummyHost {
        tasks: TaskRunner,
    }

    impl DummyHost {
        fn new() -> Self {
            Self {
                tasks: TaskRunner::new(Arc::new(Notify::new())),
            }
        }
    }

    impl WorkerHost for DummyHost {
        fn request(&self) -> u64 {
            1
        }

        fn stopping(&self) -> bool {
            false
        }

        fn tasks(&mut self) -> &mut dyn FeatureTasks {
            &mut self.tasks
        }

        fn wake_ui(&self) {}

        fn advance(
            &mut self,
            _next: u64,
            commit: &mut dyn FnMut() -> Result<(), String>,
        ) -> Result<(), String> {
            commit()
        }
    }

    let (key, daemon) = source(1);
    let mut host = DummyHost::new();
    let mut workers = WorkspaceWorkers::default();
    workers.register(Box::new(TestWorker { polls_remaining: 1 }));

    let mut resources = PrewarmResources {
        features_settled: false,
        deadline: Instant::now() + PREWARM_SETTLE_TIMEOUT,
    };
    assert!(!resources.settled());
    assert!(!resources.poll(&key, &daemon, &mut workers, &mut host));
    assert!(!resources.settled());
    assert!(resources.poll(&key, &daemon, &mut workers, &mut host));
    assert!(resources.settled());

    resources.deadline = Instant::now() - Duration::from_millis(1);
    resources.features_settled = false;
    assert!(resources.poll(&key, &daemon, &mut workers, &mut host));
    assert!(resources.settled());
}

#[test]
fn poll_ready_returns_invalidated_and_closed_entries_in_evicted_and_caps_settled() {
    let backend = octarium_api::BackendId::parse("prewarm-evict").unwrap();
    let ws = |name: &str| WorkspaceKey {
        backend: backend.clone(),
        workspace: octarium_domain::workspace::WorkspaceId::parse(name).unwrap(),
    };
    let service = ServiceId {
        backend: backend.clone(),
        epoch: 1,
    };
    let mut prewarm = Prewarm::<&'static str>::default();
    for (name, tag) in [
        ("ws-invalid", "invalid"),
        ("ws-closed", "closed"),
        ("ws-1", "s1"),
        ("ws-2", "s2"),
        ("ws-3", "s3"),
    ] {
        prewarm.retain(ws(name), service.clone(), tag);
    }

    let evicted = prewarm.poll_ready(
        |key, _| key.workspace.as_str() != "ws-invalid",
        |obs| if *obs == "closed" { None } else { Some(true) },
        |_| false,
    );
    assert_eq!(evicted, vec!["invalid", "closed", "s1"]);
}
