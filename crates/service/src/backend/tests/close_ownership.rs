//! Connection EOF abandons only uncommitted session-close custody.
use std::time::Instant;

use octarium_api::{CommandResult, SessionCloseOwner, SessionKey, identity::PreparationToken};

use super::{preparation::hold_poll, *};
use crate::backend::lifecycle::SESSION_CLOSE_PREPARATION_TTL;

fn prepare_command(h: &Harness, key: &SessionKey, variant: usize) -> Command {
    let incarnation = h.worker.state.sessions.opening.open_epochs[&key.session];
    let lease = h.worker.state.services.runtime.lease(&key.session);
    match variant {
        0 => Command::PrepareSessionClose {
            session: key.clone(),
        },
        1 => Command::PrepareSessionCloseAt {
            session: key.clone(),
            incarnation,
            lease,
        },
        _ => Command::PrepareSessionCloseAtBy {
            session: key.clone(),
            incarnation,
            lease,
            admission_deadline: Instant::now() + Duration::from_secs(1),
        },
    }
}

fn prepare(
    h: &mut Harness,
    key: &SessionKey,
    owner: &SessionCloseOwner,
    variant: usize,
) -> PreparationToken {
    let pending = h
        .backend
        .session_close_command(prepare_command(h, key, variant), owner.clone())
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared { token, .. })) =
        pending.try_poll().unwrap()
    else {
        panic!("original prepare must succeed");
    };
    token
}

#[test]
fn eof_before_execution_refuses_every_prepare_variant_without_creating_a_fence() {
    for variant in 0..3 {
        let mut h = harness();
        let key = open_and_attach(&mut h, "queued-close");
        let owner = SessionCloseOwner::default();
        let pending = h
            .backend
            .session_close_command(prepare_command(&h, &key, variant), owner.clone())
            .unwrap();
        owner.revoke();
        h.worker.inner.run_once();
        assert!(
            matches!(pending.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Cancelled)
        );
        assert!(h.worker.state.lifecycle.session_closes.is_empty());
        assert!(h.worker.state.sessions.contains(&key.session));
        assert!(
            h.worker
                .state
                .services
                .runtime
                .test_runtime()
                .lock()
                .unwrap()
                .stop_calls
                .is_empty()
        );
    }
}

#[test]
fn eof_after_preparation_cleans_every_variant_without_receipt_observation_or_queue_room() {
    for variant in 0..3 {
        let mut h = harness();
        let key = open_and_attach(&mut h, "prepared-close");
        let owner = SessionCloseOwner::default();
        let pending = h
            .backend
            .session_close_command(prepare_command(&h, &key, variant), owner.clone())
            .unwrap();
        h.worker.inner.run_once();
        assert_eq!(h.worker.state.lifecycle.session_closes.len(), 1);
        // No caller ever reads the successful preparation receipt.
        drop(pending);
        let _queued: Vec<_> = (0..REQUEST_CAPACITY)
            .map(|_| {
                h.backend
                    .command(Command::SetSessionTitle {
                        session: key.clone(),
                        name: Some("still open".into()),
                    })
                    .unwrap()
            })
            .collect();
        owner.revoke();
        owner.revoke();
        h.worker.inner.run_once();
        assert!(h.worker.state.lifecycle.session_closes.is_empty());
        assert!(h.worker.state.sessions.contains(&key.session));
        assert!(
            h.worker
                .state
                .services
                .runtime
                .test_runtime()
                .lock()
                .unwrap()
                .stop_calls
                .is_empty()
        );
    }
}

#[test]
fn eof_during_physical_capture_refuses_original_prepare_and_queued_commit() {
    for commit in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "capture-close");
        let owner = SessionCloseOwner::default();
        let token = commit.then(|| prepare(&mut h, &key, &owner, 0));
        let held = hold_poll(&mut h);
        let command = match token {
            Some(token) => Command::CommitSessionClose { token },
            None => prepare_command(&h, &key, 2),
        };
        let pending = h
            .backend
            .session_close_command(command, owner.clone())
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(pending.try_poll().unwrap(), RequestPoll::Pending));
        owner.revoke();
        // Revocation must settle even before the contended runtime mutex unlocks.
        h.worker.inner.run_once();
        assert!(
            matches!(pending.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Cancelled)
        );
        assert!(h.worker.state.lifecycle.session_closes.is_empty());
        drop(held);
        h.drain_runtime();
        h.worker.inner.pump();
        assert!(h.worker.state.sessions.contains(&key.session));
        assert!(
            h.worker
                .state
                .services
                .runtime
                .test_runtime()
                .lock()
                .unwrap()
                .stop_calls
                .is_empty()
        );
    }
}

