//! Root naming consumes only the exact observation captured before the form.
use octarium_api::ErrorCode;
use octarium_ui_files::create::coordinator::{PreparationPhase, PreparationProgress, RootTicket};

use super::*;

fn until(
    ticket: &RootTicket,
    predicate: impl Fn(&PreparationProgress) -> bool,
) -> PreparationProgress {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(progress) = ticket.progress().unwrap()
            && predicate(&progress)
        {
            return progress;
        }
        assert!(
            Instant::now() < deadline,
            "runtime root preparation stalled"
        );
        thread::yield_now();
    }
}

#[test]
fn queued_root_capture_checks_exact_scope_and_settles_unsent_teardown() {
    let mut harness = Harness::new();
    let ticket = harness.files.prepare_file_root(capture()).unwrap();
    assert!(ticket.progress().unwrap().is_none());
    assert_eq!(
        ticket.confirm("early.rs".into()).unwrap_err().code,
        ErrorCode::Busy
    );
    harness.connection.select(workspace()).unwrap();
    harness.pump();
    assert_eq!(
        ticket.progress().err().unwrap().code,
        ErrorCode::StaleRevision
    );

    let captures = Arc::new(AtomicUsize::new(0));
    let count = captures.clone();
    let peer = peer(Arc::new(AtomicUsize::new(0)), move |request| {
        if request.name.as_str() == OPERATION_FILE_CREATE {
            count.fetch_add(1, Ordering::SeqCst);
            panic!("stale root preparation must not capture");
        }
        None
    });
    let mut harness = Harness::new();
    harness.install(&peer);
    for case in 0..4 {
        let mut target = capture();
        match case {
            0 => target.scope.incarnation += 1,
            1 => target.service = service(7),
            2 => target.scope.workspace.workspace = WorkspaceId::parse("replacement").unwrap(),
            _ => {
                let _ = harness.worker.withdraw_workspace_bindings(
                    octarium_ui_runtime::scope::DetachReason::LinkLost,
                );
            }
        }
        let ticket = harness.files.prepare_file_root(target).unwrap();
        harness.pump();
        assert_eq!(
            ticket.progress().err().unwrap().code,
            ErrorCode::StaleRevision
        );
    }
    assert_eq!(captures.load(Ordering::SeqCst), 0);

    let harness = Harness::new();
    let ticket = harness.files.prepare_file_root(capture()).unwrap();
    drop(harness);
    assert_eq!(
        ticket.progress().err().unwrap().code,
        ErrorCode::StaleRevision
    );
}

#[test]
fn ready_root_confirmation_uses_captured_daemon_epoch_and_never_retargets_after_navigation() {
    for navigate in [false, true] {
        let captures = Arc::new(AtomicUsize::new(0));
        let executes = Arc::new(AtomicUsize::new(0));
        let count_captures = captures.clone();
        let count_executes = executes.clone();
        let peer = peer(Arc::new(AtomicUsize::new(0)), move |request| {
            if request.name.as_str() != OPERATION_FILE_CREATE {
                return None;
            }
            let action: WireFileCreateRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            Some(match action.action {
                WireFileCreateAction::Capture {
                    scope,
                    parent_relative,
                } => {
                    assert!(parent_relative.is_empty());
                    count_captures.fetch_add(1, Ordering::SeqCst);
                    captured(scope)
                }
                WireFileCreateAction::Execute {
                    scope,
                    grant,
                    intent,
                } => {
                    assert_eq!(scope.to_api().unwrap().0, service(7));
                    assert_eq!(grant, 8);
                    assert_eq!(intent.to_api().unwrap().name, "chosen.rs");
                    count_executes.fetch_add(1, Ordering::SeqCst);
                    receipt(intent)
                }
                _ => panic!("confirmation never automatically inspects"),
            })
        });
        let mut harness = Harness::new();
        harness.install(&peer);
        let ticket = harness.files.prepare_file_root(capture()).unwrap();
        harness.pump();
        let ready = until(&ticket, |progress| {
            progress.phase == PreparationPhase::Ready
        });
        assert_eq!(
            ready.authority.unwrap().service_epoch,
            7,
            "workspace epoch 41 must not replace daemon epoch"
        );
        if navigate {
            harness.connection.select(workspace()).unwrap();
            assert!(ticket.confirm("chosen.rs".into()).is_err());
            let result = until(&ticket, |progress| {
                progress.phase == PreparationPhase::Finished
            });
            assert_eq!(result.error.unwrap().code, ErrorCode::StaleRevision);
            assert!(result.execution.is_none());
        } else {
            ticket.confirm("chosen.rs".into()).unwrap();
            let result = until(&ticket, |progress| {
                progress.phase == PreparationPhase::Finished
            });
            assert!(result.error.is_none());
            let execution = result.execution.unwrap().progress();
            assert!(execution.finished && execution.error.is_none());
            assert!(matches!(
                execution.observation,
                Some(FileCreateObservation::Record { record }) if matches!(record.status, FileOperationStatus::Completed { .. })
            ));
        }
        assert_eq!(captures.load(Ordering::SeqCst), 1);
        assert_eq!(executes.load(Ordering::SeqCst), usize::from(!navigate));
    }
}

