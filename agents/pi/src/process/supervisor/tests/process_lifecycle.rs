//! Process start, stop, release, forced kill and generation replacement.

use super::*;

#[cfg(unix)]
#[test]
fn selected_startup_passes_separate_arguments_before_the_first_prompt() {
    use std::os::unix::fs::PermissionsExt as _;
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("selected-pi");
    std::fs::write(&script, "#!/bin/sh\nprintf '%s\\n' \"$@\" > argv\nIFS= read -r first\nprintf '%s\\n' \"$first\" > first-prompt\ncat > /dev/null\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut supervisor = RuntimeSupervisor::new(script);
    let id = SessionId::new("selected");
    let selection = crate::history::saved::RecordedSelection {
        model: Some(crate::protocol::ModelIdentity {
            provider: "fixture provider".into(),
            id: "model with spaces/$literal".into(),
        }),
        thinking: Some(crate::protocol::ThinkingLevel::Max),
        ..Default::default()
    };
    supervisor
        .start_selected(
            id.clone(),
            directory.path(),
            directory.path(),
            None,
            &selection,
        )
        .unwrap();
    supervisor
        .send_command(&id, json!({"type":"prompt","message":"first"}))
        .unwrap();
    let first = directory.path().join("first-prompt");
    assert!(fake_process::wait_for_marker_path(
        &first,
        Duration::from_secs(5)
    ));
    assert!(matches!(
        supervisor.stop(&id, Duration::from_secs(5)),
        RuntimeStopOutcome::Stopped { code: Some(0), .. }
    ));
    let argv = std::fs::read_to_string(directory.path().join("argv")).unwrap();
    let args = argv.lines().collect::<Vec<_>>();
    assert_eq!(
        &args[args.len() - 6..],
        [
            "--provider",
            "fixture provider",
            "--model",
            "model with spaces/$literal",
            "--thinking",
            "max"
        ]
    );
    assert_eq!(
        serde_json::from_str::<Value>(&std::fs::read_to_string(first).unwrap()).unwrap()["message"],
        "first"
    );
}

#[cfg(unix)]
#[test]
fn session_file_native_header_is_validated_without_using_the_local_key() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::graceful_script(directory.path());
    let file = directory.path().join("history.jsonl");
    let requested = SessionId::new("requested");
    let mut supervisor = RuntimeSupervisor::new(&script);

    std::fs::write(&file, "{\"type\":\"message\"}\n").unwrap();
    let error = supervisor
        .start(
            requested.clone(),
            directory.path(),
            directory.path(),
            Some(&file),
        )
        .unwrap_err();
    assert!(error.to_string().contains("no valid session identity"));
    assert!(!fake_process::ready_path(directory.path()).exists());

    std::fs::remove_file(&file).unwrap();
    let error = supervisor
        .start(
            requested.clone(),
            directory.path(),
            directory.path(),
            Some(&file),
        )
        .unwrap_err();
    assert!(error.to_string().contains("failed to read Pi session"));
    assert!(!fake_process::ready_path(directory.path()).exists());

    std::fs::write(
        &file,
        format!(
            "{{\"type\":\"session\",\"id\":\"native-other\",\"cwd\":{}}}\n",
            json!(directory.path().to_str().unwrap())
        ),
    )
    .unwrap();
    assert_eq!(
        supervisor
            .start(
                requested.clone(),
                directory.path(),
                directory.path(),
                Some(&file)
            )
            .unwrap(),
        1
    );
    assert!(fake_process::wait_for_marker_path(
        &fake_process::ready_path(directory.path()),
        Duration::from_secs(5)
    ));
    let _ = supervisor.stop(&requested, Duration::from_secs(2));
}

#[cfg(unix)]
#[test]
fn release_closes_input_so_the_process_exits_without_blocking() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::graceful_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script.as_path());
    let session = SessionId::new("a");
    fake_process::start(&mut supervisor, directory.path(), &session);
    assert!(fake_process::wait_for_marker_path(
        &fake_process::ready_path(directory.path()),
        Duration::from_secs(5)
    ));
    assert!(supervisor.is_running(&session));

    let started = Instant::now();
    supervisor.release(&session);
    assert!(started.elapsed() < Duration::from_millis(250));
    assert!(!supervisor.is_running(&session));

    assert!(
        fake_process::wait_for_marker(directory.path(), Duration::from_millis(2_000)),
        "a released runtime must exit once its command input closes: {}",
        fake_process::marker_diagnostic(&supervisor, &session, directory.path())
    );
}

