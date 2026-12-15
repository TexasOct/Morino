//! ACP backend exit-window regression tests through LocalBackendHost.

use super::*;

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

        let prepare = retry(|| {
            handle.command(Command::PrepareSessionClose {
                session: session.clone(),
            })
        });
        let RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared { token, .. })) =
            prepare.wait_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("PrepareSessionClose after ACP disconnect must succeed");
        };
        let commit = retry(|| {
            handle.command(Command::CommitSessionClose {
                token: token.clone(),
            })
        });
        assert!(matches!(
            commit.wait_timeout(Duration::from_secs(5)).unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
    });
}
