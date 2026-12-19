use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

use serde_json::{Value, json};
mod daily_identity;

use super::{
    super::event_queue::EventQueue, CommandSender, ControlSender, EventSender, ExitReport,
    FORCED_STOP_TIMEOUT, ProcessControl, RuntimeCommandError, RuntimeEvent, RuntimeEventKind,
    RuntimeHandle, RuntimeStopOutcome, RuntimeSupervisor, RuntimeWorker, WorkerHandle,
    count_stderr_records, send_until_reaped,
};
use crate::{
    domain::SessionId,
    pi::{
        process::lifecycle::RuntimeStopResult,
        protocol::{DecodedRecord, RpcResponse},
    },
};

/// A runtime backed by a bounded command channel with no process behind it.
fn channel_runtime(generation: u64, capacity: usize) -> (RuntimeHandle, Receiver<Value>) {
    let (command_tx, command_rx) = mpsc::sync_channel(capacity);
    let (control_tx, _control_rx) = mpsc::channel::<ProcessControl>();
    let (_done_tx, done_rx) = mpsc::channel::<ExitReport>();
    let events = RuntimeSupervisor::new("pi").event_tx.clone();
    let handle = RuntimeHandle {
        generation,
        events,
        command_capacity: capacity,
        command_tx: CommandSender::Sync(command_tx),
        control_tx: ControlSender::Sync(control_tx),
        worker: RuntimeWorker {
            done_rx,
            report: None,
            reaped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            dropped_output: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            handle: None,
            readers: Vec::new(),
            writer: None,
        },
        hosted: None,
        workspace: std::path::PathBuf::new(),
        bridge_dir: None,
    };
    (handle, command_rx)
}

fn supervisor_with_runtime(
    generation: u64,
    capacity: usize,
) -> (RuntimeSupervisor, SessionId, Receiver<Value>) {
    let mut supervisor = RuntimeSupervisor::new("pi");
    let session = SessionId::new("a");
    let (handle, command_rx) = channel_runtime(generation, capacity);
    supervisor.runtimes.insert(session.clone(), handle);
    (supervisor, session, command_rx)
}

fn response_record(id: &str) -> RuntimeEventKind {
    RuntimeEventKind::Record(DecodedRecord::Response(RpcResponse {
        id: Some(id.to_owned()),
        command: Some("prompt".into()),
        success: true,
        data: None,
        error: None,
        raw: json!({"type":"response"}),
    }))
}

fn stderr_event(session: &SessionId, generation: u64, line: &str) -> RuntimeEvent {
    RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: session.clone(),
        generation,
        kind: RuntimeEventKind::Stderr(line.to_owned()),
    }
}

#[test]
fn late_history_response_uses_reserved_ingress_without_consuming_other_records() {
    let (mut supervisor, a, _commands) = supervisor_with_runtime(1, 4);
    let b = SessionId::new("b");
    let (handle, _commands) = channel_runtime(2, 4);
    supervisor.runtimes.insert(b.clone(), handle);
    let key = (b.clone(), 2, "read-b".to_owned());
    supervisor
        .agent_pending
        .insert(key.clone(), "get_entries".into());
    supervisor
        .pending
        .insert((b.clone(), "read-b".into()), "get_entries".into());
    for _ in 0..super::CHANNEL_CAPACITY {
        supervisor
            .event_tx
            .try_send(stderr_event(&a, 1, "a"))
            .unwrap();
    }
    assert!(
        supervisor
            .event_tx
            .try_send(stderr_event(&a, 1, "overflow"))
            .is_err()
    );
    let mut event = stderr_event(&b, 2, "");
    event.kind = RuntimeEventKind::Record(DecodedRecord::Response(RpcResponse {
        id: Some("read-b".into()),
        command: Some("get_entries".into()),
        success: true,
        data: Some(json!({"entries": []})),
        error: None,
        raw: json!({"type":"response"}),
    }));
    // Abort instead of hanging if the reserve is unavailable.
    assert!(supervisor.event_tx.send_blocking(event, 64, |_| true));
    assert!(supervisor.take_history_raw(&b, 1, "read-b").is_none());
    assert!(supervisor.take_history_raw(&b, 2, "other-read").is_none());
    assert!(supervisor.take_history_raw(&b, 2, "read-b").is_some());
    assert!(supervisor.take_history_raw(&b, 2, "read-b").is_none());
    assert!(!supervisor.pending.contains_key(&(b, "read-b".into())));
    let retained = supervisor.poll();
    assert_eq!(retained.len(), super::CHANNEL_CAPACITY);
    assert!(retained.iter().all(|event| event.session_id == a));
}