#[cfg(unix)]
#[test]
fn stop_closes_input_and_reports_a_graceful_exit() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::graceful_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script.as_path());
    let session = SessionId::new("a");
    let generation = fake_process::start(&mut supervisor, directory.path(), &session);
    assert!(fake_process::wait_for_marker_path(
        &fake_process::ready_path(directory.path()),
        Duration::from_secs(5)
    ));

    match supervisor.stop(&session, Duration::from_secs(5)) {
        RuntimeStopOutcome::Stopped {
            generation: actual,
            code,
            ..
        } => {
            assert_eq!(actual, generation);
            assert_eq!(code, Some(0));
        }
        other => panic!("expected a graceful stop, got {other:?}"),
    }
    assert!(
        fake_process::marker_path(directory.path()).exists(),
        "closing stdin must let Pi dispose its runtime and exit"
    );
    assert!(!supervisor.is_running(&session));
    assert_eq!(
        supervisor.stop(&session, Duration::from_millis(50)),
        RuntimeStopOutcome::NotRunning {
            session_id: session
        }
    );
}

#[cfg(unix)]
#[test]
fn stop_forces_a_kill_when_the_process_ignores_closed_input() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::stubborn_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script.as_path());
    let session = SessionId::new("a");
    fake_process::start(&mut supervisor, directory.path(), &session);

    let started = Instant::now();
    match supervisor.stop(&session, Duration::from_millis(150)) {
        RuntimeStopOutcome::Forced { code, .. } => {
            assert!(code.is_none(), "a killed process reports no exit code");
        }
        other => panic!("expected a forced stop, got {other:?}"),
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(150),
        "the graceful window must elapse before the kill: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(150) + FORCED_STOP_TIMEOUT,
        "the forced stop must stay bounded: {elapsed:?}"
    );
    assert!(!supervisor.is_running(&session));
    assert!(!fake_process::marker_path(directory.path()).exists());
}

#[cfg(unix)]
#[test]
fn observation_errors_and_failed_kills_never_report_an_unconfirmed_exit() {
    use std::{collections::VecDeque, io, os::unix::process::ExitStatusExt, process::ExitStatus};

    struct FaultyProcess {
        observations: VecDeque<io::Result<Option<ExitStatus>>>,
        kills: usize,
    }
    impl super::super::ProcessObservation for FaultyProcess {
        fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            self.observations
                .pop_front()
                .expect("unexpected observation")
        }
        fn kill(&mut self) -> io::Result<()> {
            self.kills += 1;
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "injected kill failure",
            ))
        }
    }
    let mut child = FaultyProcess {
        observations: VecDeque::from([
            Err(io::Error::other("injected observation failure")),
            Ok(None),
            Ok(Some(ExitStatus::from_raw(0))),
        ]),
        kills: 0,
    };
    let (_tx, rx) = mpsc::channel();
    assert_eq!(
        super::super::run_process_worker(&mut child, &rx),
        ExitReport::Killed { code: Some(0) }
    );
    assert_eq!(child.kills, 2);
}

#[cfg(unix)]
#[test]
fn release_reserves_a_real_pid_until_reap() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::stubborn_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script.as_path());
    let session = SessionId::new("reserved-release");
    let first = fake_process::start(&mut supervisor, directory.path(), &session);
    let pid = fake_process::pid(directory.path());
    assert!(fake_process::alive(pid));
    supervisor.release(&session);
    assert_eq!(
        supervisor.status(&session),
        super::super::RuntimeStatus::Stopping { generation: first }
    );
    let error = supervisor
        .start(session.clone(), directory.path(), directory.path(), None)
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<super::super::RuntimeStartError>(),
        Some(&super::super::RuntimeStartError::Stopping {
            session_id: session.clone(),
            generation: first
        })
    );
    assert!(
        fake_process::alive(pid),
        "a rejected restart must leave the original PID alive"
    );
    assert!(matches!(
        supervisor.stop(&session, Duration::from_millis(100)),
        RuntimeStopOutcome::Forced { .. }
    ));
    assert!(!fake_process::alive(pid), "stop must reap the old child");
    assert_eq!(
        fake_process::start(&mut supervisor, directory.path(), &session),
        first + 1
    );
    supervisor.release(&session);
}

