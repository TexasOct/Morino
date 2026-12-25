//! Stderr/stdout reassembly, truncation reporting and inherited-pipe cleanup.

use super::*;

#[cfg(unix)]
#[test]
fn full_queue_counts_complete_record_and_incomplete_stdout_tail() {
    // The final unterminated JSON object must be counted, not emitted.
    let events = stdout_exit_events(false, true, true);
    assert_stdout_truncation(&events, 2);
}

#[cfg(unix)]
#[test]
fn full_queue_counts_every_complete_stdout_frame() {
    let events = stdout_exit_events(true, false, true);
    assert_stdout_truncation(&events, 2);
}

#[cfg(unix)]
#[test]
fn graceful_exit_delivers_each_complete_stdout_frame_once_without_truncation() {
    let events = stdout_exit_events(true, false, false);
    let ids: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            RuntimeEventKind::Record(DecodedRecord::Response(response)) => response.id.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(ids, ["first", "last"]);
    assert_eq!(events.len(), 3, "no unexpected diagnostic or duplicate");
    assert!(matches!(
        events[2],
        RuntimeEventKind::Exited { code: Some(0) }
    ));
}

#[cfg(unix)]
#[test]
fn graceful_exit_without_final_lf_delivers_valid_tail_once() {
    let events = stdout_exit_events(false, false, false);
    let ids: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            RuntimeEventKind::Record(DecodedRecord::Response(response)) => response.id.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(ids, ["first", "last"]);
    assert_eq!(events.len(), 3);
    assert!(matches!(
        events[2],
        RuntimeEventKind::Exited { code: Some(0) }
    ));
}

#[cfg(unix)]
#[test]
fn incomplete_tail_never_becomes_a_malformed_runtime_event() {
    let events = stdout_exit_events(false, true, false);
    assert_eq!(events.len(), 3);
    assert!(matches!(
        &events[0],
        RuntimeEventKind::Record(DecodedRecord::Response(response))
            if response.id.as_deref() == Some("first")
    ));
    assert!(matches!(
        &events[1],
        RuntimeEventKind::Stderr(message) if message.contains("at least 1 ")
    ));
    assert!(matches!(
        events[2],
        RuntimeEventKind::Exited { code: Some(0) }
    ));
}