fn coalescing_wake(supervisor: &mut RuntimeSupervisor) -> Receiver<()> {
    let (wake_tx, wake_rx) = mpsc::sync_channel(1);
    supervisor.set_event_ready_wake(Some(Arc::new(move || {
        let _ = wake_tx.try_send(());
    })));
    wake_rx
}

/// Fake Pi processes, so shutdown behavior is exercised against a real child.
#[cfg(unix)]
mod fake_process {
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
        time::{Duration, Instant},
    };

    use crate::{domain::SessionId, pi::process::RuntimeSupervisor};

    /// Script name inside the per-test temporary directory.
    const SCRIPT_NAME: &str = "fake-pi.sh";

    /// Marker the graceful fake leaves behind once it exits on its own.
    const MARKER_NAME: &str = "fake-pi-exited";
    const READY_NAME: &str = "fake-pi-ready";

    /// A fake Pi that drains stdin and reports the orderly shutdown.
    ///
    /// The path and the EOF drain use shell built-ins only, so nothing is
    /// spawned between the closed input and the exit marker. An external
    /// `cat` or `dirname` can be scheduled past the graceful window on a
    /// loaded machine, which forces a kill before the marker is written.
    pub fn graceful_script(directory: &Path) -> PathBuf {
        write_script(
            directory,
            "#!/bin/sh\ndir=${0%/*}\nprintf '%s' \"$$\" > \"$dir/fake-pi-pid\"\nprintf ready > \"$dir/fake-pi-ready\"\nwhile IFS= read -r line; do :; done\nprintf done > \"$dir/fake-pi-exited\"\n",
        )
    }

    /// First Pi exits while a descendant keeps the stream pipes open.
    /// Subsequent starts stay alive until the supervisor stops them.
    pub fn inherited_pipes_script(directory: &Path) -> PathBuf {
        write_script(
            directory,
            "#!/bin/sh\ndir=$(dirname \"$0\")\nif [ ! -f \"$dir/first-started\" ]; then\n  printf '%s' \"$$\" > \"$dir/first-pid\"\n  printf ready > \"$dir/first-started\"\n  sleep 2 &\n  printf '%s' \"$!\" > \"$dir/descendant-pid\"\n  exit 0\nfi\nprintf '%s' \"$$\" > \"$dir/replacement-pid\"\nexec sleep 30\n",
        )
    }

    /// Wait until the test fills the event queue, then produce a record.
    pub fn queued_record_script(directory: &Path) -> PathBuf {
        write_script(
            directory,
            "#!/bin/sh\ndir=$(dirname \"$0\")\nprintf ready > \"$dir/ready\"\nwhile [ ! -f \"$dir/continue\" ]; do sleep 0.01; done\nprintf '%s\\n' '{\"type\":\"response\",\"id\":\"queued-record\",\"command\":\"get_state\",\"success\":true}'\n",
        )
    }

    pub fn queued_stdout_script(
        directory: &Path,
        trailing_newline: bool,
        incomplete_tail: bool,
    ) -> PathBuf {
        let ending = if trailing_newline { "\\n" } else { "" };
        let tail = if incomplete_tail {
            "{\"type\":\"response\",\"id\":"
        } else {
            "{\"type\":\"response\",\"id\":\"last\",\"command\":\"get_state\",\"success\":true}"
        };
        write_script(
            directory,
            &format!(
                "#!/bin/sh\ndir=${{0%/*}}\nprintf ready > \"$dir/ready\"\nwhile [ ! -f \"$dir/continue\" ]; do sleep 0.01; done\nprintf '%s\\n' '{{\"type\":\"response\",\"id\":\"first\",\"command\":\"get_state\",\"success\":true}}'\nprintf '%s{ending}' '{tail}'\n"
            ),
        )
    }

    /// Keep the streams idle until the test has observed an empty poll.
    pub fn delayed_record_script(directory: &Path) -> PathBuf {
        write_script(
            directory,
            "#!/bin/sh\ndir=${0%/*}\nprintf ready > \"$dir/ready\"\nwhile [ ! -f \"$dir/continue\" ]; do sleep 0.01; done\nprintf '%s\\n' '{\"type\":\"response\",\"id\":\"late-record\",\"command\":\"get_state\",\"success\":true}'\n",
        )
    }

    /// Every generation leaves a pipe holder that the test kills later.
    pub fn repeated_held_pipes_script(directory: &Path) -> PathBuf {
        write_script(
            directory,
            "#!/bin/sh\ndir=$(dirname \"$0\")\nsleep 120 &\nprintf '%s\\n' \"$!\" >> \"$dir/descendant-pids\"\nexit 0\n",
        )
    }

    /// Produce a partial stderr line across an idle nonblocking read.
    pub fn partial_stderr_script(directory: &Path) -> PathBuf {
        write_script(
            directory,
            "#!/bin/sh\ndir=$(dirname \"$0\")\nprintf 'first-' >&2\nwhile [ ! -f \"$dir/continue\" ]; do sleep 0.01; done\nprintf 'second\\nlast-part' >&2\n",
        )
    }

    /// Emit an exact-cap stderr line, an oversized line, a CRLF line and an
    /// oversized unterminated tail.
    pub fn oversized_stderr_script(directory: &Path) -> PathBuf {
        let exact = "a".repeat(65_536);
        let oversized = format!("oversized-marker|{}", "b".repeat(70_000));
        let tail = format!("tail-marker|{}", "c".repeat(70_000));
        write_script(
            directory,
            &format!(
                "#!/bin/sh\nprintf '%s\n' '{exact}' >&2\nprintf '%s\n' '{oversized}' >&2\nprintf 'crlf-line\r\n' >&2\nprintf '%s' '{tail}' >&2\n"
            ),
        )
    }

    /// Wait for the test to fill the event queue, then emit stderr records.
    pub fn queued_stderr_script(directory: &Path) -> PathBuf {
        write_script(
            directory,
            "#!/bin/sh\ndir=$(dirname \"$0\")\nprintf ready > \"$dir/fake-pi-ready\"\nwhile [ ! -f \"$dir/continue\" ]; do sleep 0.01; done\nprintf 'first\\nsecond\\nthird\\ntrailing' >&2\n",
        )
    }

    /// Emit a CRLF record and a valid unterminated record, then stay alive
    /// until the test releases the EOF that flushes the tail.
    pub fn charged_stdout_script(directory: &Path) -> PathBuf {
        write_script(
            directory,
            "#!/bin/sh\ndir=${0%/*}\nprintf '%s\\r\\n' '{\"type\":\"response\",\"id\":\"charged-first\",\"command\":\"get_state\",\"success\":true}'\nprintf '%s' '{\"type\":\"response\",\"id\":\"charged-tail\",\"command\":\"get_state\",\"success\":true}'\nprintf ready > \"$dir/ready\"\nwhile [ ! -f \"$dir/continue\" ]; do sleep 0.01; done\nprintf done > \"$dir/fake-pi-exited\"\n",
        )
    }

    /// Exit immediately without a pipe-inheriting descendant.
    pub fn immediate_script(directory: &Path) -> PathBuf {
        write_script(directory, "#!/bin/sh\nexit 0\n")
    }

    /// Leave a descendant holding both pipes until the test releases it.
    pub fn held_pipes_script(directory: &Path) -> PathBuf {
        write_script(
            directory,
            "#!/bin/sh\ndir=$(dirname \"$0\")\nif [ ! -f \"$dir/first-started\" ]; then\n  sleep 120 &\n  printf '%s' \"$!\" > \"$dir/descendant-pid\"\n  printf ready > \"$dir/first-started\"\n  exit 0\nfi\nexec sleep 120\n",
        )
    }

    /// A fake Pi that never reads stdin and never exits on its own.
    pub fn stubborn_script(directory: &Path) -> PathBuf {
        write_script(
            directory,
            "#!/bin/sh\nprintf '%s' \"$$\" > \"$(dirname \"$0\")/fake-pi-pid\"\nexec sleep 30\n",
        )
    }

    pub fn pid(directory: &Path) -> u32 {
        let path = directory.join("fake-pi-pid");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(pid) = fs::read_to_string(&path)
                && let Ok(pid) = pid.parse()
            {
                return pid;
            }
            assert!(
                Instant::now() < deadline,
                "fake process did not write its PID"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn alive(pid: u32) -> bool {
        // A reaped child no longer has a PID in the kernel table.
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    pub fn marker_path(directory: &Path) -> PathBuf {
        directory.join(MARKER_NAME)
    }

    pub fn ready_path(directory: &Path) -> PathBuf {
        directory.join(READY_NAME)
    }

    /// Explain a missing exit marker with test-only supervisor state:
    /// whether the child is still alive, whether it was reaped, and
    /// whether its I/O threads and command writer have finished.
    pub fn marker_diagnostic(
        supervisor: &RuntimeSupervisor,
        session: &SessionId,
        directory: &Path,
    ) -> String {
        let pid = fs::read_to_string(directory.join("fake-pi-pid"))
            .ok()
            .and_then(|raw| raw.trim().parse::<u32>().ok());
        let process = match pid {
            Some(pid) => format!("pid={pid} alive={}", alive(pid)),
            None => "pid=missing".to_owned(),
        };
        let worker = supervisor
            .runtimes
            .get(session)
            .map(|handle| worker_state(&handle.worker))
            .or_else(|| {
                supervisor
                    .stopping
                    .get(session)
                    .map(|handle| worker_state(&handle.worker))
            })
            .unwrap_or_else(|| "worker=absent".to_owned());
        format!("{process} {worker}")
    }

    fn worker_state(worker: &super::super::RuntimeWorker) -> String {
        let writer_finished = worker
            .writer
            .as_ref()
            .is_none_or(|writer| writer.is_finished());
        format!(
            "reaped={} io_finished={} writer_finished={}",
            worker.reaped.load(std::sync::atomic::Ordering::Acquire),
            worker.io_finished(),
            writer_finished,
        )
    }

    fn write_script(directory: &Path, body: &str) -> PathBuf {
        let path = directory.join(SCRIPT_NAME);
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// Wait for the fake process to report that it exited on its own.
    pub fn wait_for_marker(directory: &Path, timeout: Duration) -> bool {
        wait_for_marker_path(&marker_path(directory), timeout)
    }

    pub fn wait_for_marker_path(path: &Path, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if path.exists() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn wait_for_pid(path: &Path, timeout: Duration) -> Option<u32> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(pid) = std::fs::read_to_string(path)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
                .filter(|pid| *pid > 0)
            {
                return Some(pid);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    /// Start a fake runtime, using the temporary directory as workspace and
    /// session root.
    pub fn start(supervisor: &mut RuntimeSupervisor, directory: &Path, session: &SessionId) -> u64 {
        supervisor
            .start(session.clone(), directory, directory, None)
            .unwrap()
    }
}

#[cfg(unix)]
#[test]
fn stop_completes_with_an_undrained_full_event_queue() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::graceful_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script.as_path());
    let session = SessionId::new("a");
    fake_process::start(&mut supervisor, directory.path(), &session);
    assert!(fake_process::wait_for_marker_path(
        &fake_process::ready_path(directory.path()),
        Duration::from_secs(5)
    ));
    let pid = fake_process::pid(directory.path());
    assert!(fake_process::alive(pid));
    // Fill command input as well as the UI event stream. The child must
    // consume all accepted input before observing EOF and writing done.
    for index in 0..super::CHANNEL_CAPACITY {
        let _ = supervisor.send_command(
            &session,
            json!({"type":"prompt", "message":format!("load-{index}")}),
        );
    }
    for index in 0..super::CHANNEL_CAPACITY {
        supervisor
            .event_tx
            .try_send(RuntimeEvent {
                observation: octarium_agent_protocol::AgentObservation::synthetic(),
                session_id: session.clone(),
                generation: 1,
                kind: RuntimeEventKind::Stderr(format!("preexisting-{index}")),
            })
            .unwrap();
    }
    assert!(matches!(
        supervisor.stop(&session, Duration::from_secs(5)),
        RuntimeStopOutcome::Stopped { code: Some(0), .. }
    ));
    assert!(fake_process::marker_path(directory.path()).exists());
    assert!(
        !fake_process::alive(pid),
        "full-load stop must reap the child"
    );
    for index in 0..super::CHANNEL_CAPACITY {
        let event = supervisor.event_rx.try_recv().unwrap();
        assert_eq!(
            event.kind,
            RuntimeEventKind::Stderr(format!("preexisting-{index}"))
        );
    }
    assert!(
        supervisor
            .start(session.clone(), directory.path(), directory.path(), None)
            .is_ok()
    );
    supervisor.release(&session);
}

#[cfg(unix)]
#[test]
fn restarting_after_release_bumps_the_generation() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::graceful_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script.as_path());
    let session = SessionId::new("a");

    let first = fake_process::start(&mut supervisor, directory.path(), &session);
    assert_eq!(
        fake_process::start(&mut supervisor, directory.path(), &session),
        first,
        "a live runtime must not be replaced"
    );
    assert!(fake_process::wait_for_marker_path(
        &fake_process::ready_path(directory.path()),
        Duration::from_secs(5)
    ));
    let old_pid = fake_process::pid(directory.path());

    supervisor.release(&session);
    assert!(!supervisor.is_running(&session));
    assert_eq!(
        supervisor
            .send_command(&session, json!({"type":"prompt"}))
            .unwrap_err(),
        RuntimeCommandError::Stopping {
            session_id: session.clone()
        }
    );
    let error = supervisor
        .start(session.clone(), directory.path(), directory.path(), None)
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<super::RuntimeStartError>(),
        Some(&super::RuntimeStartError::Stopping {
            session_id: session.clone(),
            generation: first,
        })
    );
    assert!(fake_process::alive(old_pid));
    assert!(
        fake_process::wait_for_marker(directory.path(), Duration::from_secs(5)),
        "the released runtime must leave its exit marker: {}",
        fake_process::marker_diagnostic(&supervisor, &session, directory.path())
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !matches!(
        supervisor.status(&session),
        super::RuntimeStatus::NotRunning
    ) {
        supervisor.poll();
        assert!(
            Instant::now() < deadline,
            "old process was not confirmed reaped"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !fake_process::alive(old_pid),
        "old PID must be gone before restart"
    );
    let second = fake_process::start(&mut supervisor, directory.path(), &session);
    assert_eq!(second, first + 1);
    assert!(supervisor.is_running(&session));
}

#[cfg(unix)]
fn stdout_exit_events(
    trailing_newline: bool,
    incomplete_tail: bool,
    fill_queue: bool,
) -> Vec<RuntimeEventKind> {
    let directory = tempfile::tempdir().unwrap();
    let script =
        fake_process::queued_stdout_script(directory.path(), trailing_newline, incomplete_tail);
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        octarium_logging::LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let log_directory = logger.directory().unwrap().to_path_buf();
    let mut supervisor = RuntimeSupervisor::new(script);
    supervisor.set_logger(Some(logger.clone()));
    let session = SessionId::new("stdout-tail");
    let generation = fake_process::start(&mut supervisor, directory.path(), &session);
    assert!(fake_process::wait_for_marker_path(
        &directory.path().join("ready"),
        Duration::from_secs(5)
    ));
    if fill_queue {
        for index in 0..super::CHANNEL_CAPACITY {
            supervisor
                .event_tx
                .try_send(stderr_event(
                    &SessionId::new(format!("filler-{index}")),
                    1,
                    "occupied",
                ))
                .unwrap();
        }
    }
    std::fs::write(directory.path().join("continue"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    if fill_queue {
        // Do not make space until the process and its blocked reader have
        // finished; otherwise the test would not exercise the lost tail.
        while !supervisor.runtimes.get(&session).is_some_and(|runtime| {
            runtime.worker.finished_without_consuming() && runtime.worker.io_finished()
        }) {
            assert!(Instant::now() < deadline, "stdout reader did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let mut events = Vec::new();
    while !events
        .iter()
        .any(|event: &RuntimeEventKind| matches!(event, RuntimeEventKind::Exited { .. }))
    {
        events.extend(
            supervisor
                .poll()
                .into_iter()
                .filter(|event| event.session_id == session && event.generation == generation)
                .map(|event| event.kind),
        );
        assert!(Instant::now() < deadline, "stdout exit was not delivered");
        if !events
            .iter()
            .any(|event| matches!(event, RuntimeEventKind::Exited { .. }))
        {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut truncation = Vec::new();
    let mut invalid_tail = Vec::new();
    for entry in std::fs::read_dir(log_directory).unwrap().flatten() {
        if entry.path().extension().is_some_and(|e| e == "jsonl") {
            for line in std::fs::read_to_string(entry.path()).unwrap().lines() {
                let record: Value = serde_json::from_str(line).unwrap();
                if record["event"] == "runtime.protocol.invalid" {
                    invalid_tail.push(record.clone());
                }
                if record["event"] == "runtime.output.truncated" {
                    truncation.push(record);
                }
            }
        }
    }
    // Full-queue reap can drop bytes before decoding; only decoded invalid EOF
    // owns protocol evidence. No-queue-loss route proves the exact tail size.
    if !fill_queue {
        assert_eq!(invalid_tail.len(), usize::from(incomplete_tail));
    }
    if !invalid_tail.is_empty() {
        assert_eq!(invalid_tail[0]["fields"]["kind"], "unterminated");
        assert_eq!(invalid_tail[0]["fields"]["count"], 1);
        assert_eq!(
            invalid_tail[0]["fields"]["size_bytes"],
            b"{\"type\":\"response\",\"id\":".len()
        );
    }
    let expected_dropped = if fill_queue {
        2
    } else {
        usize::from(incomplete_tail)
    };
    assert_eq!(truncation.len(), usize::from(expected_dropped > 0));
    if expected_dropped > 0 {
        assert_eq!(truncation[0]["fields"]["phase"], "reap");
        assert_eq!(truncation[0]["fields"]["dropped_count"], expected_dropped);
        assert_eq!(
            truncation[0]["context"],
            serde_json::to_value(
                supervisor
                    .event_tx
                    .producer
                    .context(&logger, &session.0, generation)
            )
            .unwrap()
        );
    }
    events
}

#[cfg(unix)]
fn assert_stdout_truncation(events: &[RuntimeEventKind], expected_count: usize) {
    assert_eq!(events.len(), 2, "only truncation and exit are deliverable");
    assert!(matches!(
        &events[0],
        RuntimeEventKind::Stderr(message)
            if message.contains(&format!("at least {expected_count} "))
                && message.contains("buffered stdout tails")
    ));
    assert!(matches!(
        events[1],
        RuntimeEventKind::Exited { code: Some(0) }
    ));
}

mod bounded_agent_poll;
mod bounded_poll;
mod capture_verifier;
mod command_routing;
mod event_delivery;
mod event_wake;
mod process_lifecycle;
mod runtime_launch;
#[cfg(unix)]
mod stderr;
#[cfg(unix)]
mod stream_reassembly;
