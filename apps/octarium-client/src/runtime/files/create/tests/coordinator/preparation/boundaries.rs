//! Bounded pre-name ownership, cancellation and original-only recovery.
use super::*;

#[test]
fn preparation_capacity_is_separate_bounded_and_reclaimed_without_sending_execute() {
    let directory = tempfile::tempdir().unwrap();
    let coordinator = Coordinator::default();
    let mut peers = vec![];
    let mut workspaces = vec![];
    let mut tickets = vec![];
    for index in 0..MAX_ACTIVE + 1 {
        let backend = BackendId::parse(format!("preparation-{index}")).unwrap();
        let peer = acquired_peer_at(backend.clone(), |request| {
            if request.name.as_str() != OPERATION_FILE_CREATE {
                return None;
            }
            let request: WireFileCreateRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            let WireFileCreateAction::Capture {
                scope,
                parent_relative,
            } = request.action
            else {
                panic!("capacity / discovery never dispatches a create");
            };
            assert!(parent_relative.is_empty());
            Some(capture_reply(scope))
        });
        let key = WorkspaceKey {
            backend: backend.clone(),
            workspace: workspace().workspace,
        };
        let workspace = Arc::new(
            RemoteWorkspace::acquire_for_test(&peer.control, key, directory.path().into()).unwrap(),
        );
        let expected = ServiceId {
            backend: backend.clone(),
            epoch: 7,
        };
        if index < MAX_ACTIVE {
            let ticket = coordinator
                .prepare_root(
                    &acquired_directory(workspace.clone()),
                    expected.clone(),
                    Admission::default(),
                )
                .unwrap();
            ready(&ticket);
            tickets.push(ticket);
            let rejected = Admission::default();
            assert_eq!(
                coordinator
                    .prepare_root(
                        &acquired_directory(workspace.clone()),
                        expected,
                        rejected.clone()
                    )
                    .err()
                    .unwrap()
                    .code,
                ErrorCode::Busy
            );
            assert!(
                !rejected.is_waiting(),
                "failed admission cannot leak runtime waiting capacity"
            );
            assert!(
                coordinator.hold_execution_slot(backend).is_ok(),
                "naming holds no execution permit"
            );
        } else {
            let rejected = Admission::default();
            assert_eq!(
                coordinator
                    .prepare_root(
                        &acquired_directory(workspace.clone()),
                        expected.clone(),
                        rejected.clone()
                    )
                    .err()
                    .unwrap()
                    .code,
                ErrorCode::Busy
            );
            assert!(!rejected.is_waiting());
            tickets[0].withdraw();
            finished(&tickets[0]);
            let next = coordinator
                .prepare_root(
                    &acquired_directory(workspace.clone()),
                    expected,
                    Admission::default(),
                )
                .unwrap();
            ready(&next);
            tickets.push(next);
        }
        peers.push(peer);
        workspaces.push(workspace);
    }
    for ticket in &tickets {
        ticket.withdraw();
        finished(ticket);
    }
    drop(workspaces);
    drop(peers);
}

#[test]
fn withdrawal_during_capture_and_observer_drop_never_retarget_or_execute() {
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
        let WireFileCreateAction::Capture { scope, .. } = request.action else {
            panic!("withdrawn capture must not execute");
        };
        entered.send(()).unwrap();
        released.lock().unwrap().recv().unwrap();
        Some(capture_reply(scope))
    });
    let workspace = acquire(&peer, directory.path());
    let fence = AdmissionFence::default();
    let ticket = coordinator
        .prepare_root(
            &acquired_directory(workspace.clone()),
            service(),
            fence.admission().unwrap(),
        )
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    fence.close();
    release.send(()).unwrap();
    assert_eq!(
        finished(&ticket).error.unwrap().code,
        ErrorCode::StaleRevision
    );
    assert!(ticket.progress().authority.is_none());

    // An abandoned ticket is not an implicit cancellation. Its slot expires on
    // the worker; the last acquired Arc never gets dropped by the GUI observer.
    drop((workspace, peer));
    let captures = Arc::new(AtomicUsize::new(0));
    let executes = Arc::new(AtomicUsize::new(0));
    let peer = counting_peer(captures.clone(), executes.clone());
    let workspace = acquire(&peer, directory.path());
    let weak = Arc::downgrade(&workspace);
    let ticket = coordinator
        .prepare_root_for(
            &acquired_directory(workspace.clone()),
            service(),
            Admission::default(),
            Duration::from_millis(150),
        )
        .unwrap();
    ready(&ticket);
    drop((workspace, ticket, coordinator));
    let deadline = Instant::now() + Duration::from_secs(5);
    while weak.upgrade().is_some() {
        assert!(
            Instant::now() < deadline,
            "worker must release an expired abandoned preparation"
        );
        std::thread::yield_now();
    }
    assert_eq!(captures.load(Ordering::SeqCst), 1);
    assert_eq!(executes.load(Ordering::SeqCst), 0);
}

#[test]
fn lost_confirmation_reply_recovers_by_inspecting_the_original_never_recapturing() {
    let directory = tempfile::tempdir().unwrap();
    let coordinator = Coordinator::default();
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let captures = Arc::new(AtomicUsize::new(0));
    let executes = Arc::new(AtomicUsize::new(0));
    let count_captures = captures.clone();
    let count_executes = executes.clone();
    let peer = acquired_peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match request.action {
            WireFileCreateAction::Capture { scope, .. } => {
                count_captures.fetch_add(1, Ordering::SeqCst);
                capture_reply(scope)
            }
            WireFileCreateAction::Execute { intent, .. } => {
                count_executes.fetch_add(1, Ordering::SeqCst);
                let receipt = receipt(intent.to_api().unwrap());
                entered.send(receipt.clone()).unwrap();
                released.lock().unwrap().recv().unwrap();
                original_reply(&receipt)
            }
            _ => panic!("original lane never reconnects or replays"),
        })
    });
    let workspace = acquire(&peer, directory.path());
    let ticket = coordinator
        .prepare_root(
            &acquired_directory(workspace.clone()),
            service(),
            Admission::default(),
        )
        .unwrap();
    ready(&ticket);
    ticket.confirm("original.rs".into()).unwrap();
    let receipt = waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    let execution = ticket.progress().execution.unwrap();
    peer.control
        .client()
        .disconnect("lost two-stage original reply");
    release.send(()).unwrap();
    let result = finish(&execution);
    assert!(result.error.is_none());
    assert!(matches!(
        result.observation,
        Some(FileCreateObservation::Unknown { .. })
    ));
    let original = result.original.unwrap();
    assert_eq!(original, receipt.intent);
    finished(&ticket);
    drop((workspace, ticket, peer));

    let key = receipt.intent.key.clone();
    let expected = key.clone();
    let replacement = self::super::super::peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        let WireFileCreateAction::Inspect { key } = request.action else {
            panic!("only original Inspect after restart");
        };
        assert_eq!(key.to_api().unwrap(), expected);
        Some(original_reply(&receipt))
    });
    let result = finish(
        &coordinator
            .inspect(original, move |original| {
                replacement.control.inspect_file_create(original)
            })
            .unwrap(),
    );
    assert!(result.error.is_none());
    assert!(matches!(
        result.observation,
        Some(FileCreateObservation::Record { record }) if matches!(record.status, FileOperationStatus::Completed { .. })
    ));
    assert_eq!(captures.load(Ordering::SeqCst), 1);
    assert_eq!(executes.load(Ordering::SeqCst), 1);
}