#[cfg(unix)]
#[test]
fn inherited_streams_cannot_reserve_a_reaped_session() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::inherited_pipes_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script.as_path());
    let session = SessionId::new("inherited-pipes");
    let first = fake_process::start(&mut supervisor, directory.path(), &session);
    let descendant_path = directory.path().join("descendant-pid");
    assert!(fake_process::wait_for_marker_path(
        &descendant_path,
        Duration::from_secs(5)
    ));
    let old_pid: u32 = std::fs::read_to_string(directory.path().join("first-pid"))
        .unwrap()
        .parse()
        .unwrap();
    let descendant: u32 = std::fs::read_to_string(descendant_path)
        .unwrap()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut delivered = Vec::new();
    while !supervisor
        .runtimes
        .get(&session)
        .is_some_and(|runtime| runtime.worker.finished_without_consuming())
    {
        delivered.extend(supervisor.poll());
        assert!(Instant::now() < deadline, "Pi was not reaped");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!fake_process::alive(old_pid));
    assert!(fake_process::alive(descendant), "pipes must still be open");
    let drain_deadline = Instant::now() + Duration::from_secs(5);
    while !delivered
        .iter()
        .any(|event| matches!(event.kind, RuntimeEventKind::Exited { .. }))
    {
        delivered.extend(supervisor.poll());
        assert!(
            Instant::now() < drain_deadline,
            "exit not delivered after pipe drain"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(delivered.iter().any(|event| {
        event.generation == first
            && matches!(event.kind, RuntimeEventKind::Exited { code: Some(0) })
    }));
    assert_eq!(
        supervisor.status(&session),
        super::super::RuntimeStatus::NotRunning
    );
    assert!(!supervisor.stopping.contains_key(&session));

    let second = fake_process::start(&mut supervisor, directory.path(), &session);
    assert_eq!(second, first + 1);
    assert!(supervisor.is_running(&session));
    let request_id = supervisor
        .send_command(
            &session,
            json!({"type":"prompt","message":"new generation"}),
        )
        .unwrap();
    assert_eq!(
        supervisor.pending_command(&session, &request_id),
        Some("prompt")
    );

    let events = supervisor.poll();
    assert!(events.iter().all(|event| event.generation == second));
    assert!(supervisor.is_running(&session));
    assert_eq!(
        supervisor.pending_command(&session, &request_id),
        Some("prompt")
    );
    // A delayed stream event from the old generation cannot retire the replacement.
    supervisor
        .event_tx
        .try_send(RuntimeEvent {
            observation: morino_agent_protocol::AgentObservation::synthetic(),
            session_id: session.clone(),
            generation: first,
            kind: RuntimeEventKind::Stderr("late old output".into()),
        })
        .unwrap();
    assert!(supervisor.poll().is_empty());
    assert!(supervisor.is_running(&session));
    supervisor.release(&session);
}

#[cfg(unix)]
#[test]
fn inherited_pipes_beyond_the_old_drain_window_do_not_accumulate_threads() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::held_pipes_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script);
    let session = SessionId::new("held-pipes");
    let first = fake_process::start(&mut supervisor, directory.path(), &session);
    let descendant_path = directory.path().join("descendant-pid");
    let descendant = fake_process::wait_for_pid(&descendant_path, Duration::from_secs(5))
        .expect("complete valid descendant PID") as i32;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut delivered = Vec::new();
    while !delivered
        .iter()
        .any(|event: &RuntimeEvent| matches!(event.kind, RuntimeEventKind::Exited { .. }))
    {
        delivered.extend(supervisor.poll());
        assert!(
            Instant::now() < deadline,
            "inherited pipes prevented cleanup"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(fake_process::alive(descendant as u32));
    assert!(supervisor.stopping.is_empty());
    assert!(supervisor.runtimes.is_empty());
    assert!(supervisor.completions.is_empty());
    let second = fake_process::start(&mut supervisor, directory.path(), &session);
    assert_eq!(second, first + 1);
    let _ = supervisor.stop(&session, Duration::from_millis(30));
    unsafe { libc::kill(descendant, libc::SIGKILL) };
}

#[cfg(unix)]
#[test]
fn repeated_inherited_pipes_leave_no_cleanup_threads_or_reservations() {
    struct Descendants(std::path::PathBuf);
    impl Drop for Descendants {
        fn drop(&mut self) {
            if let Ok(pids) = std::fs::read_to_string(&self.0) {
                for pid in pids.lines().filter_map(|line| line.parse::<i32>().ok()) {
                    unsafe { libc::kill(pid, libc::SIGKILL) };
                }
            }
        }
    }
    let directory = tempfile::tempdir().unwrap();
    let _descendants = Descendants(directory.path().join("descendant-pids"));
    let script = fake_process::repeated_held_pipes_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script);
    let session = SessionId::new("repeated-held-pipes");
    let deadline = Instant::now() + Duration::from_secs(10);
    for expected in 1..=16 {
        let generation = loop {
            match supervisor.start(session.clone(), directory.path(), directory.path(), None) {
                Ok(generation) => break generation,
                Err(error)
                    if error.downcast_ref::<super::super::RuntimeStartError>()
                        == Some(&super::super::RuntimeStartError::Stopping {
                            session_id: session.clone(),
                            generation: expected - 1,
                        }) =>
                {
                    std::thread::sleep(Duration::from_millis(2))
                }
                Err(error) => panic!("unexpected restart error: {error}"),
            }
            assert!(Instant::now() < deadline);
        };
        assert_eq!(generation, expected);
        while supervisor.completions.get(&session).is_none_or(|events| {
            events
                .last()
                .is_none_or(|event| event.generation != generation)
        }) {
            supervisor.retire_exited(&session);
            supervisor.reap_stopping();
            assert!(Instant::now() < deadline, "pipe holder stalled cleanup");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(supervisor.runtimes.is_empty());
        assert!(supervisor.stopping.is_empty());
        assert_eq!(supervisor.completions.len(), 1);
    }
    let pids = std::fs::read_to_string(directory.path().join("descendant-pids")).unwrap();
    assert_eq!(pids.lines().count(), 16);
    assert!(
        pids.lines()
            .all(|line| fake_process::alive(line.parse().unwrap()))
    );
    assert_eq!(
        supervisor
            .poll()
            .iter()
            .filter(|event| matches!(event.kind, RuntimeEventKind::Exited { .. }))
            .count(),
        1
    );
}

#[cfg(unix)]
#[test]
fn stderr_partial_lines_survive_would_block_and_flush_on_reap() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::partial_stderr_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script);
    let session = SessionId::new("partial-stderr");
    let generation = fake_process::start(&mut supervisor, directory.path(), &session);
    std::thread::sleep(Duration::from_millis(80));
    std::fs::write(directory.path().join("continue"), "go").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut events = Vec::new();
    while !events
        .iter()
        .any(|event: &RuntimeEvent| matches!(event.kind, RuntimeEventKind::Exited { .. }))
    {
        events.extend(supervisor.poll());
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    let stderr: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            RuntimeEventKind::Stderr(line) => Some((event.generation, line.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        stderr,
        vec![(generation, "first-second"), (generation, "last-part")]
    );
}

#[cfg(unix)]
#[test]
fn stderr_oversized_lines_collapse_to_one_bounded_diagnostic() {
    const MAX_STDERR_LINE_BYTES: usize = 65_536;
    const OVERSIZED: &str = "Pi RPC stderr line exceeded 65536 bytes";
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::oversized_stderr_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script);
    let session = SessionId::new("oversized-stderr");
    let generation = fake_process::start(&mut supervisor, directory.path(), &session);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut events = Vec::new();
    while !events
        .iter()
        .any(|event: &RuntimeEvent| matches!(event.kind, RuntimeEventKind::Exited { .. }))
    {
        events.extend(supervisor.poll());
        assert!(Instant::now() < deadline, "stderr drain did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
    let stderr: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            RuntimeEventKind::Stderr(line) => Some((event.generation, line)),
            _ => None,
        })
        .collect();
    assert_eq!(
        stderr.len(),
        4,
        "one bounded record per physical stderr line"
    );
    assert!(
        stderr
            .iter()
            .all(|(line_generation, _)| *line_generation == generation),
        "all records belong to the started generation"
    );
    let exact = "a".repeat(MAX_STDERR_LINE_BYTES);
    assert_eq!(stderr[0].1.len(), MAX_STDERR_LINE_BYTES);
    assert!(stderr[0].1 == &exact, "exact-size line must survive intact");
    assert_eq!(stderr[1].1.len(), OVERSIZED.len());
    assert!(stderr[1].1 == OVERSIZED, "oversized line must be replaced");
    assert_eq!(stderr[2].1, "crlf-line");
    assert_eq!(stderr[3].1.len(), OVERSIZED.len());
    assert!(stderr[3].1 == OVERSIZED, "oversized tail must be replaced");
    assert_eq!(events.len(), 5, "no extra runtime records");
    assert!(matches!(
        events[4].kind,
        RuntimeEventKind::Exited { code: Some(0) }
    ));
}

