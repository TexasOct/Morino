//! Fresh reserved startup owns Pathless selection through attachment and ACK.
use octarium_api::commands::{SettingsIntent, ThinkingChoice};
use octarium_sessions::resource::SessionResource;

use super::{super::super::ReservedPromptAcceptance, *};

fn start(h: &mut Harness, record: &WorkspaceReservationRecord) -> ReservedPromptAcceptance {
    let service = h.backend.inner.identity.service.clone();
    let original = h
        .backend
        .start_reserved_prompt(&service, winner(h, record))
        .unwrap();
    h.worker.inner.pump();
    original
}

fn schedule_start(h: &mut Harness, key: &SessionKey) {
    h.run_jobs(); // Opening catalog, not a runtime start.
    h.worker.inner.pump();
    assert!(
        h.worker
            .state
            .services
            .runtime
            .start_reservation(&key.session)
            .is_some()
    );
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert_eq!(h.command_count("prompt"), 0);
}

#[test]
fn reserved_fresh_start_pins_epoch_and_settings_until_exact_native_ack() {
    let (mut h, record) = fresh_fixture();
    let key = record.destination.clone();
    let original = start(&mut h, &record);
    assert!(h.worker.state.sessions.contains(&key.session));
    assert!(
        h.worker
            .state
            .services
            .runtime
            .fresh_start_pending(&key.session)
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .session_file
            .is_none()
    );
    schedule_start(&mut h, &key);
    h.settle_start(&key.session);
    h.settle_attached_settings(&key);
    {
        let trace = h.trace.lock().unwrap();
        assert_eq!(trace.start_calls, 1);
        assert_eq!(trace.fresh_epochs, vec![Some(record.membership_epoch)]);
        assert!(trace.starts[0].3.is_none());
        assert_eq!(trace.starts[0].4.model.as_ref().unwrap().provider, "p");
        assert_eq!(trace.starts[0].4.model.as_ref().unwrap().id, "m");
        assert_eq!(
            trace.starts[0].4.thinking.as_ref().unwrap().as_str(),
            "high"
        );
    }
    assert_eq!(h.command_count("prompt"), 1);
    assert!(original.try_poll().unwrap().is_none());
    let request = h.issued("prompt");
    assert!(ack(
        &mut h,
        &key,
        &request,
        true,
        ResponsePayload::Prompt { queued: false }
    ));
    let accepted = original.try_poll().unwrap().unwrap().unwrap();
    assert_eq!(accepted.request_id(), request);
    assert_eq!(
        accepted.armed().clone(),
        *h.worker
            .state
            .services
            .registry
            .workspace_dispatch_armed(&record.original.client, &record.original.intent.operation)
            .unwrap()
            .as_ref()
            .unwrap()
    );
    h.drain_runtime();
    assert_eq!(h.command_count("prompt"), 1);
}

#[test]
fn reserved_fresh_start_rejects_competing_settings_and_runtime_intents() {
    let (mut h, record) = fresh_fixture();
    let key = record.destination.clone();
    let original = start(&mut h, &record);
    let intents = [
        SettingsIntent::Refresh,
        SettingsIntent::Retry,
        SettingsIntent::Thinking(ThinkingChoice("low".into())),
    ];
    for intent in intents {
        assert_eq!(
            h.worker.settings(key.clone(), intent).unwrap_err().code,
            ErrorCode::Busy
        );
    }
    for command in [
        Command::EnsureSessionRuntime {
            session: key.clone(),
        },
        Command::DiscoverSessionCommands {
            session: key.clone(),
        },
    ] {
        let request = h.backend.command(command).unwrap();
        h.worker.inner.run_once();
        let RequestPoll::Ready(Err(error)) = request.try_poll().unwrap() else {
            panic!("competing continuation must refuse");
        };
        assert_eq!(error.code, ErrorCode::Busy);
    }
    h.settle_start(&key.session);
    h.settle_attached_settings(&key);
    assert_eq!(
        h.trace.lock().unwrap().fresh_epochs,
        vec![Some(record.membership_epoch)]
    );
    let request = h.issued("prompt");
    assert!(ack(
        &mut h,
        &key,
        &request,
        true,
        ResponsePayload::Prompt { queued: false }
    ));
    assert!(original.try_poll().unwrap().unwrap().is_ok());
}

#[test]
fn reserved_fresh_timeout_cancels_owner_and_stops_only_the_late_generation() {
    let (mut h, record) = fresh_fixture();
    let key = record.destination.clone();
    let original = start(&mut h, &record);
    schedule_start(&mut h, &key);
    let held = std::mem::take(&mut *h.jobs.lock().unwrap());
    h.worker.inner.expire_reserved_intake_for_test();
    h.worker.inner.pump();
    assert_eq!(
        original.try_poll().unwrap().unwrap().unwrap_err().code,
        ErrorCode::DeadlineExceeded
    );
    assert!(!h.worker.state.sessions.contains(&key.session));
    for job in held {
        job();
    }
    h.drain_runtime();
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.command_count("prompt"), 0);
    assert!(
        h.worker
            .state
            .services
            .runtime
            .lease(&key.session)
            .is_none()
    );
    let runtime = h.worker.state.services.runtime.test_runtime();
    let runtime = runtime.lock().unwrap();
    assert_eq!(runtime.stop_calls, vec![(key.session.clone(), 1)]);
    assert!(!runtime.running.contains_key(&key.session));
    assert!(matches!(
        h.worker
            .state
            .services
            .registry
            .arm_workspace_dispatch(&record)
            .unwrap(),
        WorkspaceDispatchAdmission::AlreadyArmed(_)
    ));
}

#[test]
fn reserved_fresh_cancellation_never_stops_a_replacement_owner() {
    let (mut h, record) = fresh_fixture();
    let key = record.destination.clone();
    let original = start(&mut h, &record);
    let old_owner = h.worker.state.sessions.sessions[&key.session].retained_owner();
    let summary = h.worker.state.sessions.sessions[&key.session]
        .summary()
        .clone();
    h.worker
        .state
        .sessions
        .insert(key.session.clone(), SessionResource::new(summary));
    h.worker.inner.expire_reserved_intake_for_test();
    h.worker.inner.pump();
    assert!(original.try_poll().unwrap().unwrap().is_err());
    assert!(
        !old_owner.same_owner(&h.worker.state.sessions.sessions[&key.session].retained_owner())
    );
    assert!(h.worker.state.services.runtime.is_open(&key.session));
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert_eq!(h.command_count("prompt"), 0);
    let runtime = h.worker.state.services.runtime.test_runtime();
    assert!(runtime.lock().unwrap().stop_calls.is_empty());
}
