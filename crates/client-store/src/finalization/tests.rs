use std::{sync::mpsc, time::Duration};

use super::*;

fn held_writer(
    result: Option<Result<u64, String>>,
    deadline: Instant,
) -> (WriterRetirement, mpsc::Sender<()>) {
    let (sender, receiver) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let (ready, acknowledged) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        if let Some(result) = result {
            sender.send(result).unwrap();
        }
        drop(sender);
        ready.send(()).unwrap();
        held.recv().unwrap();
    });
    acknowledged.recv_timeout(Duration::from_secs(1)).unwrap();
    (
        WriterRetirement::new(Some(worker), Some(receiver), None, deadline, 3, "test"),
        release,
    )
}

fn collect(writer: &mut WriterRetirement) -> PersistenceFinalizeOutcome {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let outcome = writer.poll();
        if writer.retirement_complete() {
            return outcome.expect("terminal result after physical join");
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
}

#[test]
fn both_facades_hold_success_until_original_thread_is_joined() {
    let deadline = Instant::now() + Duration::from_secs(2);
    let (client, release_client) = held_writer(Some(Ok(3)), deadline);
    let (metadata, release_metadata) = held_writer(Some(Ok(3)), deadline);
    let mut client = ClientPreferenceFinalization(client);
    let mut metadata = PersistenceFinalization(metadata);
    assert_eq!(client.poll(), None);
    assert_eq!(metadata.poll(), None);
    assert!(!client.retirement_complete());
    assert!(!metadata.retirement_complete());
    release_client.send(()).unwrap();
    assert_eq!(
        collect(&mut client.0),
        PersistenceFinalizeOutcome::Persisted { revision: 3 }
    );
    assert_eq!(metadata.poll(), None);
    release_metadata.send(()).unwrap();
    assert_eq!(
        collect(&mut metadata.0),
        PersistenceFinalizeOutcome::Persisted { revision: 3 }
    );
}

#[test]
fn acknowledged_but_held_threads_time_out_and_join_late_without_changing_verdict() {
    let deadline = Instant::now() + Duration::from_millis(20);
    let (mut client, release_client) = held_writer(Some(Ok(3)), deadline);
    let (mut metadata, release_metadata) = held_writer(Some(Ok(3)), deadline);
    while Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(client.poll(), Some(PersistenceFinalizeOutcome::TimedOut));
    assert_eq!(metadata.poll(), Some(PersistenceFinalizeOutcome::TimedOut));
    assert!(!client.retirement_complete());
    assert!(!metadata.retirement_complete());
    release_client.send(()).unwrap();
    release_metadata.send(()).unwrap();
    assert_eq!(collect(&mut client), PersistenceFinalizeOutcome::TimedOut);
    assert_eq!(collect(&mut metadata), PersistenceFinalizeOutcome::TimedOut);
}

#[test]
fn write_error_disconnect_and_revision_mismatch_remain_sticky_after_join() {
    for result in [Some(Err("write failed".into())), None, Some(Ok(2))] {
        let (mut writer, release) = held_writer(result, Instant::now() + Duration::from_secs(1));
        let terminal = writer.poll().unwrap();
        assert!(matches!(
            terminal,
            PersistenceFinalizeOutcome::Failed { .. }
        ));
        assert!(!writer.retirement_complete());
        release.send(()).unwrap();
        assert_eq!(collect(&mut writer), terminal);
        assert_eq!(writer.poll(), Some(terminal));
    }
}

#[test]
fn acknowledged_success_cannot_hide_original_thread_join_failure() {
    let (release, held) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        held.recv().unwrap();
        panic!("controlled original worker panic after acknowledgement");
    });
    let mut writer = WriterRetirement::new(
        Some(worker),
        None,
        Some(Ok(3)),
        Instant::now() + Duration::from_secs(1),
        3,
        "test",
    );
    assert_eq!(writer.poll(), None);
    release.send(()).unwrap();
    assert!(
        matches!(collect(&mut writer), PersistenceFinalizeOutcome::Failed { error }
        if error.contains("panicked"))
    );
    assert!(writer.retirement_complete());
}

#[test]
fn first_finalization_outcome_including_constructor_failure_is_logged_once() {
    let root = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        octarium_logging::LoggingOptions::new()
            .with_directory(root.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    let (mut writer, release) =
        held_writer(Some(Ok(3)), Instant::now() + Duration::from_millis(30));
    writer = writer.with_logger(Some(logger.clone()));
    std::thread::sleep(Duration::from_millis(35));
    assert_eq!(writer.poll(), Some(PersistenceFinalizeOutcome::TimedOut));
    for _ in 0..5 {
        assert_eq!(writer.poll(), Some(PersistenceFinalizeOutcome::TimedOut));
    }
    release.send(()).unwrap();
    assert_eq!(collect(&mut writer), PersistenceFinalizeOutcome::TimedOut);
    let mut failed = WriterRetirement::new(
        None,
        None,
        Some(Err("PRIVATE_ERROR_SENTINEL".into())),
        Instant::now(),
        7,
        "test",
    )
    .with_logger(Some(logger.clone()));
    for _ in 0..5 {
        assert!(matches!(
            failed.poll(),
            Some(PersistenceFinalizeOutcome::Failed { .. })
        ));
    }
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut failures = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "jsonl" || e == "log") {
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains("PRIVATE_ERROR_SENTINEL"));
            if path.extension().unwrap() == "jsonl" {
                failures.extend(
                    text.lines()
                        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                        .filter(|r| r["event"] == "persistence.writer.failed"),
                );
            }
        }
    }
    assert_eq!(failures.len(), 2);
    assert_ne!(
        failures[0]["context"]["operation_id"],
        failures[1]["context"]["operation_id"]
    );
}

#[test]
fn transferred_writer_identity_remains_original_on_timeout_and_late_join() {
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        octarium_logging::LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    let mut evidence = crate::coordinator::WriterEvidence::default();
    evidence.logger = Some(logger.clone());
    let expected = serde_json::to_value(evidence.context(&logger)).unwrap();
    let (mut writer, release) =
        held_writer(Some(Ok(3)), Instant::now() + Duration::from_millis(25));
    writer = writer.with_writer_evidence(evidence);
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(writer.poll(), Some(PersistenceFinalizeOutcome::TimedOut));
    release.send(()).unwrap();
    assert_eq!(collect(&mut writer), PersistenceFinalizeOutcome::TimedOut);
    assert_eq!(writer.poll(), Some(PersistenceFinalizeOutcome::TimedOut));
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut records = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "jsonl") {
            records.extend(
                std::fs::read_to_string(path)
                    .unwrap()
                    .lines()
                    .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
            );
        }
    }
    let terminal: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "persistence.writer.failed")
        .collect();
    assert_eq!(terminal.len(), 1);
    assert_eq!(terminal[0]["context"], expected);
    assert_eq!(terminal[0]["fields"]["outcome"], "timed_out");
}