#[cfg(unix)]
#[test]
fn stdout_charges_exact_wire_bytes_until_the_consumer_polls() {
    // The CR belongs to the first record's source size; the LF separator does
    // not. The tail is valid JSON with no final LF until EOF synthesizes one.
    const FIRST: &str = "{\"type\":\"response\",\"id\":\"charged-first\",\"command\":\"get_state\",\"success\":true}\r";
    const TAIL: &str = "{\"type\":\"response\",\"id\":\"charged-tail\",\"command\":\"get_state\",\"success\":true}";
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::charged_stdout_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script);
    let session = SessionId::new("charged-stdout");
    let wake = coalescing_wake(&mut supervisor);
    let generation = fake_process::start(&mut supervisor, directory.path(), &session);

    // The process is still alive, so the unterminated tail cannot have been
    // charged yet: the queued residency is exactly the first record.
    wake.recv_timeout(Duration::from_secs(5))
        .expect("the CRLF record must become receivable while Pi runs");
    assert_eq!(supervisor.event_rx.queued_bytes(), FIRST.len());
    let delivered = supervisor.poll();
    assert_eq!(delivered.len(), 1, "one event per wake before the tail");
    assert_eq!(delivered[0].generation, generation);
    assert!(matches!(
        &delivered[0].kind,
        RuntimeEventKind::Record(DecodedRecord::Response(response))
            if response.id.as_deref() == Some("charged-first")
    ));
    assert_eq!(
        supervisor.event_rx.queued_bytes(),
        0,
        "a poll debits the delivered charge"
    );

    std::fs::write(directory.path().join("continue"), "go").unwrap();
    // EOF flushes the buffered record through the charged path; only its own
    // bytes are charged, and it is receivable before the exit notice.
    wake.recv_timeout(Duration::from_secs(5))
        .expect("the unterminated tail must be flushed on EOF");
    assert_eq!(supervisor.event_rx.queued_bytes(), TAIL.len());
    let delivered = supervisor.poll_bounded(1);
    assert_eq!(delivered.len(), 1, "the tail precedes the exit notice");
    assert_eq!(delivered[0].generation, generation);
    assert!(matches!(
        &delivered[0].kind,
        RuntimeEventKind::Record(DecodedRecord::Response(response))
            if response.id.as_deref() == Some("charged-tail")
    ));
    assert_eq!(supervisor.event_rx.queued_bytes(), 0);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let exited = supervisor.poll();
        if let Some(event) = exited.first() {
            assert_eq!(exited.len(), 1);
            assert_eq!(event.generation, generation);
            assert!(matches!(
                event.kind,
                RuntimeEventKind::Exited { code: Some(0) }
            ));
            break;
        }
        assert!(Instant::now() < deadline, "exit was not delivered");
        std::thread::sleep(Duration::from_millis(5));
    }
}
