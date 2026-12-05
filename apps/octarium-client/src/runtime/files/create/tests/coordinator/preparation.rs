//! A name is chosen only after the actual root grant has been captured.
use super::*;

mod boundaries;

fn acquired_peer(
    operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
) -> ScriptedControl {
    acquired_peer_at(backend(), operations)
}
fn acquired_peer_at(
    backend: BackendId,
    operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
) -> ScriptedControl {
    use octarium_wire::{
        catalog::{OPERATION_WORKSPACE_ACQUIRE, OPERATION_WORKSPACE_RELEASE},
        lifecycle::{OPERATION_SUBSCRIBE, OPERATION_UNSUBSCRIBE},
    };
    let mut bootstrap = bootstrap();
    bootstrap.service.backend = WireBackendId {
        value: backend.as_str().into(),
    };
    let workspace = WorkspaceKey {
        backend,
        workspace: workspace().workspace,
    };
    ScriptedControl::with_registry_at(
        WireClientImport {
            schema: WIRE_SCHEMA_VERSION,
            backend: bootstrap.service.backend.clone(),
            format: CLIENT_IMPORT_FORMAT.into(),
            bytes: vec![],
        },
        bootstrap.service.clone(),
        move |request| match request.name.as_str() {
            OPERATION_BOOTSTRAP => Some(completed(bootstrap.clone())),
            OPERATION_WORKSPACE_ACQUIRE => Some(completed(
                octarium_wire::catalog::WireWorkspacePoll::Ready {
                    ticket: 1,
                    service: bootstrap.service.clone(),
                    workspace: WireWorkspaceKey::from(&workspace),
                },
            )),
            OPERATION_SUBSCRIBE => {
                let subscription = request.arguments["subscription"].as_u64().unwrap();
                Some(completed(WireSubscribeReply {
                    subscription,
                    result: WireSubscribeResult::Snapshot {
                        snapshot: Box::new(WireSubscriptionSnapshot {
                            subscription,
                            workspace: WireWorkspaceKey::from(&workspace),
                            service: bootstrap.service.clone(),
                            revision: 1,
                            registry: WireRegistrySnapshot {
                                version: None,
                                archived_projects: vec![],
                                host_name: None,
                                projects: vec![],
                                workspaces: vec![],
                                workspace_naming: Default::default(),
                            },
                            terminal_agents: vec![],
                            queue_recoveries: vec![],
                            sessions: vec![],
                        }),
                    },
                }))
            }
            OPERATION_UNSUBSCRIBE => Some(completed(octarium_wire::lifecycle::WireUnsubscribed {
                subscription: request.arguments["subscription"].as_u64().unwrap(),
                removed: true,
            })),
            OPERATION_WORKSPACE_RELEASE => Some(completed(octarium_wire::catalog::WireRetired {
                workspace: WireWorkspaceKey::from(&workspace),
            })),
            _ => operations(request),
        },
    )
}
fn acquire(peer: &ScriptedControl, root: &std::path::Path) -> Arc<RemoteWorkspace> {
    Arc::new(RemoteWorkspace::acquire_for_test(&peer.control, workspace(), root.into()).unwrap())
}
fn until(
    ticket: &PreparationTicket,
    predicate: impl Fn(&PreparationProgress) -> bool,
) -> PreparationProgress {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let progress = ticket.progress();
        if predicate(&progress) {
            return progress;
        }
        assert!(
            Instant::now() < deadline,
            "preparation stalled at {:?}",
            progress.phase
        );
        std::thread::yield_now();
    }
}
fn ready(ticket: &PreparationTicket) -> PreparationProgress {
    until(ticket, |progress| progress.phase == PreparationPhase::Ready)
}
fn finished(ticket: &PreparationTicket) -> PreparationProgress {
    until(ticket, |progress| {
        progress.phase == PreparationPhase::Finished
    })
}
fn counting_peer(captures: Arc<AtomicUsize>, executes: Arc<AtomicUsize>) -> ScriptedControl {
    acquired_peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match request.action {
            WireFileCreateAction::Capture {
                scope,
                parent_relative,
            } => {
                assert!(
                    parent_relative.is_empty(),
                    "compatibility root preparation remains explicit"
                );
                captures.fetch_add(1, Ordering::SeqCst);
                capture_reply(scope)
            }
            WireFileCreateAction::Execute { intent, grant, .. } => {
                assert_eq!(grant, 8, "confirmation must consume the original grant");
                executes.fetch_add(1, Ordering::SeqCst);
                original_reply(&receipt(intent.to_api().unwrap()))
            }
            _ => panic!("preparation never automatically inspects"),
        })
    })
}

