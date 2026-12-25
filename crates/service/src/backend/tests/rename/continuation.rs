//! The original rename owns its read/start continuation and terminal outcome.
use std::sync::atomic::{AtomicBool, Ordering};

use morino_agent_protocol::{
    AgentCapabilities, AgentIdentity, AgentKey, AgentProfile, AgentVersion, Capability,
};
use morino_api::{CommandResult, SessionKey, requests::RequestHandle};

use super::*;

struct MutableRenameProfile(AtomicBool);
impl AgentProfile for MutableRenameProfile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new("mutable-rename"),
            display_name: "Mutable Rename".into(),
            version: AgentVersion::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        if self.0.load(Ordering::SeqCst) {
            AgentCapabilities::none().with(Capability::SessionRename)
        } else {
            AgentCapabilities::none()
        }
    }
}

fn rename(h: &mut Harness, key: &SessionKey) -> RequestHandle<CommandResult> {
    let request = h
        .backend
        .command(rename_command(h, key, "retained rename".into()))
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    request
}

fn assert_failure(h: &mut Harness, request: &RequestHandle<CommandResult>, code: ErrorCode) {
    let RequestPoll::Ready(Err(error)) = request.try_poll().unwrap() else {
        panic!("original rename must fail")
    };
    assert_eq!(error.code, code);
    assert!(matches!(prompt_outcome(h, request.id()),
        morino_api::requests::RetainedOutcome::Command(Err(retained)) if retained == error));
    assert_eq!(h.command_count("set_session_name"), 0);
}

#[test]
fn concurrent_renames_serialize_original_names_on_one_attachment() {
    let mut h = harness();
    let key = h.session_key("rename-shared-startup");
    h.worker.open_session(key.clone()).unwrap();
    let mut requests = Vec::new();
    for name in ["first original", "second original"] {
        let request = h
            .backend
            .command(rename_command(&h, &key, name.into()))
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
        requests.push(request);
    }
    h.settle_start(&key.session);
    h.drain_runtime();
    assert!(matches!(
        requests[0].try_poll().unwrap(),
        RequestPoll::Pending
    ));
    assert!(
        matches!(requests[1].try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    rename_ack(&mut h, &key);
    assert!(matches!(
        requests[0].try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(
        public_snapshot(&mut h, &key).summary.name.as_deref(),
        Some("first original")
    );
    h.drain_runtime();
    assert_eq!(h.command_count("set_session_name"), 1);
}

#[test]
fn mixed_ensure_rename_catalog_failure_does_not_borrow_connect_authority() {
    let mut h = harness();
    let key = h.session_key("rename-mixed-read-failure");
    h.saved_fixture(&key.session.0);
    h.set_offline_reader(Arc::new(|_| Err("fixture catalog failure".into())));
    h.held_saved_open(&key);
    let ensure = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let request = rename(&mut h, &key);
    assert!(matches!(ensure.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    let history = h.jobs.lock().unwrap().remove(1).unwrap();
    let catalog = h.jobs.lock().unwrap().remove(1).unwrap();
    history();
    h.worker.inner.pump();
    assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    catalog();
    h.worker.inner.pump();
    assert_failure(&mut h, &request, ErrorCode::ReadFailed);
    h.settle_start(&key.session);
    h.drain_runtime();
    assert!(matches!(
        ensure.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { .. }))
    ));
    assert_failure(&mut h, &request, ErrorCode::ReadFailed);
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
}

#[test]
fn original_rename_deadline_covers_held_reads_without_late_start_or_replay() {
    let mut h = harness();
    let key = h.session_key("rename-read-deadline");
    h.saved_fixture(&key.session.0);
    h.held_saved_open(&key);
    let request = rename(&mut h, &key);
    let jobs = std::mem::take(&mut *h.jobs.lock().unwrap());
    assert!(!jobs.is_empty());
    h.worker.inner.expire_rename_observer(request.id());
    h.worker.inner.pump();
    assert_failure(&mut h, &request, ErrorCode::DeadlineExceeded);
    for job in jobs {
        job();
        h.worker.inner.pump();
    }
    h.drain_runtime();
    assert_failure(&mut h, &request, ErrorCode::DeadlineExceeded);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
}

#[test]
fn original_rename_deadline_cannot_be_revived_by_late_attachment() {
    let mut h = harness();
    let key = h.session_key("rename-start-deadline");
    h.worker.open_session(key.clone()).unwrap();
    let request = rename(&mut h, &key);
    assert!(
        h.worker
            .state
            .services
            .runtime
            .start_reservation(&key.session)
            .is_some()
    );
    let jobs = std::mem::take(&mut *h.jobs.lock().unwrap());
    h.worker.inner.expire_rename_observer(request.id());
    h.worker.inner.pump();
    assert_failure(&mut h, &request, ErrorCode::DeadlineExceeded);
    for job in jobs {
        std::thread::spawn(job).join().unwrap();
    }
    h.drain_runtime();
    assert_failure(&mut h, &request, ErrorCode::DeadlineExceeded);
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_ne!(
        public_snapshot(&mut h, &key).summary.name.as_deref(),
        Some("retained rename")
    );
}

#[test]
fn original_rename_retains_native_start_failure_without_resubmission() {
    let mut h = harness();
    let key = h.session_key("rename-native-failure");
    h.worker.open_session(key.clone()).unwrap();
    let message = "原始 rename failure\nsecond line";
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .start_error = Some(message.into());
    let request = rename(&mut h, &key);
    let jobs = std::mem::take(&mut *h.jobs.lock().unwrap());
    for job in jobs {
        std::thread::spawn(job).join().unwrap();
    }
    h.drain_runtime();
    assert_failure(&mut h, &request, ErrorCode::WorkerFailed);
    let RequestPoll::Ready(Err(error)) = request.try_poll().unwrap() else {
        unreachable!()
    };
    assert_eq!(error.detail, message);
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_ne!(
        public_snapshot(&mut h, &key).summary.name.as_deref(),
        Some("retained rename")
    );
}

#[test]
fn backend_retirement_settles_pending_rename_and_fences_late_start() {
    let mut h = harness();
    let key = h.session_key("rename-retirement");
    h.worker.open_session(key.clone()).unwrap();
    let request = rename(&mut h, &key);
    let jobs = std::mem::take(&mut *h.jobs.lock().unwrap());
    assert!(!jobs.is_empty());
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Closed)
    );
    for job in jobs {
        std::thread::spawn(job).join().unwrap();
    }
    h.worker.inner.pump();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Closed)
    );
    assert_eq!(h.command_count("set_session_name"), 0);
}

