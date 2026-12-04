//! Launch arguments, runtime resolution and logged wire evidence.

use super::*;

#[cfg(unix)]
#[test]
fn an_image_prompt_enables_large_records_in_the_real_pipe_reader() {
    use std::os::unix::fs::PermissionsExt as _;
    for resumed in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("image-pi");
        std::fs::write(&script, "#!/bin/sh\nIFS= read -r command\nprintf '%s' '{\"type\":\"message_start\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"image\",\"mimeType\":\"image/png\",\"data\":\"'\ndd if=/dev/zero bs=1048576 count=17 2>/dev/null | LC_ALL=C tr '\\000' a\nprintf '%s\\n' '\"}]}}'\nwhile IFS= read -r command; do :; done\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut supervisor = RuntimeSupervisor::new(script);
        let session = SessionId::new("large-image-reader");
        let session_file = directory.path().join("restored.jsonl");
        std::fs::write(
            &session_file,
            format!(
                "{}\n",
                json!({"type":"session", "version":3,"id":session.0,"cwd":directory.path()})
            ),
        )
        .unwrap();
        let generation = supervisor
            .start(
                session.clone(),
                directory.path(),
                directory.path(),
                resumed.then_some(session_file.as_path()),
            )
            .unwrap();
        let command = if resumed {
            json!({"type":"get_messages"})
        } else {
            json!({"type":"prompt", "message":"", "images":[{"type":"image", "mimeType":"image/png", "data":"YWJj"}]})
        };
        supervisor.send_command(&session, command).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut received = false;
        while Instant::now() < deadline && !received {
            for event in supervisor.poll() {
                assert_eq!(event.generation, generation);
                if let RuntimeEventKind::Record(DecodedRecord::Event(event)) = event.kind
                    && let crate::pi::protocol::PiEvent::MessageStart { message } = event.as_ref()
                {
                    assert_eq!(
                        message.raw.value()["content"][0]["data"]
                            .as_str()
                            .unwrap()
                            .len(),
                        17 * 1024 * 1024
                    );
                    received = true;
                }
            }
            if !received {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let outcome = supervisor.stop(&session, Duration::from_secs(5));
        assert!(received, "large image response was not received");
        assert!(matches!(
            outcome,
            RuntimeStopOutcome::Stopped { code: Some(0), .. }
        ));
    }
    assert!(!super::super::command_has_images(
        &json!({"type":"prompt", "message":"plain"})
    ));
    assert!(!super::super::command_has_images(
        &json!({"type":"prompt", "images":[]})
    ));
    assert!(!super::super::command_has_images(
        &json!({"type":"get_state", "images":[{}]})
    ));
}

#[test]
fn pid_marker_waits_for_content_not_just_open_file() {
    let directory = tempfile::tempdir().unwrap();
    let marker = directory.path().join("pid");
    std::fs::write(&marker, "").unwrap();
    let path = marker.clone();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(25));
        std::fs::write(path, "123").unwrap();
    });
    assert_eq!(
        fake_process::wait_for_pid(&marker, Duration::from_secs(1)),
        Some(123)
    );
    writer.join().unwrap();
    std::fs::write(&marker, "not-pid").unwrap();
    assert_eq!(
        fake_process::wait_for_pid(&marker, Duration::from_millis(10)),
        None
    );
}

#[cfg(unix)]
#[test]
fn logged_raw_frames_and_cached_launch_versions_are_safe_actual_process_facts() {
    for attempt in 0..3 {
        if raw_frames_fresh_suite(attempt) {
            return;
        }
    }
    panic!("three fresh wire suites did not provide complete positive evidence");
}

