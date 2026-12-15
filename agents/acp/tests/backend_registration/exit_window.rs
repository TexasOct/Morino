//! ACP backend exit-window regression tests through LocalBackendHost.

use super::*;

fn prepare_session_close(
    handle: &octarium_api::BackendHandle,
    session: &octarium_api::SessionKey,
) -> (
    octarium_api::identity::PreparationToken,
    Option<octarium_api::identity::RuntimeLease>,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let prepare = retry(|| {
            handle.command(Command::PrepareSessionClose {
                session: session.clone(),
            })
        });
        match prepare.wait_timeout(Duration::from_secs(5)).unwrap() {
            RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared {
                token, lease, ..
            })) => {
                return (token, lease);
            }
            RequestPoll::Ready(Err(err)) if err.code == octarium_api::ErrorCode::Busy => {
                assert!(
                    Instant::now() < deadline,
                    "PrepareSessionClose remained Busy: {err:?}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            other => panic!("PrepareSessionClose after ACP disconnect must succeed, got {other:?}"),
        }
    }
}

#[test]
fn acp_disconnect_during_exit_window_allows_close_and_stop_without_stale_generation() {
    let config = AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        "disconnect".into(),
    ]);
    with_session(config, |handle, session| {
        let initial = await_settings(handle, session, |s| {
            s.confirmed_lease.is_some() && s.operation.is_none()
        });
        let lease = initial.confirmed_lease.clone().expect("initial lease");

        // Trigger os._exit(7) inside session/prompt -> enters exit window immediately.
        let prompt = retry(|| {
            handle.command(Command::Prompt {
                session: session.clone(),
                text: "trigger disconnect".into(),
                mode: PromptMode::Prompt,
            })
        });
        let _ = prompt.wait_timeout(Duration::from_secs(5)).unwrap();

        // PrepareSessionClose and StopWork after disconnect must never surface StaleGeneration.
        let stop = retry(|| {
            handle.command(Command::StopWork {
                lease: lease.clone(),
            })
        });
        if let RequestPoll::Ready(Err(err)) = stop.wait_timeout(Duration::from_secs(5)).unwrap() {
            assert_ne!(
                err.code,
                octarium_api::ErrorCode::StaleGeneration,
                "StopWork after ACP disconnect must not expose StaleGeneration: {err:?}"
            );
        }

        let (token, prepared_lease) = prepare_session_close(handle, session);
        let commit = retry(|| {
            handle.command(Command::CommitSessionClose {
                token: token.clone(),
            })
        });
        let commit_res = commit.wait_timeout(Duration::from_secs(5)).unwrap();
        if prepared_lease.is_none() {
            assert!(
                matches!(commit_res, RequestPoll::Ready(Ok(_))),
                "CommitSessionClose after ACP disconnect failed: {commit_res:?}"
            );
        } else if let RequestPoll::Ready(Err(err)) = commit_res {
            assert_ne!(
                err.detail, "retained generation no longer matches actual runtime ownership",
                "CommitSessionClose must never fail with legacy ownership mismatch: {err:?}"
            );
            assert!(
                matches!(
                    err.code,
                    octarium_api::ErrorCode::StaleRevision
                        | octarium_api::ErrorCode::StaleGeneration
                ),
                "unexpected CommitSessionClose failure after natural exit between prepare and commit: {err:?}"
            );
            let cancel = retry(|| {
                handle.command(Command::CancelSessionClose {
                    token: token.clone(),
                })
            });
            assert!(matches!(
                cancel.wait_timeout(Duration::from_secs(5)).unwrap(),
                RequestPoll::Ready(Ok(_))
            ));
            let (retry_token, _) = prepare_session_close(handle, session);
            let retry_commit = retry(|| {
                handle.command(Command::CommitSessionClose {
                    token: retry_token.clone(),
                })
            });
            let retry_res = retry_commit.wait_timeout(Duration::from_secs(5)).unwrap();
            assert!(
                matches!(retry_res, RequestPoll::Ready(Ok(_))),
                "CommitSessionClose after re-prepare must succeed: {retry_res:?}"
            );
        } else {
            assert!(
                matches!(commit_res, RequestPoll::Ready(Ok(_))),
                "CommitSessionClose after ACP disconnect failed: {commit_res:?}"
            );
        }
    });
}

#[test]
fn acp_disconnect_after_exit_observed_commits_close_on_first_attempt() {
    let config = AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        "disconnect".into(),
    ]);
    with_session(config, |handle, session| {
        let initial = await_settings(handle, session, |s| {
            s.confirmed_lease.is_some() && s.operation.is_none()
        });
        let lease = initial.confirmed_lease.clone().expect("initial lease");

        let prompt = retry(|| {
            handle.command(Command::Prompt {
                session: session.clone(),
                text: "trigger disconnect".into(),
                mode: PromptMode::Prompt,
            })
        });
        let _ = prompt.wait_timeout(Duration::from_secs(5)).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let query = retry(|| {
                handle.query(Query::Session {
                    session: session.clone(),
                })
            });
            if let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
                query.wait_timeout(Duration::from_secs(3)).unwrap()
                && !matches!(
                    snapshot.runtime,
                    octarium_domain::RuntimeState::Idle | octarium_domain::RuntimeState::Running
                )
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "session never projected ACP disconnect before close"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        let stop = retry(|| {
            handle.command(Command::StopWork {
                lease: lease.clone(),
            })
        });
        match stop.wait_timeout(Duration::from_secs(5)).unwrap() {
            RequestPoll::Ready(Err(err)) => {
                assert_eq!(
                    err.code,
                    octarium_api::ErrorCode::NotRunning,
                    "StopWork after projected disconnect must return NotRunning, got {err:?}"
                );
            }
            other => panic!("StopWork after projected disconnect unexpected outcome: {other:?}"),
        }

        let (token, prepared_lease) = prepare_session_close(handle, session);
        assert_eq!(prepared_lease, None);

        let commit = retry(|| {
            handle.command(Command::CommitSessionClose {
                token: token.clone(),
            })
        });
        let commit_res = commit.wait_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(commit_res, RequestPoll::Ready(Ok(_))),
            "CommitSessionClose after projected disconnect must succeed on first attempt: {commit_res:?}"
        );
    });
}
