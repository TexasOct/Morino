use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use octarium_api::{
    BackendError, BackendId, ErrorCode, ServiceId, WorkspaceKey,
    files::operations::{FileCreateObservation, FileOperationId, FileOperationStatus},
};
use octarium_protocol::{OperationRequest, Outcome};
use octarium_wire::files::create::{
    OPERATION_FILE_CREATE, WireFileCreateAction, WireFileCreateRequest,
};

use super::*;
use crate::create::PreparedFileCreate;
use crate::create::test_requests::{
    ScriptedRequests, authority, backend, capture_reply, original_reply, receipt, service,
    workspace,
};

mod admission;
mod backends;
mod preparation;

#[test]
fn outcome_detail_is_nonempty_and_truncated_at_a_character_boundary() {
    assert_eq!(bounded_detail("好".repeat(2000)).len(), 4095);
    assert!(!bounded_detail(String::new()).is_empty());
}

#[test]
fn stop_and_navigation_first_refuse_final_admission_and_exhaustion_never_wraps() {
    for stop in [false, true] {
        let fence = AdmissionFence::default();
        let admission = fence.admission().unwrap();
        // Force the vulnerable interleaving: the per-request token CAS won,
        // but the final shared fence CAS has not occurred yet.
        admission
            .state
            .compare_exchange(WAITING, ADMITTED, Ordering::AcqRel, Ordering::Acquire)
            .unwrap();
        if stop {
            fence.close();
        } else {
            fence.invalidate().unwrap();
        }
        let (original, generation) = admission.fence.as_ref().unwrap();
        assert!(
            original
                .0
                .compare_exchange(
                    *generation,
                    *generation,
                    Ordering::AcqRel,
                    Ordering::Acquire
                )
                .is_err()
        );
        let old = Admission {
            state: Arc::new(AtomicU8::new(WAITING)),
            fence: admission.fence.clone(),
        };
        assert_eq!(old.admit().unwrap_err().code, ErrorCode::StaleRevision);
        assert_eq!(old.state.load(Ordering::Acquire), WITHDRAWN);
        if stop {
            assert_eq!(
                fence.admission().err().unwrap().code,
                ErrorCode::StaleRevision
            );
        } else {
            fence.admission().unwrap().admit().unwrap();
        }
    }
    let fence = AdmissionFence::default();
    fence.0.store(u64::MAX - 1, Ordering::Release);
    let last = fence.admission().unwrap();
    fence.invalidate().unwrap();
    assert!(last.admit().is_err());
    assert!(fence.invalidate().is_err());
    assert!(fence.admission().is_err());
    assert_eq!(fence.0.load(Ordering::Acquire), u64::MAX);
}

fn peer(
    operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
) -> ScriptedRequests {
    ScriptedRequests::new(backend(), operations)
}

fn prepared(peer: &ScriptedRequests) -> PreparedFileCreate {
    peer.target(workspace())
        .capture_file_directory(&service(7), "alias".into())
        .unwrap()
        .prepare(FileOperationId::generate().unwrap(), "new.rs".into())
        .unwrap()
}

fn finish(ticket: &Ticket) -> Progress {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let progress = ticket.progress();
        if progress.finished {
            return progress;
        }
        assert!(
            Instant::now() < deadline,
            "file-create executor did not finish"
        );
        std::thread::yield_now();
    }
}

fn wait_idle(coordinator: &Coordinator) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if coordinator.is_idle() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "file-create owner did not release admission"
        );
        std::thread::yield_now();
    }
}

#[test]
fn withdrawal_before_dispatch_prevents_execute_and_consumption_cannot_be_reused() {
    let coordinator = Coordinator::default();
    let withdrawn = Admission::default();
    assert!(withdrawn.withdraw());
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    assert!(
        coordinator
            .create_with(backend(), withdrawn, move || {
                seen.fetch_add(1, Ordering::SeqCst);
                unreachable!()
            })
            .is_err()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let peer = peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        let WireFileCreateAction::Capture { scope, .. } = request.action else {
            panic!("withdrawn original executed")
        };
        Some(capture_reply(scope))
    });
    let original = prepared(&peer);
    let gate = Admission::default();
    let admitted = gate.clone();
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let ticket = coordinator
        .create_with(backend(), gate, move || {
            entered.send(()).unwrap();
            released.recv().unwrap();
            Ok((original, None))
        })
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(admitted.withdraw());
    release.send(()).unwrap();
    assert_eq!(
        finish(&ticket).error.unwrap().code,
        ErrorCode::StaleRevision
    );
}

