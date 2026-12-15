//! Deterministic P0 exit-window regression tests at the LocalBackend business seam.

use octarium_api::CommandResult;

use super::*;

fn enter_exit_window(
    h: &mut Harness,
    key: &octarium_api::identity::SessionKey,
    pre_polled: bool,
) -> octarium_api::identity::RuntimeLease {
    let lease = h
        .worker
        .state
        .services
        .runtime
        .lease(&key.session)
        .expect("attached lease");
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .running
        .remove(&key.session);
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation: lease.generation,
        kind: crate::pi::process::RuntimeEventKind::Exited { code: Some(7) },
    });
    if pre_polled {
        assert!(h.worker.state.services.runtime.request_poll());
        h.run_jobs();
        let _ = h
            .worker
            .state
            .services
            .runtime
            .drain(Duration::from_millis(20));
        assert!(h.worker.state.services.runtime.queued_events() > 0);
    }
    assert_eq!(
        h.worker.attached_generation(key),
        Some(lease.generation),
        "retained generation must still be G1 in the exit window"
    );
    lease
}

#[test]
fn p0_stop_work_during_exit_window_never_returns_stale_generation_or_fabricates_clear() {
    for pre_polled in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, &format!("stop-exit-window-{pre_polled}"));
        let lease = enter_exit_window(&mut h, &key, pre_polled);

        let stop = h
            .backend
            .command(Command::StopWork {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        h.run_jobs();
        h.worker.inner.pump();
        h.run_jobs();
        h.worker.inner.pump();

        let outcome = stop.try_poll().unwrap();
        let RequestPoll::Ready(result) = outcome else {
            panic!(
                "pre_polled={pre_polled}: StopWork must settle after exit drain, got {outcome:?}"
            );
        };
        assert!(
            !matches!(&result, Err(err) if err.code == ErrorCode::StaleGeneration),
            "pre_polled={pre_polled}: StopWork in exit window leaked StaleGeneration: {result:?}"
        );
        assert!(
            matches!(&result, Err(err) if err.code == ErrorCode::NotRunning),
            "pre_polled={pre_polled}: StopWork after same-generation exit must settle cleanly as NotRunning without fabricating ClearQueue/Abort success: {result:?}"
        );
        assert_eq!(h.command_count("clear_queue"), 0);
        assert_eq!(h.command_count("abort"), 0);
        assert_eq!(h.worker.attached_generation(&key), None);
    }
}

#[test]
fn p0_clear_queue_during_exit_window_never_returns_stale_generation() {
    for pre_polled in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, &format!("clear-exit-window-{pre_polled}"));
        let lease = enter_exit_window(&mut h, &key, pre_polled);

        let clear = h
            .backend
            .command(Command::ClearQueue {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        h.run_jobs();
        h.worker.inner.pump();
        h.run_jobs();
        h.worker.inner.pump();

        let outcome = clear.try_poll().unwrap();
        let RequestPoll::Ready(result) = outcome else {
            panic!("pre_polled={pre_polled}: ClearQueue must settle after exit drain");
        };
        assert!(
            !matches!(&result, Err(err) if err.code == ErrorCode::StaleGeneration),
            "pre_polled={pre_polled}: ClearQueue in exit window leaked StaleGeneration: {result:?}"
        );
        assert!(
            matches!(&result, Err(err) if err.code == ErrorCode::NotRunning),
            "pre_polled={pre_polled}: ClearQueue after same-generation exit should report NotRunning: {result:?}"
        );
        assert_eq!(h.command_count("clear_queue"), 0);
        assert_eq!(h.worker.attached_generation(&key), None);
    }
}

#[test]
fn p0_prepare_session_close_during_exit_window_reconciles_and_commits_cleanly() {
    for pre_polled in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, &format!("close-exit-window-{pre_polled}"));
        let _lease = enter_exit_window(&mut h, &key, pre_polled);

        let prepare = h
            .backend
            .command(Command::PrepareSessionClose {
                session: key.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        h.run_jobs();
        h.worker.inner.pump();
        h.run_jobs();
        h.worker.inner.pump();

        let outcome = prepare.try_poll().unwrap();
        let RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared { token, .. })) = outcome
        else {
            panic!(
                "pre_polled={pre_polled}: PrepareSessionClose during exit window must succeed after reconciling exit, got {outcome:?}"
            );
        };

        let commit = h
            .backend
            .command(Command::CommitSessionClose { token })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            commit.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        assert!(!h.worker.state.sessions.contains(&key.session));
    }
}