#[test]
fn foreign_connection_cannot_finish_or_abandon_another_preparation() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "foreign-close");
    let owner = SessionCloseOwner::default();
    let stranger = SessionCloseOwner::default();
    let token = prepare(&mut h, &key, &owner, 0);
    for command in [
        Command::CancelSessionClose {
            token: token.clone(),
        },
        Command::CommitSessionClose {
            token: token.clone(),
        },
    ] {
        let request = h
            .backend
            .session_close_command(command.clone(), stranger.clone())
            .unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Rejected)
        );
        // An unscoped local command cannot bypass connection custody either.
        let request = h.backend.command(command).unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Rejected)
        );
    }
    stranger.revoke();
    h.worker.inner.run_once();
    assert!(
        h.worker
            .state
            .lifecycle
            .session_closes
            .contains_key(&token.sequence)
    );
    let cancelled = h
        .backend
        .session_close_command(Command::CancelSessionClose { token }, owner)
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        cancelled.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(h.worker.state.sessions.contains(&key.session));
    assert!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls
            .is_empty()
    );
}

#[test]
fn admitted_commit_continues_exact_release_after_eof() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "committed-close");
    let owner = SessionCloseOwner::default();
    let token = prepare(&mut h, &key, &owner, 0);
    let request = h
        .backend
        .session_close_command(Command::CommitSessionClose { token }, owner.clone())
        .unwrap();
    h.worker.inner.run_once();
    assert!(h.worker.state.lifecycle.session_closes.is_empty());
    owner.revoke();
    for _ in 0..4 {
        h.drain_runtime();
        h.worker.inner.pump();
    }
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(!h.worker.state.sessions.contains(&key.session));
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls
            .len(),
        1
    );
}

#[test]
fn eof_preserves_local_preparation_and_fresh_connection_custody() {
    let mut h = harness();
    let local = open_and_attach(&mut h, "local-close");
    let remote = open_and_attach(&mut h, "remote-close");
    let local_request = h.backend.command(prepare_command(&h, &local, 0)).unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared {
        token: local_token, ..
    })) = local_request.try_poll().unwrap()
    else {
        panic!("local prepare");
    };
    let old = SessionCloseOwner::default();
    let stale = prepare(&mut h, &remote, &old, 0);
    old.revoke();
    h.worker.inner.run_once();
    assert!(
        h.worker
            .state
            .lifecycle
            .session_closes
            .contains_key(&local_token.sequence)
    );
    assert!(
        !h.worker
            .state
            .lifecycle
            .session_closes
            .contains_key(&stale.sequence)
    );
    let fresh = SessionCloseOwner::default();
    let current = prepare(&mut h, &remote, &fresh, 0);
    let late = h
        .backend
        .session_close_command(Command::CancelSessionClose { token: stale }, fresh)
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        late.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    assert!(
        h.worker
            .state
            .lifecycle
            .session_closes
            .contains_key(&current.sequence)
    );
    let cancel_local = h
        .backend
        .command(Command::CancelSessionClose { token: local_token })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        cancel_local.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
}

#[test]
fn stale_uncommitted_close_preparation_expires_after_ttl() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "expired-close");
    let owner = SessionCloseOwner::default();
    let token = prepare(&mut h, &key, &owner, 0);
    h.worker
        .state
        .lifecycle
        .session_closes
        .get_mut(&token.sequence)
        .unwrap()
        .created_at = Instant::now() - SESSION_CLOSE_PREPARATION_TTL - Duration::from_secs(1);
    assert_eq!(h.worker.abandon_session_closes(), 1);
    assert!(h.worker.state.lifecycle.session_closes.is_empty());
    assert!(h.worker.state.sessions.contains(&key.session));
    assert!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls
            .is_empty()
    );
}