#[test]
fn lost_reply_can_only_inspect_the_exact_in_memory_original() {
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let executes = Arc::new(AtomicUsize::new(0));
    let count = executes.clone();
    let peer = peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match request.action {
            WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
            WireFileCreateAction::Execute { intent, .. } => {
                count.fetch_add(1, Ordering::SeqCst);
                let receipt = receipt(intent.to_api().unwrap());
                entered.send(receipt.clone()).unwrap();
                released.lock().unwrap().recv().unwrap();
                original_reply(&receipt)
            }
            _ => panic!("original lane must neither inspect nor replay"),
        })
    });
    let prepared = prepared(&peer);
    let coordinator = Coordinator::default();
    let ticket = coordinator
        .create_with(backend(), Admission::default(), move || {
            Ok((prepared, None))
        })
        .unwrap();
    let receipt = waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    peer.disconnect("lost original reply");
    release.send(()).unwrap();
    let progress = finish(&ticket);
    assert!(
        progress.error.is_none(),
        "Unknown is a durably recorded observation, not a forged refusal"
    );
    let intent = progress.original.unwrap();
    assert_eq!(intent, receipt.intent);
    assert!(matches!(
        progress.observation,
        Some(FileCreateObservation::Unknown { .. })
    ));
    drop((ticket, peer));

    let key = receipt.intent.key.clone();
    let inspections = Arc::new(AtomicUsize::new(0));
    let count = inspections.clone();
    let replacement = self::peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        let WireFileCreateAction::Inspect { key: found } = request.action else {
            panic!("restart can only Inspect")
        };
        assert_eq!(found.to_api().unwrap(), key);
        count.fetch_add(1, Ordering::SeqCst);
        Some(original_reply(&receipt))
    });
    for _ in 0..2 {
        let requests = replacement.requests.clone();
        let ticket = coordinator
            .inspect(intent.clone(), move |original| {
                original.inspect_on(&requests)
            })
            .unwrap();
        let progress = finish(&ticket);
        assert!(progress.error.is_none());
        assert!(matches!(
            progress.observation,
            Some(FileCreateObservation::Record { record }) if matches!(record.status, FileOperationStatus::Completed { .. })
        ));
    }
    assert_eq!(inspections.load(Ordering::SeqCst), 2);
    assert_eq!(executes.load(Ordering::SeqCst), 1);
}

#[test]
fn bounds_are_fail_closed_and_an_executor_panic_settles_without_leaking_admission() {
    let coordinator = Coordinator::default();
    let mut permits = vec![];
    for index in 0..MAX_ACTIVE {
        permits.push(
            coordinator
                .hold_execution_slot(BackendId::parse(format!("b-{index}")).unwrap())
                .unwrap(),
        );
    }
    assert!(
        matches!(coordinator.hold_execution_slot(BackendId::parse("b-0").unwrap()), Err(failure) if failure.code == ErrorCode::Busy)
    );
    assert!(
        matches!(coordinator.hold_execution_slot(BackendId::parse("ninth").unwrap()), Err(failure) if failure.code == ErrorCode::Busy)
    );
    drop(permits);
    let ticket = coordinator
        .create_with(
            BackendId::parse("b-0").unwrap(),
            Admission::default(),
            || panic!("scripted executor loss"),
        )
        .unwrap();
    let progress = finish(&ticket);
    assert_eq!(progress.error.unwrap().code, ErrorCode::UnknownOutcome);
    wait_idle(&coordinator);
    drop(
        coordinator
            .hold_execution_slot(BackendId::parse("b-0").unwrap())
            .unwrap(),
    );
}

#[test]
fn admitted_creation_retains_the_acquired_workspace_and_outlives_ui_owners() {
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let releases = Arc::new(AtomicUsize::new(0));
    let peer = peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match request.action {
            WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
            WireFileCreateAction::Execute { intent, .. } => {
                entered.send(()).unwrap();
                released.lock().unwrap().recv().unwrap();
                original_reply(&receipt(intent.to_api().unwrap()))
            }
            _ => panic!("unexpected recovery"),
        })
    });
    let (acquired, lease) = peer.acquired(workspace(), releases.clone());
    let weak = Arc::downgrade(&lease);
    let coordinator = Coordinator::default();
    let admission = Admission::default();
    let ticket = coordinator
        .create(
            acquired,
            service(7),
            "alias".into(),
            "new.rs".into(),
            admission.clone(),
        )
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(
        !admission.withdraw(),
        "withdrawal cannot cancel accepted original custody"
    );
    drop((lease, coordinator));
    assert!(
        weak.upgrade().is_some(),
        "acquired owner must survive the UI owner"
    );
    assert_eq!(releases.load(Ordering::SeqCst), 0);
    release.send(()).unwrap();
    let progress = finish(&ticket);
    assert!(
        matches!(progress.observation, Some(FileCreateObservation::Record { record }) if matches!(record.status, FileOperationStatus::Completed { .. }))
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while weak.upgrade().is_some() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(releases.load(Ordering::SeqCst), 1);
}