#[test]
fn form_withdrawal_during_root_capture_releases_its_runtime_slot_without_mutation() {
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let peer = peer(Arc::new(AtomicUsize::new(0)), move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let action: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        let WireFileCreateAction::Capture { scope, .. } = action.action else {
            panic!("withdrawn root never executes");
        };
        entered.send(()).unwrap();
        released.lock().unwrap().recv().unwrap();
        Some(captured(scope))
    });
    let mut harness = Harness::new();
    harness.install(&peer);
    let ticket = harness.files.prepare_file_root(capture()).unwrap();
    harness.pump();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(ticket.withdraw());
    release.send(()).unwrap();
    let result = until(&ticket, |progress| {
        progress.phase == PreparationPhase::Finished
    });
    assert_eq!(result.error.unwrap().code, ErrorCode::StaleRevision);
    assert!(result.execution.is_none());
    assert!(
        harness
            .files
            .file_create_ingress()
            .with_waiting(|waiting| waiting.iter().all(|admission| !admission.is_waiting()))
    );
}

#[test]
fn same_service_owner_replacement_refuses_the_queued_original_scope() {
    let captures = Arc::new(AtomicUsize::new(0));
    let count = captures.clone();
    let peer = peer(Arc::new(AtomicUsize::new(0)), move |request| {
        if request.name.as_str() == OPERATION_FILE_CREATE {
            count.fetch_add(1, Ordering::SeqCst);
            panic!("a replacement observation must not capture the queued target");
        }
        None
    });
    let mut harness = Harness::new();
    harness.install(&peer);
    let original = harness
        .worker
        .observation
        .as_ref()
        .unwrap()
        .workspace
        .clone();
    let ticket = harness
        .files
        .prepare_file_directory(capture(), "src".into())
        .unwrap();

    // Worker::select withdraws before reacquisition and advances Files incarnation
    // even when workspace key and acquired service identity compare equal.
    let _ = harness
        .worker
        .withdraw_workspace_bindings(DetachReason::Navigate);
    harness.install(&peer);
    let mut replacement_scope = capture().scope;
    replacement_scope.incarnation += 1;
    let replacement = harness
        .worker
        .observation
        .as_ref()
        .unwrap()
        .workspace
        .clone();
    harness
        .files
        .set_attached_for_test(replacement_scope, capture().service, replacement.clone());
    assert!(!Arc::ptr_eq(&original, &replacement));
    assert_eq!(harness.worker.model.service, Some(capture().service));
    assert_eq!(
        harness.worker.model.selected,
        Some(capture().scope.workspace)
    );

    harness.pump();
    assert_eq!(
        ticket.progress().err().unwrap().code,
        ErrorCode::StaleRevision
    );
    assert_eq!(captures.load(Ordering::SeqCst), 0);
}