#[test]
fn p0_prepare_workspace_release_during_exit_window_reconciles_without_stale_generation() {
    for pre_polled in [false, true] {
        let mut h = harness();
        let alive = open_and_attach(&mut h, &format!("ws-alive-{pre_polled}"));
        let exiting = open_and_attach(&mut h, &format!("ws-exiting-{pre_polled}"));
        let _ = enter_exit_window(&mut h, &exiting, pre_polled);

        let prepare = h
            .backend
            .command(Command::PrepareWorkspaceRelease {
                workspace: h.workspace.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        h.run_jobs();
        h.worker.inner.pump();
        h.run_jobs();
        h.worker.inner.pump();

        let outcome = prepare.try_poll().unwrap();
        let RequestPoll::Ready(Ok(CommandResult::Prepared(preparation))) = outcome else {
            panic!(
                "pre_polled={pre_polled}: PrepareWorkspaceRelease must reconcile exiting session cleanly, got {outcome:?}"
            );
        };
        assert_eq!(preparation.leases.len(), 1);
        assert_eq!(preparation.leases[0].session, alive);

        exact_approve(&mut h, &preparation);
        let commit = h
            .backend
            .command(Command::CommitWorkspaceRelease {
                token: preparation.token,
            })
            .unwrap();
        h.worker.inner.run_once();
        h.run_jobs();
        h.worker.inner.pump();
        assert!(matches!(
            commit.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ));
        assert!(!h.worker.state.sessions.contains(&alive.session));
        assert!(!h.worker.state.sessions.contains(&exiting.session));
    }
}

#[test]
fn p0_release_session_during_exit_window_settles_with_proven_exit_and_rejects_replacement() {
    // 1) ReleaseSession during T3..T7 settles idempotently when Exited(G1) proves G1 ended.
    for pre_polled in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, &format!("release-exit-window-{pre_polled}"));
        let lease = enter_exit_window(&mut h, &key, pre_polled);

        let release = h
            .backend
            .command(Command::ReleaseSession {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        h.run_jobs();
        h.worker.inner.pump();
        h.run_jobs();
        h.worker.inner.pump();

        assert!(
            matches!(
                release.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Released { lease: actual })) if actual == lease
            ),
            "pre_polled={pre_polled}: ReleaseSession during exit window must settle with Released when Exited(G1) drains"
        );
        assert_eq!(h.worker.attached_generation(&key), None);
    }

    // 2) Replacement G2 strictly rejects G1 release/close preparation with StaleGeneration.
    let mut h = harness();
    let key = open_and_attach(&mut h, "release-replaced");
    let g1_lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let mut g2_req =
        octarium_agent_protocol::AgentLaunchRequest::new(key.session.clone(), &h.project_root);
    g2_req.storage_root = Some(h.worker.state.services.runtime.session_root().to_path_buf());
    let g2 = h
        .worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .start(g2_req)
        .unwrap()
        .generation;
    assert_ne!(g2, g1_lease.generation);
    let release = h
        .backend
        .command(Command::ReleaseSession {
            lease: g1_lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    h.run_jobs();
    h.worker.inner.pump();
    assert!(matches!(
        release.try_poll().unwrap(),
        RequestPoll::Ready(Err(err)) if err.code == ErrorCode::StaleGeneration
    ));
}

#[test]
fn p0_new_prompt_during_exit_window_waits_for_drain_then_recovers_generation_once() {
    for pre_polled in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, &format!("prompt-exit-window-{pre_polled}"));
        let g1 = enter_exit_window(&mut h, &key, pre_polled);

        let prompt = admit_test_prompt(&mut h, &key, "continue after exit window");
        assert!(
            matches!(prompt.try_poll().unwrap(), RequestPoll::Pending),
            "pre_polled={pre_polled}: prompt in exit window was not Pending: {:?}",
            prompt.try_poll().unwrap()
        );

        for _ in 0..8 {
            h.run_jobs();
            h.worker.inner.pump();
            if matches!(prompt.try_poll().unwrap(), RequestPoll::Ready(_)) {
                break;
            }
        }

        let outcome = prompt.try_poll().unwrap();
        let _receipt = match outcome {
            RequestPoll::Ready(Ok(CommandResult::Delivered(receipt)))
                if receipt.lease.generation > g1.generation =>
            {
                receipt
            }
            other => {
                panic!(
                    "pre_polled={pre_polled}: Prompt during exit window must wait for G1 exit then start G2 once, got {other:?}"
                );
            }
        };
        let sent_prompts: Vec<_> = h
            .trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .filter(|(s, _, cmd)| s == &key.session && cmd["type"] == "prompt")
            .map(|(_, _, cmd)| cmd["message"].as_str().unwrap_or_default().to_owned())
            .collect();
        assert_eq!(
            sent_prompts,
            vec!["first prompt", "continue after exit window"]
        );
    }
}

#[test]
fn p0_prepare_workspace_release_token_invalidated_when_session_replaced_before_commit() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "ws-replaced-token");
    let preparation = exact_preparation(&mut h);
    exact_approve(&mut h, &preparation);

    // Replace runtime directly before commit -> must fail StaleGeneration!
    let mut g2_req =
        octarium_agent_protocol::AgentLaunchRequest::new(key.session.clone(), &h.project_root);
    g2_req.storage_root = Some(h.worker.state.services.runtime.session_root().to_path_buf());
    let _g2 = h
        .worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .start(g2_req)
        .unwrap()
        .generation;

    let commit = h
        .backend
        .command(Command::CommitWorkspaceRelease {
            token: preparation.token,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        commit.try_poll().unwrap(),
        RequestPoll::Ready(Err(err)) if err.code == ErrorCode::StaleGeneration
    ));
}