#[test]
fn invalid_name_and_executor_busy_keep_the_original_root_capture() {
    let directory = tempfile::tempdir().unwrap();
    let coordinator = Coordinator::default();
    let captures = Arc::new(AtomicUsize::new(0));
    let executes = Arc::new(AtomicUsize::new(0));
    let peer = counting_peer(captures.clone(), executes.clone());
    let workspace = acquire(&peer, directory.path());
    let ticket = coordinator
        .prepare_root(
            &acquired_directory(workspace.clone()),
            service(),
            Admission::default(),
        )
        .unwrap();
    let initial = ready(&ticket);
    assert_eq!(initial.authority, Some(authority()));
    assert_eq!(captures.load(Ordering::SeqCst), 1);
    assert_eq!(executes.load(Ordering::SeqCst), 0);
    assert_eq!(
        ticket.confirm("x".repeat(256)).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    ticket.confirm("../escape".into()).unwrap();
    let rejected = until(&ticket, |progress| {
        progress.phase == PreparationPhase::Ready && progress.error.is_some()
    });
    assert_eq!(rejected.error.unwrap().code, ErrorCode::InvalidInput);
    assert_eq!(rejected.authority, initial.authority);

    let busy = coordinator.hold_execution_slot(backend()).unwrap();
    ticket.confirm("chosen.rs".into()).unwrap();
    let rejected = until(&ticket, |progress| {
        progress.phase == PreparationPhase::Ready && progress.error.is_some()
    });
    assert_eq!(rejected.error.unwrap().code, ErrorCode::Busy);
    assert_eq!(
        rejected.ready_until, initial.ready_until,
        "Busy never renews a grant"
    );
    drop(busy);
    ticket.confirm("chosen.rs".into()).unwrap();
    let progress = finished(&ticket);
    assert!(progress.error.is_none());
    let execution = finish(&progress.execution.unwrap());
    assert!(execution.error.is_none());
    let original = execution.original.unwrap();
    assert_eq!(original.name, "chosen.rs");
    assert_eq!(original.authority, authority());
    assert_eq!(captures.load(Ordering::SeqCst), 1);
    assert_eq!(executes.load(Ordering::SeqCst), 1);
    assert!(ticket.confirm("second.rs".into()).is_err());
}

#[test]
fn expiry_and_withdrawal_do_not_recapture_or_execute() {
    for expire in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let coordinator = Coordinator::default();
        let captures = Arc::new(AtomicUsize::new(0));
        let executes = Arc::new(AtomicUsize::new(0));
        let peer = counting_peer(captures.clone(), executes.clone());
        let workspace = acquire(&peer, directory.path());
        let ticket = coordinator
            .prepare_root_for(
                &acquired_directory(workspace.clone()),
                service(),
                Admission::default(),
                if expire {
                    Duration::from_millis(120)
                } else {
                    Duration::from_secs(5)
                },
            )
            .unwrap();
        ready(&ticket);
        if !expire {
            assert!(ticket.withdraw());
        }
        let progress = finished(&ticket);
        assert_eq!(progress.error.unwrap().code, ErrorCode::StaleRevision);
        assert!(ticket.confirm("late.rs".into()).is_err());
        assert_eq!(captures.load(Ordering::SeqCst), 1);
        assert_eq!(executes.load(Ordering::SeqCst), 0);
        // The fixed pool remains reusable; no stale backend reservation leaks.
        let another = coordinator
            .prepare_root(
                &acquired_directory(workspace.clone()),
                service(),
                Admission::default(),
            )
            .unwrap();
        ready(&another);
        another.withdraw();
        finished(&another);
    }
}

