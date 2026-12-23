//! Exact native ACK custody, not transport-admitted optimistic title changes.
use std::time::Instant;

use octarium_api::{
    CommandResult, SessionKey, SubscriptionPoll,
    requests::{RequestHandle, RequestPhase, RetainedOutcome},
};
use octarium_pi::protocol::DecodedRecord;
use octarium_sessions::resource::SessionResource;

use super::*;

fn pending(h: &mut Harness, key: &SessionKey, name: &str) -> RequestHandle<CommandResult> {
    let request = h
        .backend
        .command(rename_command(h, key, name.into()))
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    request
}

fn attached() -> (Harness, SessionKey) {
    let mut h = harness();
    let key = open_and_attach(&mut h, "native-rename-ack");
    (h, key)
}

#[test]
fn rename_requires_exact_native_ack_without_optimistic_title_or_publication() {
    let (mut h, key) = attached();
    let before = public_snapshot(&mut h, &key);
    let request = pending(&mut h, &key, "acknowledged name");
    let receipt = h.issued("set_session_name");
    let generation = h.worker.attached_generation(&key).unwrap();
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    for (id, verb, generation) in [
        (None, Some("set_session_name"), generation),
        (Some("wrong receipt"), Some("set_session_name"), generation),
        (Some(receipt.as_str()), None, generation),
        (Some(receipt.as_str()), Some("get_state"), generation),
        (
            Some(receipt.as_str()),
            Some("set_session_name"),
            generation + 1,
        ),
    ] {
        rename_response(&mut h, &key, generation, id, verb, true);
        assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
        assert_eq!(
            public_snapshot(&mut h, &key).summary.name,
            before.summary.name
        );
    }
    assert!(matches!(
        observation.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
    assert!(matches!(
        prompt_outcome(&mut h, request.id()),
        RetainedOutcome::Pending(RequestPhase::DownstreamAccepted)
    ));
    rename_ack(&mut h, &key);
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    assert_eq!(
        public_snapshot(&mut h, &key).summary.name.as_deref(),
        Some("acknowledged name")
    );
    let after = public_snapshot(&mut h, &key);
    rename_response(
        &mut h,
        &key,
        generation,
        Some(&receipt),
        Some("set_session_name"),
        false,
    );
    assert_eq!(
        format!("{:?}", public_snapshot(&mut h, &key)),
        format!("{after:?}")
    );
    assert_eq!(h.command_count("set_session_name"), 1);
}

#[test]
fn rejected_rename_retains_actual_native_error_and_never_changes_title() {
    let (mut h, key) = attached();
    let before = public_snapshot(&mut h, &key).summary.name;
    let request = pending(&mut h, &key, "must not appear");
    let receipt = h.issued("set_session_name");
    let generation = h.worker.attached_generation(&key).unwrap();
    rename_response(
        &mut h,
        &key,
        generation,
        Some(&receipt),
        Some("set_session_name"),
        false,
    );
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Rejected && error.detail == "rename denied exactly")
    );
    assert_eq!(public_snapshot(&mut h, &key).summary.name, before);
    assert!(
        matches!(prompt_outcome(&mut h, request.id()), RetainedOutcome::Command(Err(error)) if error.detail == "rename denied exactly")
    );
    assert!(h.worker.state.interaction.renames.is_empty());
}

#[test]
fn accepted_rename_timeout_is_unknown_once_busy_until_late_ack_without_replay() {
    let (mut h, key) = attached();
    let before = public_snapshot(&mut h, &key).summary.name;
    let request = pending(&mut h, &key, "late real name");
    h.worker
        .state
        .interaction
        .renames
        .get_mut(&key.session)
        .unwrap()
        .deadline = Instant::now();
    h.worker.inner.pump();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::UnknownOutcome)
    );
    assert_eq!(public_snapshot(&mut h, &key).summary.name, before);
    let competing = h
        .backend
        .command(rename_command(&h, &key, "competing".into()))
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(competing.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    for _ in 0..3 {
        h.worker.inner.pump();
    }
    assert_eq!(h.command_count("set_session_name"), 1);
    rename_ack(&mut h, &key);
    assert_eq!(
        public_snapshot(&mut h, &key).summary.name.as_deref(),
        Some("late real name")
    );
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::UnknownOutcome)
    );
    assert!(
        matches!(prompt_outcome(&mut h, request.id()), RetainedOutcome::Command(Err(error)) if error.code == ErrorCode::UnknownOutcome)
    );
    assert!(h.worker.state.interaction.renames.is_empty());
}

