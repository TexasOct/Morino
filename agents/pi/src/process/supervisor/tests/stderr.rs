use std::{
    io::{Read as _, Write as _},
    os::{
        fd::OwnedFd,
        unix::{fs::PermissionsExt as _, net::UnixStream},
    },
    process::{Command, Stdio},
};

use super::*;

const CHILD: &str = "MORINO_TEST_RUNTIME_STDERR_CHILD";
const CHILD_TEST: &str = "process::supervisor::tests::stderr::runtime_lifecycle_capture_child";

/// The same process fixture is used for captured and permanently full app stderr.
/// Child Pi stderr remains a runtime event, never an application stderr write.
#[test]
fn runtime_lifecycle_capture_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let session = SessionId::new("runtime-stderr-retirement");
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("settled-pi");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '%s\\n' 'child stderr stays in the session' >&2\nwhile IFS= read -r command; do printf '%s\\n' '{\"type\":\"message_end\",\"message\":{\"role\":\"toolResult\",\"content\":[]}}' '{\"type\":\"agent_settled\"}'; done\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut supervisor = RuntimeSupervisor::new(script);
    fake_process::start(&mut supervisor, directory.path(), &session);
    supervisor
        .send_command(&session, json!({"type":"abort"}))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut settled = false;
    let mut message_end = false;
    let mut child_stderr = false;
    while !(settled && message_end && child_stderr) {
        for event in supervisor.poll() {
            match event.kind {
                RuntimeEventKind::Record(DecodedRecord::Event(event)) => {
                    settled |= matches!(event.as_ref(), crate::protocol::PiEvent::AgentSettled);
                    message_end |=
                        matches!(event.as_ref(), crate::protocol::PiEvent::MessageEnd { .. });
                }
                RuntimeEventKind::Stderr(line) => {
                    child_stderr |= line == "child stderr stays in the session"
                }
                _ => {}
            }
        }
        assert!(
            Instant::now() < deadline,
            "runtime lifecycle/child stderr did not arrive"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(matches!(
        supervisor.stop(&session, Duration::from_secs(5)),
        RuntimeStopOutcome::Stopped { code: Some(0), .. }
    ));
    stop_completes_with_an_undrained_full_event_queue();
    restarting_after_release_bumps_the_generation();
}

fn run_child(stderr: Stdio) -> std::process::Output {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", CHILD_TEST, "--nocapture"])
        .env(CHILD, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(stderr)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            // Read after confirmed exit; the isolated test produces only a tiny
            // harness report, so pipe capacity cannot be reached by this fixture.
            let mut stdout = Vec::new();
            child
                .stdout
                .take()
                .unwrap()
                .read_to_end(&mut stdout)
                .unwrap();
            assert!(status.success(), "runtime lifecycle child failed: {status}");
            assert!(String::from_utf8_lossy(&stdout).contains("1 passed; 0 failed"));
            return std::process::Output {
                status,
                stdout,
                stderr: Vec::new(),
            };
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("runtime lifecycle or process exit waited for application stderr");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn lifecycle_does_not_emit_retired_runtime_json() {
    let capture = tempfile::tempfile().unwrap();
    run_child(Stdio::from(capture.try_clone().unwrap()));
    use std::io::{Seek as _, SeekFrom};
    let mut capture = capture;
    capture.seek(SeekFrom::Start(0)).unwrap();
    let mut bytes = String::new();
    capture.read_to_string(&mut bytes).unwrap();
    assert!(
        !bytes.contains("octarium.runtime"),
        "retired logger still emitted: {bytes}"
    );
    assert!(
        bytes.is_empty(),
        "supervisor wrote directly to app stderr: {bytes}"
    );
}

#[test]
fn blocked_application_stderr_preserves_abort_settlement_stop_and_restart() {
    let (mut writer, _unread) = UnixStream::pair().unwrap();
    writer.set_nonblocking(true).unwrap();
    let bytes = [b'x'; 8192];
    loop {
        match writer.write(&bytes) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(error) => panic!("cannot fill stderr socket: {error}"),
        }
    }
    writer.set_nonblocking(false).unwrap();
    run_child(Stdio::from(OwnedFd::from(writer)));
}