#[cfg(unix)]
#[test]
fn timed_out_stop_reserves_a_real_pid_until_reap() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::stubborn_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script.as_path());
    let session = SessionId::new("reserved-timeout");
    let first = fake_process::start(&mut supervisor, directory.path(), &session);
    let pid = fake_process::pid(directory.path());
    let worker = &mut supervisor.runtimes.get_mut(&session).unwrap().worker;
    let (done_tx, done_rx) = mpsc::channel();
    let original_done_rx = std::mem::replace(&mut worker.done_rx, done_rx);
    let started = Instant::now();
    assert_eq!(
        supervisor.stop(&session, Duration::ZERO),
        RuntimeStopOutcome::TimedOut {
            session_id: session.clone(),
            generation: first
        }
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(fake_process::alive(pid) || supervisor.stopping.contains_key(&session));
    if fake_process::alive(pid) {
        assert_eq!(
            supervisor.status(&session),
            super::super::RuntimeStatus::Stopping { generation: first }
        );
        assert!(
            supervisor
                .start(session.clone(), directory.path(), directory.path(), None)
                .is_err()
        );
        assert_eq!(
            supervisor
                .send_command(&session, json!({"type":"prompt"}))
                .unwrap_err(),
            RuntimeCommandError::Stopping {
                session_id: session.clone()
            }
        );
    }
    // Restore the worker's real acknowledgement so the owner can be retired.
    if let Some(stopping) = supervisor.stopping.get_mut(&session) {
        stopping.worker.done_rx = original_done_rx;
        drop(done_tx);
        let outcome = supervisor.stop(&session, Duration::from_secs(5));
        assert!(matches!(
            outcome,
            RuntimeStopOutcome::Forced { .. } | RuntimeStopOutcome::Stopped { .. }
        ));
    }
    assert!(!fake_process::alive(pid));
    assert_eq!(
        fake_process::start(&mut supervisor, directory.path(), &session),
        first + 1
    );
    supervisor.release(&session);
}

#[test]
fn timed_out_stop_keeps_the_process_reserved_until_confirmed_exit() {
    let (mut supervisor, session, _command_rx) = supervisor_with_runtime(1, 1);
    let start = Instant::now();
    assert_eq!(
        supervisor.stop(&session, Duration::ZERO),
        RuntimeStopOutcome::TimedOut {
            session_id: session.clone(),
            generation: 1,
        }
    );
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(!supervisor.is_running(&session));
    assert!(
        supervisor
            .start(
                session.clone(),
                std::path::Path::new("."),
                std::path::Path::new("."),
                None
            )
            .is_err()
    );
    assert_eq!(
        supervisor
            .send_command(&session, json!({"type":"prompt"}))
            .unwrap_err(),
        RuntimeCommandError::Stopping {
            session_id: session
        }
    );
}

#[cfg(unix)]
#[test]
fn late_exit_events_from_a_released_generation_do_not_touch_the_replacement() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::graceful_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script.as_path());
    let session = SessionId::new("a");

    let first = fake_process::start(&mut supervisor, directory.path(), &session);
    assert!(fake_process::wait_for_marker_path(
        &fake_process::ready_path(directory.path()),
        Duration::from_secs(5)
    ));
    supervisor.release(&session);
    assert!(matches!(
        supervisor.stop(&session, Duration::from_secs(5)),
        RuntimeStopOutcome::Stopped { .. }
    ));
    let second = fake_process::start(&mut supervisor, directory.path(), &session);
    assert_ne!(first, second);

    supervisor
        .event_tx
        .send(RuntimeEvent {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: session.clone(),
            generation: first,
            kind: RuntimeEventKind::Exited { code: Some(0) },
        })
        .unwrap();
    assert!(supervisor.poll().is_empty());
    assert!(supervisor.is_running(&session));

    supervisor.release(&session);
}