#[test]
fn a_late_capture_reply_is_not_ready_and_never_starts_a_replacement_capture() {
    let directory = tempfile::tempdir().unwrap();
    let coordinator = Coordinator::default();
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let captures = Arc::new(AtomicUsize::new(0));
    let count = captures.clone();
    let peer = acquired_peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match request.action {
            WireFileCreateAction::Capture { scope, .. } => {
                count.fetch_add(1, Ordering::SeqCst);
                entered.send(()).unwrap();
                released.lock().unwrap().recv().unwrap();
                capture_reply(scope)
            }
            _ => panic!("expired capture must never execute or inspect"),
        })
    });
    let workspace = acquire(&peer, directory.path());
    let ticket = coordinator
        .prepare_root_for(
            &acquired_directory(workspace.clone()),
            service(),
            Admission::default(),
            Duration::ZERO,
        )
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    release.send(()).unwrap();
    let progress = finished(&ticket);
    assert_eq!(progress.error.unwrap().code, ErrorCode::StaleRevision);
    assert!(progress.authority.is_none());
    assert!(progress.execution.is_none());
    assert_eq!(captures.load(Ordering::SeqCst), 1);
}

#[test]
fn admitted_confirmation_retains_workspace_and_original_after_form_owners_drop() {
    let directory = tempfile::tempdir().unwrap();
    let coordinator = Coordinator::default();
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let peer = acquired_peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match request.action {
            WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
            WireFileCreateAction::Execute { intent, .. } => {
                entered.send(intent.to_api().unwrap()).unwrap();
                released.lock().unwrap().recv().unwrap();
                original_reply(&receipt(intent.to_api().unwrap()))
            }
            _ => panic!("no implicit inspection"),
        })
    });
    let workspace = acquire(&peer, directory.path());
    let weak = Arc::downgrade(&workspace);
    let admission = Admission::default();
    let ticket = coordinator
        .prepare_root(
            &acquired_directory(workspace.clone()),
            service(),
            admission.clone(),
        )
        .unwrap();
    ready(&ticket);
    ticket.confirm("retained.rs".into()).unwrap();
    let original = waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(!ticket.withdraw());
    assert!(!admission.withdraw());
    let execution = ticket.progress().execution.unwrap();
    drop((workspace, ticket, coordinator));
    assert!(weak.upgrade().is_some());
    release.send(()).unwrap();
    let progress = finish(&execution);
    assert!(progress.error.is_none());
    assert_eq!(progress.original.unwrap(), original);
    let deadline = Instant::now() + Duration::from_secs(5);
    while weak.upgrade().is_some() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(matches!(
        progress.observation,
        Some(FileCreateObservation::Record { record }) if matches!(record.status, FileOperationStatus::Completed { .. })    ));
}

#[test]
fn frozen_selected_parent_is_captured_once_before_name_only_confirmation() {
    let directory = tempfile::tempdir().unwrap();
    let coordinator = Coordinator::default();
    let captures = Arc::new(AtomicUsize::new(0));
    let executes = Arc::new(AtomicUsize::new(0));
    let capture_count = captures.clone();
    let execute_count = executes.clone();
    let peer = acquired_peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match request.action {
            WireFileCreateAction::Capture {
                scope,
                parent_relative,
            } => {
                assert_eq!(parent_relative, "src/linked-folder");
                capture_count.fetch_add(1, Ordering::SeqCst);
                capture_reply(scope)
            }
            WireFileCreateAction::Execute { intent, grant, .. } => {
                assert_eq!(grant, 8);
                assert_eq!(intent.name, " untouched .rs ");
                execute_count.fetch_add(1, Ordering::SeqCst);
                original_reply(&receipt(intent.to_api().unwrap()))
            }
            _ => panic!("no automatic recovery or recapture"),
        })
    });
    let workspace = acquire(&peer, directory.path());
    let ticket = coordinator
        .prepare_directory(
            &acquired_directory(workspace.clone()),
            service(),
            "src/linked-folder".into(),
            Admission::default(),
        )
        .unwrap();
    ready(&ticket);
    assert_eq!(captures.load(Ordering::SeqCst), 1);
    assert_eq!(executes.load(Ordering::SeqCst), 0);
    ticket.confirm(" untouched .rs ".into()).unwrap();
    assert!(ticket.confirm("replacement".into()).is_err());
    finished(&ticket);
    assert_eq!(captures.load(Ordering::SeqCst), 1);
    assert_eq!(executes.load(Ordering::SeqCst), 1);
}