#[test]
fn acknowledged_rename_survives_publication_failure_without_resubmission() {
    let (mut h, key) = attached();
    let request = pending(&mut h, &key, "native effect remains");
    h.worker.inner.inner.hub.close().unwrap();
    rename_ack(&mut h, &key);
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .name
            .as_deref(),
        Some("native effect remains")
    );
    assert!(matches!(
        prompt_outcome(&mut h, request.id()),
        RetainedOutcome::Command(Ok(result)) if matches!(*result, CommandResult::Applied { .. })
    ));
    assert_eq!(h.command_count("set_session_name"), 1);
}

#[test]
fn accepted_rename_cancellation_is_too_late_and_retirement_consumes_observer_once() {
    let (mut h, key) = attached();
    let request = pending(&mut h, &key, "retired native request");
    assert_eq!(
        h.backend.cancel(request.id()).unwrap(),
        Cancellation::TooLate
    );
    let before = public_snapshot(&mut h, &key).summary.name;
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::UnknownOutcome)
    );
    assert!(h.worker.state.interaction.renames.is_empty());
    rename_ack(&mut h, &key);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .name,
        before
    );
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::UnknownOutcome)
    );
    assert_eq!(h.command_count("set_session_name"), 1);
}

#[test]
fn accepted_rename_cannot_settle_equal_key_replacement_owner_or_generation() {
    for same_generation in [false, true] {
        let (mut h, key) = attached();
        let request = pending(&mut h, &key, "must not reach replacement");
        let generation = h.worker.attached_generation(&key).unwrap();
        let receipt = h.issued("set_session_name");
        let summary = h.worker.state.sessions.sessions[&key.session]
            .summary()
            .clone();
        let mut replacement = SessionResource::new(summary);
        replacement
            .attach_runtime(if same_generation {
                generation
            } else {
                generation + 1
            })
            .unwrap();
        h.worker
            .state
            .sessions
            .sessions
            .insert(key.session.clone(), replacement);
        // Call the real correlation reducer directly before maintenance can clean
        // up, so the owner/generation guards cannot be hidden by receipt removal.
        let raw = serde_json::json!({"type":"response","id":receipt,"command":"set_session_name","success":true});
        let DecodedRecord::Response(response) = octarium_pi::protocol::decode_record(raw) else {
            panic!("response")
        };
        assert!(
            !h.worker
                .inner
                .project_session_response(&key.session, generation, response)
        );
        h.worker.inner.advance_renames(Instant::now());
        assert!(
            matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::UnknownOutcome)
        );
        assert_ne!(
            h.worker.state.sessions.sessions[&key.session]
                .summary()
                .name
                .as_deref(),
            Some("must not reach replacement")
        );
        assert!(h.worker.state.interaction.renames.is_empty());
    }
}

#[test]
fn accepted_rename_release_lifetime_invalidation_drops_observer_and_late_ack() {
    let (mut h, key) = attached();
    let request = pending(&mut h, &key, "released native request");
    let generation = h.worker.attached_generation(&key).unwrap();
    let receipt = h.issued("set_session_name");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let release = h
        .backend
        .command(Command::ReleaseSession { lease })
        .unwrap();
    h.worker.inner.run_once();
    h.run_jobs();
    h.drain_runtime();
    assert!(matches!(
        release.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::UnknownOutcome)
    );
    assert!(h.worker.state.interaction.renames.is_empty());
    rename_response(
        &mut h,
        &key,
        generation,
        Some(&receipt),
        Some("set_session_name"),
        true,
    );
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::UnknownOutcome)
    );
    assert_eq!(h.command_count("set_session_name"), 1);
}