#[cfg(unix)]
#[test]
fn with_runtime_drives_stdio_and_process_tasks_on_injected_tokio_runtime() {
    use std::os::unix::fs::PermissionsExt as _;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("test-pi-ipc")
        .enable_all()
        .build()
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("echo-pi");
    std::fs::write(
        &script,
        "#!/bin/sh\nIFS= read -r _line\nprintf '%s\\n' '{\"type\":\"response\",\"id\":\"gui-1\",\"command\":\"prompt\",\"success\":true}'\ncat > /dev/null\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut supervisor =
        RuntimeSupervisor::new(script.as_path()).with_runtime(runtime.handle().clone());
    let session = SessionId::new("injected-runtime");
    let generation = fake_process::start(&mut supervisor, directory.path(), &session);
    let id = supervisor
        .send_command(&session, json!({"type":"prompt","message":"ping"}))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_reply = false;
    while !saw_reply {
        for event in supervisor.poll() {
            if let RuntimeEventKind::Record(DecodedRecord::Response(reply)) = event.kind
                && event.session_id == session
                && event.generation == generation
                && reply.id.as_deref() == Some(id.as_str())
            {
                saw_reply = true;
            }
        }
        assert!(Instant::now() < deadline, "did not receive echo reply");
        if !saw_reply {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(matches!(
        supervisor.stop(&session, Duration::from_secs(5)),
        RuntimeStopOutcome::Stopped { code: Some(0), .. }
    ));
}

#[cfg(unix)]
#[test]
fn stop_within_kills_stubborn_process_well_inside_total_budget() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::stubborn_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script.as_path());
    let session = SessionId::new("stop-within-budget");
    fake_process::start(&mut supervisor, directory.path(), &session);

    let started = Instant::now();
    match supervisor.stop_within(&session, Duration::from_secs(10)) {
        RuntimeStopOutcome::Forced { code, .. } => {
            assert!(code.is_none(), "a killed process reports no exit code");
        }
        other => panic!("expected a forced stop, got {other:?}"),
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < super::super::GRACEFUL_STOP_TIMEOUT + 3 * FORCED_STOP_TIMEOUT,
        "stop_within must cap the graceful window well inside the 10s total budget: {elapsed:?}"
    );
    assert!(!supervisor.is_running(&session));
    assert!(!fake_process::marker_path(directory.path()).exists());
}

#[cfg(unix)]
#[test]
fn stop_within_delivers_exit_after_timeout_so_session_does_not_strand() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::stubborn_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script.as_path());
    let session = SessionId::new("stop-within-timeout");
    let generation = fake_process::start(&mut supervisor, directory.path(), &session);

    // Park `done_rx` so `stop_within` deterministically times out before observing reap.
    let worker = &mut supervisor.runtimes.get_mut(&session).unwrap().worker;
    let (_done_tx, done_rx) = mpsc::channel();
    let original_done_rx = std::mem::replace(&mut worker.done_rx, done_rx);

    assert_eq!(
        supervisor.stop_within(&session, Duration::from_millis(20)),
        RuntimeStopOutcome::TimedOut {
            session_id: session.clone(),
            generation,
        }
    );
    assert!(supervisor.stopping[&session].deliver_exit);

    // Restore the real acknowledgement so `reap_stopping` emits `Exited` on poll.
    supervisor
        .stopping
        .get_mut(&session)
        .unwrap()
        .worker
        .done_rx = original_done_rx;

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_exit = false;
    while !saw_exit {
        for event in supervisor.poll() {
            if event.session_id == session
                && event.generation == generation
                && matches!(event.kind, RuntimeEventKind::Exited { .. })
            {
                saw_exit = true;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed-out stop_within must still deliver Exited on poll"
        );
        if !saw_exit {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert_eq!(
        supervisor.status(&session),
        super::super::RuntimeStatus::NotRunning
    );
}
