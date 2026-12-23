//! Public rename capture is an admission fence, not a startup lifetime token.
use octarium_api::{CommandResult, requests::RetainedOutcome};

use super::*;

fn refused(h: &mut Harness, command: Command, code: ErrorCode) {
    let starts = h.trace.lock().unwrap().start_calls;
    let effects = h.trace.lock().unwrap().commands.len();
    let request = h.backend.command(command).unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == code)
    );
    assert!(matches!(prompt_outcome(h, request.id()),
        RetainedOutcome::Command(Err(error)) if error.code == code));
    assert_eq!(h.trace.lock().unwrap().start_calls, starts);
    assert_eq!(h.trace.lock().unwrap().commands.len(), effects);
    assert!(h.worker.state.sessions.runtime_intents.is_empty());
    assert!(h.worker.state.interaction.renames.is_empty());
}

#[test]
fn rename_capture_refuses_foreign_service_and_stale_opening_before_startup_or_effect() {
    for attached in [false, true] {
        let mut h = harness();
        let key = if attached {
            open_and_attach(&mut h, "rename-capture-attached")
        } else {
            let key = h.session_key("rename-capture-dormant");
            h.worker.open_session(key.clone()).unwrap();
            key
        };
        let mut foreign = rename_command(&h, &key, "foreign".into());
        let Command::RenameSession {
            expected_service, ..
        } = &mut foreign
        else {
            unreachable!()
        };
        *expected_service = crate::backend::allocate_service_id(expected_service.backend.clone());
        refused(&mut h, foreign, ErrorCode::StaleService);
        let mut stale = rename_command(&h, &key, "stale".into());
        let Command::RenameSession {
            expected_opening_incarnation,
            ..
        } = &mut stale
        else {
            unreachable!()
        };
        *expected_opening_incarnation += 1;
        refused(&mut h, stale, ErrorCode::StaleRevision);
    }
}

#[test]
fn rename_capture_same_key_close_reopen_refuses_original_without_startup() {
    let mut h = harness();
    let key = h.session_key("rename-capture-aba");
    h.worker.open_session(key.clone()).unwrap();
    let original = rename_command(&h, &key, "old owner".into());
    let token = match h.worker.prepare_session_close(key.clone()).unwrap() {
        CommandResult::SessionClosePrepared { token, .. } => token,
        _ => panic!("actual close preparation"),
    };
    assert!(matches!(
        h.worker.commit_session_close(token).unwrap(),
        CommandResult::Applied { .. }
    ));
    assert!(!h.worker.state.sessions.contains(&key.session));
    h.worker.open_session(key.clone()).unwrap();
    refused(&mut h, original, ErrorCode::StaleRevision);
}

#[test]
fn rename_capture_dormant_admission_survives_normal_startup_incarnation_change_and_ack() {
    let mut h = harness();
    let key = h.session_key("rename-capture-startup");
    h.worker.open_session(key.clone()).unwrap();
    let before = public_snapshot(&mut h, &key);
    assert_eq!(before.generation, None);
    let request = h
        .backend
        .command(rename_command(&h, &key, "same retained owner".into()))
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    h.settle_start(&key.session);
    h.drain_runtime();
    assert_ne!(
        public_snapshot(&mut h, &key).opening.unwrap().incarnation,
        before.opening.unwrap().incarnation
    );
    assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    rename_ack(&mut h, &key);
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.command_count("set_session_name"), 1);
}

#[test]
fn rename_capture_from_before_actual_startup_transition_is_stale() {
    let mut h = harness();
    let key = h.session_key("rename-capture-started-before-admission");
    h.worker.open_session(key.clone()).unwrap();
    let original = rename_command(&h, &key, "old opening".into());
    let start = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    h.settle_start(&key.session);
    h.drain_runtime();
    assert!(matches!(
        start.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { .. }))
    ));
    refused(&mut h, original, ErrorCode::StaleRevision);
}