#[test]
fn continuation_revalidates_capability_before_dispatch() {
    let profile = Arc::new(MutableRenameProfile(AtomicBool::new(true)));
    let mut h = harness_with_agent_policy(None, None, None, None, profile.clone());
    let key = h.session_key("rename-capability-retired");
    h.worker.open_session(key.clone()).unwrap();
    let request = rename(&mut h, &key);
    profile.0.store(false, Ordering::SeqCst);
    h.settle_start(&key.session);
    h.drain_runtime();
    assert_failure(&mut h, &request, ErrorCode::Unsupported);
    assert_ne!(
        public_snapshot(&mut h, &key).summary.name.as_deref(),
        Some("retained rename")
    );
}

#[test]
fn prepared_release_with_held_reads_settles_without_waiting_for_rename_deadline() {
    let mut h = harness();
    let key = h.session_key("rename-held-prepared");
    h.saved_fixture(&key.session.0);
    h.held_saved_open(&key);
    let request = rename(&mut h, &key);
    let _preparation = exact_preparation(&mut h);
    h.worker.inner.pump();
    // Preparation invalidates the held opening; it must settle now rather
    // than wait for reads that no longer own publication authority.
    assert_failure(&mut h, &request, ErrorCode::ReadFailed);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
}

#[test]
fn prepared_release_before_attachment_rejects_rename_continuation() {
    let mut h = harness();
    let key = h.session_key("rename-prepared-continuation");
    h.worker.open_session(key.clone()).unwrap();
    let request = rename(&mut h, &key);
    let _preparation = exact_preparation(&mut h);
    h.worker.inner.pump();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    h.settle_start(&key.session);
    h.drain_runtime();
    assert_failure(&mut h, &request, ErrorCode::Busy);
}