#[cfg(unix)]
fn raw_frames_fresh_suite(attempt: usize) -> bool {
    use std::os::unix::fs::PermissionsExt;
    for versions in [
        None,
        Some(("v22.1.0", "1.4.2")),
        Some(("PRIVATE_INVALID_VERSION", "\u{1b}[31mPRIVATE_VERSION")),
    ] {
        for oversized_frame in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let logs = tempfile::tempdir().unwrap();
            let script = directory.path().join("PRIVATE_EXECUTABLE");
            std::fs::write(
                &script,
                if oversized_frame {
                    "#!/bin/sh\nhead -c 16777217 /dev/zero | tr '\\000' 'x'\nprintf '\\n'\n"
                } else {
                    "#!/bin/sh\nprintf '\\377PRIVATE_FRAME\\n'\n"
                },
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            let guard = octarium_logging::start(
                octarium_logging::LoggingOptions::new()
                    .with_directory(logs.path())
                    .unwrap()
                    .with_filter("octarium=debug")
                    .unwrap()
                    .with_stderr(false),
            )
            .unwrap();
            let logger = guard.logger();
            let log_directory = logger.directory().unwrap().to_path_buf();
            let health_before = logger.health();
            let mut supervisor = RuntimeSupervisor::new(&script);
            let (send, emissions) = mpsc::sync_channel(8);
            let receipts = Arc::new(super::super::EmissionReceipts {
                send,
                overflow: AtomicBool::new(false),
            });
            supervisor.event_tx.emission_receipts = Some(receipts.clone());
            if let Some((node, pi)) = versions {
                let launcher = directory.path().join("PRIVATE_NODE");
                std::fs::write(
                    &launcher,
                    "#!/bin/sh\nif [ \"$1\" = --import ]; then shift 2; fi\nexec /bin/sh \"$@\"\n",
                )
                .unwrap();
                std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))
                    .unwrap();
                supervisor.shared_runtime = true;
                supervisor.resolved_runtime = Some(crate::runtime::ResolvedRuntime {
                    node: launcher,
                    package: directory.path().into(),
                    entrypoint: script.clone(),
                    node_version: node.into(),
                    pi_version: pi.into(),
                    pi_ai_version: "PRIVATE_UNUSED".into(),
                });
            }
            supervisor.set_logger(Some(logger.clone()));
            let session = SessionId::new("PRIVATE_SESSION");
            fake_process::start(&mut supervisor, directory.path(), &session);
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut malformed = false;
            let mut exited = false;
            while !exited {
                for event in supervisor.poll() {
                    match event.kind {
                        RuntimeEventKind::MalformedRecord { line, .. } => {
                            assert_eq!(line, "\u{fffd}PRIVATE_FRAME");
                            malformed = true;
                        }
                        RuntimeEventKind::Exited { .. } => exited = true,
                        _ => {}
                    }
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(malformed, !oversized_frame);
            let health_after = logger.health();
            assert_eq!(health_after.invalid_fields(), 0);
            let shutdown = guard.shutdown(Duration::from_millis(500));
            assert!(shutdown.is_completed());
            assert!(!receipts.overflow.load(Ordering::Acquire));
            let emissions: Vec<_> = emissions.try_iter().collect();
            assert_eq!(emissions.len(), 2);
            let emission_evidence:Vec<_>=emissions.iter().map(|(event,context,outcome)|serde_json::json!({"event":event,"context":context,"outcome":format!("{outcome:?}")})).collect();
            let mut records = Vec::new();
            for entry in std::fs::read_dir(&log_directory).unwrap().flatten() {
                if entry
                    .path()
                    .extension()
                    .is_some_and(|e| e == "jsonl" || e == "log")
                {
                    let text = std::fs::read_to_string(entry.path()).unwrap();
                    assert!(!text.contains("PRIVATE"));
                    if entry.path().extension().unwrap() == "jsonl" {
                        records.extend(
                            text.lines()
                                .map(|line| serde_json::from_str::<Value>(line).unwrap()),
                        );
                    }
                }
            }
            let artifacts = std::path::Path::new(
                "/tmp/octarium-logging-instrumentation-dispatch/rework-r5-B/wire-attempts",
            );
            let artifact_run = artifacts.join(logger.run_id());
            let artifacts = artifact_run.as_path();
            std::fs::create_dir_all(artifacts).unwrap();
            let name = format!(
                "attempt-{attempt}-{}-{}",
                if versions.is_none() {
                    "absent"
                } else if versions == Some(("v22.1.0", "1.4.2")) {
                    "valid"
                } else {
                    "invalid"
                },
                if oversized_frame {
                    "oversized"
                } else {
                    "malformed"
                }
            );
            std::fs::write(artifacts.join(format!("{name}.json")),serde_json::to_vec_pretty(&serde_json::json!({"healthBefore":health_before,"healthAfter":health_after,"finalHealth":shutdown.health(),"records":records,"emissions":emission_evidence,"generation":supervisor.generations[&session]})).unwrap()).unwrap();
            for entry in std::fs::read_dir(&log_directory).unwrap().flatten() {
                if entry.file_type().unwrap().is_file() {
                    std::fs::copy(
                        entry.path(),
                        artifacts.join(format!("{name}-{}", entry.file_name().to_string_lossy())),
                    )
                    .unwrap();
                }
            }
            if !capture_verifier::verify_wire_capture(
                &records,
                &emissions,
                versions,
                oversized_frame,
                &serde_json::to_value(shutdown.health()).unwrap(),
            ) {
                return false;
            }
        }
    }
    let tail = stdout_exit_events(false, true, true);
    assert_stdout_truncation(&tail, 2);
    true
}

#[cfg(unix)]
#[test]
fn shared_node_launch_uses_only_public_extension_without_source_injection() {
    use std::{os::unix::fs::PermissionsExt as _, path::Path};
    let directory = tempfile::tempdir().unwrap();
    let node = directory.path().join("node with spaces");
    let entry = directory.path().join("sdk entry.js");
    std::fs::write(
        &node,
        // The marker must publish complete argv, not the earlier redirection open.
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > launch-argv.pending\nmv launch-argv.pending launch-argv\ncat > /dev/null\n",
    )
    .unwrap();
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut supervisor = RuntimeSupervisor::new(&node);
    supervisor.shared_runtime = true;
    supervisor.resolved_runtime = Some(crate::runtime::ResolvedRuntime {
        node: node.clone(),
        package: directory.path().into(),
        entrypoint: entry.clone(),
        node_version: "v24.18.0".into(),
        pi_version: "1.4.0".into(),
        pi_ai_version: "1.4.0".into(),
    });
    let id = SessionId::new("observer-argv");
    fake_process::start(&mut supervisor, directory.path(), &id);
    let path = directory.path().join("launch-argv");
    assert!(fake_process::wait_for_marker_path(
        &path,
        Duration::from_secs(5)
    ));
    let argv = std::fs::read_to_string(path).unwrap();
    let args: Vec<_> = argv.lines().collect();
    assert_eq!(Path::new(args[0]), entry);
    assert!(!args.contains(&"--import"));
    assert!(args.windows(2).any(|pair| {
        pair[0] == "--extension"
            && Path::new(pair[1]) == supervisor.liveness_bridge.as_ref().unwrap().path()
    }));
    assert!(args.windows(2).any(|pair| pair == ["--mode", "rpc"]));
    assert!(args.contains(&"--extension"));
    assert!(matches!(
        supervisor.stop(&id, Duration::from_secs(5)),
        RuntimeStopOutcome::Stopped { .. }
    ));
}
