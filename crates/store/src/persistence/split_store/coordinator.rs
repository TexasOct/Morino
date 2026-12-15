use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::persistence::{UiMetadataStore, UiStateV3};
use octarium_client_store::finalization::{PersistenceFinalization, WriterRetirement};
use octarium_client_store::{
    DEFAULT_PERSISTENCE_DEBOUNCE, DEFAULT_PERSISTENCE_SHUTDOWN_TIMEOUT, PersistenceEvent,
    PersistenceFinalizeOutcome, WriterEvidence,
};

enum WorkerCommand {
    #[cfg(test)]
    Pause {
        entered: Sender<()>,
        resume: Receiver<()>,
    },
    Schedule {
        revision: u64,
        state: Box<UiStateV3>,
    },
    Flush(Sender<Result<u64, String>>),
    Shutdown(Sender<Result<u64, String>>),
}

pub struct PersistenceCoordinator {
    logger: std::sync::Arc<std::sync::Mutex<WriterEvidence>>,
    commands: Option<Sender<WorkerCommand>>,
    events: Receiver<PersistenceEvent>,
    worker: Option<JoinHandle<()>>,
    next_revision: u64,
    shutdown_reply: Option<Receiver<Result<u64, String>>>,
    shutdown_result: Option<Result<u64, String>>,
}

/// Final result of consuming a persistence coordinator during application close.
///
/// `begin_finalization` retains the original worker through terminal delivery.
/// Its successful result requires physical join within the captured deadline;
/// timeout and failure remain immutable through late cleanup. The legacy
/// consuming `finalize` API retains its acknowledgement-only behavior and must
/// not be used for native-close physical retirement.
impl PersistenceCoordinator {
    pub fn set_logger(&mut self, logger: Option<octarium_logging::Logger>) {
        self.logger.lock().unwrap_or_else(|p| p.into_inner()).logger = logger;
    }
    /// Transfer the original writer and any already-issued shutdown to one
    /// nonblocking owner. The caller's absolute deadline is never renewed.
    pub fn begin_finalization(mut self, deadline: Instant) -> PersistenceFinalization {
        if self.shutdown_reply.is_none()
            && self.shutdown_result.is_none()
            && let Some(commands) = self.commands.take()
        {
            let (sender, receiver) = mpsc::channel();
            if commands.send(WorkerCommand::Shutdown(sender)).is_ok() {
                self.shutdown_reply = Some(receiver);
            } else {
                self.shutdown_result = Some(Err("persistence worker is unavailable".into()));
            }
        }
        self.commands = None;
        PersistenceFinalization(
            WriterRetirement::new(
                self.worker.take(),
                self.shutdown_reply.take(),
                self.shutdown_result.take(),
                deadline,
                self.next_revision.saturating_sub(1),
                "persistence",
            )
            .with_writer_evidence(
                self.logger
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone(),
            ),
        )
    }

    #[cfg(test)]
    fn test_fixture(
        commands: Option<Sender<WorkerCommand>>,
        events: Receiver<PersistenceEvent>,
        worker: Option<JoinHandle<()>>,
        next_revision: u64,
    ) -> Self {
        Self {
            logger: Default::default(),
            commands,
            events,
            worker,
            next_revision,
            shutdown_reply: None,
            shutdown_result: None,
        }
    }

    pub fn new(store: UiMetadataStore) -> Self {
        Self::with_debounce(store, DEFAULT_PERSISTENCE_DEBOUNCE)
    }

    pub fn with_debounce(store: UiMetadataStore, debounce: Duration) -> Self {
        let logger = std::sync::Arc::new(std::sync::Mutex::new(WriterEvidence::default()));
        let worker_logger = logger.clone();
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("octarium-ui-persistence".into())
            .spawn(move || {
                drop(worker_logger);
                persistence_worker(store, debounce, command_rx, event_tx)
            })
            .expect("persistence worker thread must start");
        Self {
            logger,
            commands: Some(command_tx),
            events: event_rx,
            worker: Some(worker),
            next_revision: 1,
            shutdown_reply: None,
            shutdown_result: None,
        }
    }

    pub fn schedule(&mut self, state: UiStateV3) -> Result<u64, String> {
        let revision = self.next_revision;
        self.commands
            .as_ref()
            .ok_or_else(|| "persistence worker has already shut down".to_owned())?
            .send(WorkerCommand::Schedule {
                revision,
                state: Box::new(state),
            })
            .map_err(|_| "persistence worker is unavailable".to_owned())?;
        self.next_revision = self.next_revision.saturating_add(1);
        Ok(revision)
    }

    pub fn try_recv(&self) -> Option<PersistenceEvent> {
        self.events.try_recv().ok()
    }

    #[cfg(test)]
    pub(in crate::persistence) fn pause_worker(&self) -> Sender<()> {
        let (entered, ready) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        self.commands
            .as_ref()
            .unwrap()
            .send(WorkerCommand::Pause {
                entered,
                resume: paused,
            })
            .unwrap();
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        resume
    }

    #[cfg(test)]
    pub(in crate::persistence) fn wait_for_event(
        &self,
        timeout: Duration,
    ) -> Result<PersistenceEvent, RecvTimeoutError> {
        self.events.recv_timeout(timeout)
    }

    pub fn flush(&self, timeout: Duration) -> Result<u64, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.commands
            .as_ref()
            .ok_or_else(|| "persistence worker has already shut down".to_owned())?
            .send(WorkerCommand::Flush(reply_tx))
            .map_err(|_| "persistence worker is unavailable".to_owned())?;
        reply_rx
            .recv_timeout(timeout)
            .map_err(|_| "timed out waiting for GUI metadata flush".to_owned())?
    }

    /// Consumes the coordinator and requests one final worker flush with one
    /// total deadline.
    ///
    /// The worker owns serialization and file I/O. This call only sends the
    /// shutdown request and waits for its result. If the deadline expires, the
    /// worker handle is detached and `Drop` cannot retry or extend the wait.
    pub fn finalize(mut self, timeout: Duration) -> PersistenceFinalizeOutcome {
        let Some(commands) = self.commands.take() else {
            return match self.shutdown_result.take() {
                Some(Ok(revision)) => PersistenceFinalizeOutcome::Persisted { revision },
                Some(Err(error)) => PersistenceFinalizeOutcome::Failed { error },
                None => PersistenceFinalizeOutcome::Failed {
                    error: "persistence worker is unavailable".to_owned(),
                },
            };
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        if commands.send(WorkerCommand::Shutdown(reply_tx)).is_err() {
            self.worker = None;
            return PersistenceFinalizeOutcome::Failed {
                error: "persistence worker is unavailable".to_owned(),
            };
        }
        drop(commands);

        match reply_rx.recv_timeout(timeout) {
            Ok(Ok(revision)) => {
                // Sending the reply is the worker's last action. Detaching the
                // finished handle avoids an additional unbounded join after the
                // caller's single deadline has been satisfied.
                self.worker = None;
                PersistenceFinalizeOutcome::Persisted { revision }
            }
            Ok(Err(error)) => {
                self.worker = None;
                PersistenceFinalizeOutcome::Failed { error }
            }
            Err(RecvTimeoutError::Timeout) => {
                // Dropping a JoinHandle detaches the worker. Clear every owned
                // handle first so Drop cannot send or await another shutdown.
                self.worker = None;
                self.shutdown_reply = None;
                PersistenceFinalizeOutcome::TimedOut
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.worker = None;
                PersistenceFinalizeOutcome::Failed {
                    error: "persistence worker stopped without reporting shutdown".to_owned(),
                }
            }
        }
    }

    pub fn shutdown(&mut self, timeout: Duration) -> Result<u64, String> {
        if let Some(result) = &self.shutdown_result {
            return result.clone();
        }
        if self.shutdown_reply.is_none() {
            let Some(commands) = self.commands.take() else {
                return Err("persistence worker is unavailable".to_owned());
            };
            let (reply_tx, reply_rx) = mpsc::channel();
            if commands.send(WorkerCommand::Shutdown(reply_tx)).is_err() {
                let result = Err("persistence worker is unavailable".to_owned());
                self.shutdown_result = Some(result.clone());
                self.join_worker()?;
                return result;
            }
            drop(commands);
            self.shutdown_reply = Some(reply_rx);
        }

        let result = match self
            .shutdown_reply
            .as_ref()
            .expect("shutdown receiver was initialized")
            .recv_timeout(timeout)
        {
            Ok(result) => {
                self.shutdown_reply = None;
                self.join_worker()?;
                result
            }
            Err(RecvTimeoutError::Timeout) => {
                return Err("timed out waiting for GUI metadata shutdown".to_owned());
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.shutdown_reply = None;
                self.join_worker()?;
                Err("persistence worker stopped without reporting shutdown".to_owned())
            }
        };
        self.shutdown_result = Some(result.clone());
        result
    }

    fn join_worker(&mut self) -> Result<(), String> {
        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| "persistence worker panicked during shutdown".to_owned())?;
        }
        Ok(())
    }
}

impl Drop for PersistenceCoordinator {
    fn drop(&mut self) {
        if self.worker.is_some() {
            let _ = self.shutdown(DEFAULT_PERSISTENCE_SHUTDOWN_TIMEOUT);
        }
    }
}

fn persistence_worker(
    store: UiMetadataStore,
    debounce: Duration,
    commands: Receiver<WorkerCommand>,
    events: Sender<PersistenceEvent>,
) {
    let mut pending: Option<(u64, UiStateV3)> = None;
    let mut last_persisted = 0;
    let mut deadline: Option<Instant> = None;
    loop {
        let command = match deadline {
            Some(at) => match commands.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match commands.recv() {
                Ok(command) => Some(command),
                Err(_) => break,
            },
        };
        match command {
            #[cfg(test)]
            Some(WorkerCommand::Pause { entered, resume }) => {
                let _ = entered.send(());
                let _ = resume.recv_timeout(Duration::from_secs(5));
            }
            Some(WorkerCommand::Schedule { revision, state }) => {
                pending = Some((revision, *state));
                deadline = Some(Instant::now() + debounce);
            }
            Some(WorkerCommand::Flush(reply)) => {
                deadline = None;
                let result = persist_pending(&store, &events, &mut pending, &mut last_persisted);
                let _ = reply.send(result);
            }
            Some(WorkerCommand::Shutdown(reply)) => {
                let result = persist_pending(&store, &events, &mut pending, &mut last_persisted);
                let _ = reply.send(result);
                break;
            }
            None => {
                deadline = None;
                let _ = persist_pending(&store, &events, &mut pending, &mut last_persisted);
            }
        }
    }
}

fn persist_pending(
    store: &UiMetadataStore,
    events: &Sender<PersistenceEvent>,
    pending: &mut Option<(u64, UiStateV3)>,
    last_persisted: &mut u64,
) -> Result<u64, String> {
    let Some((revision, state)) = pending.as_ref() else {
        return Ok(*last_persisted);
    };
    let revision = *revision;
    match store.save(state) {
        Ok(()) => {
            *pending = None;
            *last_persisted = revision;
            let _ = events.send(PersistenceEvent::Persisted {
                revision,
                path: store.path().to_path_buf(),
            });
            Ok(revision)
        }
        Err(error) => {
            let error = error.to_string();
            let _ = events.send(PersistenceEvent::Failed {
                revision,
                path: store.path().to_path_buf(),
                error: error.clone(),
            });
            Err(error)
        }
    }
}

#[cfg(test)]
use octarium_client_store::{
    ClientPreferenceCommand, ClientPreferenceCoordinator, ClientPreferenceFinalizeOutcome,
};

#[cfg(test)]
mod tests {
    use crate::persistence::ClientPreferences;

    mod client_finalization {
        use std::{
            sync::mpsc,
            thread,
            time::{Duration, Instant},
        };

        use super::super::{
            ClientPreferenceCommand, ClientPreferenceCoordinator, ClientPreferenceFinalizeOutcome,
            PersistenceEvent,
        };

        #[test]
        fn syntax_scheduling_rejects_missing_and_disconnected_workers() {
            use octarium_domain::settings::syntax::SyntaxThemePatch;
            for disconnected in [false, true] {
                let (sender, receiver) = mpsc::channel();
                drop(receiver);
                let (_, events) = mpsc::channel();
                let mut coordinator = ClientPreferenceCoordinator::test_fixture(
                    disconnected.then_some(sender),
                    events,
                    None,
                    1,
                );
                assert!(
                    coordinator
                        .schedule_syntax_theme(SyntaxThemePatch::Light(None))
                        .is_err()
                );
                assert_eq!(coordinator.next_revision_for_test(), 1);
                // No actual worker exists in this fixture.
                coordinator.clear_commands_for_test();
            }
        }

        #[test]
        fn client_finalize_times_out_without_drop_retry_or_join() {
            let (commands, receiver) = mpsc::channel();
            let (_, events) = mpsc::channel::<PersistenceEvent>();
            let (release, wait) = mpsc::channel();
            let (finished, completion) = mpsc::channel();
            let worker = thread::spawn(move || {
                let ClientPreferenceCommand::Shutdown(reply) = receiver.recv().unwrap() else {
                    panic!("finalization must request shutdown");
                };
                wait.recv().unwrap();
                assert!(
                    receiver.recv().is_err(),
                    "Drop must not send another shutdown"
                );
                assert!(
                    reply.send(Ok(7)).is_err(),
                    "a late result cannot change the timeout"
                );
                finished.send(()).unwrap();
            });
            let coordinator =
                ClientPreferenceCoordinator::test_fixture(Some(commands), events, Some(worker), 1);
            let started = Instant::now();
            let outcome = coordinator.finalize(Duration::from_millis(10));
            release.send(()).unwrap();
            assert_eq!(outcome, ClientPreferenceFinalizeOutcome::TimedOut);
            assert!(started.elapsed() < Duration::from_millis(100));
            completion.recv_timeout(Duration::from_secs(1)).unwrap();
        }
    }
    mod retirement {
        use super::super::*;

        macro_rules! exercise_original_handle {
            ($owner:ident, $command:ident, $outcome:ident, $already_stopping:expr, $expire:expr) => {{
                let (commands, receiver) = mpsc::channel();
                let (_, events) = mpsc::channel();
                let (ready, acknowledged) = mpsc::channel();
                let (release, held) = mpsc::channel();
                let (allow_reply, reply_allowed) = mpsc::channel();
                let worker = thread::spawn(move || {
                    let $command::Shutdown(reply) = receiver.recv().unwrap() else {
                        panic!("expected the original shutdown");
                    };
                    reply_allowed.recv().unwrap();
                    reply.send(Ok(3)).unwrap();
                    ready.send(()).unwrap();
                    held.recv().unwrap();
                    assert!(
                        matches!(receiver.try_recv(), Err(mpsc::TryRecvError::Disconnected)),
                        "no Drop retry or second shutdown may be submitted"
                    );
                });
                let mut owner = $owner::test_fixture(Some(commands), events, Some(worker), 4);
                if $already_stopping {
                    assert!(owner.shutdown(Duration::ZERO).is_err());
                }
                let deadline =
                    Instant::now() + Duration::from_millis(if $expire { 30 } else { 1000 });
                let mut finalization = owner.begin_finalization(deadline);
                allow_reply.send(()).unwrap();
                acknowledged.recv_timeout(Duration::from_secs(1)).unwrap();
                assert_eq!(finalization.poll(), None, "acknowledgement is not a join");
                assert!(!finalization.retirement_complete());
                let expected = if $expire {
                    while Instant::now() < deadline {
                        thread::yield_now();
                    }
                    assert_eq!(finalization.poll(), Some($outcome::TimedOut));
                    assert!(!finalization.retirement_complete());
                    $outcome::TimedOut
                } else {
                    $outcome::Persisted { revision: 3 }
                };
                release.send(()).unwrap();
                let cleanup_deadline = Instant::now() + Duration::from_secs(1);
                loop {
                    let result = finalization.poll();
                    if finalization.retirement_complete() {
                        assert_eq!(result, Some(expected));
                        break;
                    }
                    assert!(Instant::now() < cleanup_deadline);
                    thread::yield_now();
                }
            }};
        }

        #[test]
        fn original_client_and_metadata_handles_are_joined_before_success() {
            exercise_original_handle!(
                ClientPreferenceCoordinator,
                ClientPreferenceCommand,
                ClientPreferenceFinalizeOutcome,
                false,
                false
            );
            exercise_original_handle!(
                PersistenceCoordinator,
                WorkerCommand,
                PersistenceFinalizeOutcome,
                false,
                false
            );
        }

        #[test]
        fn existing_shutdown_transfers_without_resubmission_and_late_join_cannot_change_timeout() {
            exercise_original_handle!(
                ClientPreferenceCoordinator,
                ClientPreferenceCommand,
                ClientPreferenceFinalizeOutcome,
                true,
                true
            );
            exercise_original_handle!(
                PersistenceCoordinator,
                WorkerCommand,
                PersistenceFinalizeOutcome,
                true,
                true
            );
        }

        macro_rules! exercise_send_failure {
            ($owner:ident, $command:ident, $outcome:ident) => {{
                let (commands, receiver) = mpsc::channel::<$command>();
                let (_, events) = mpsc::channel();
                let (ready, stopped_receiving) = mpsc::channel();
                let (release, held) = mpsc::channel();
                let worker = thread::spawn(move || {
                    drop(receiver);
                    ready.send(()).unwrap();
                    held.recv().unwrap();
                });
                stopped_receiving
                    .recv_timeout(Duration::from_secs(1))
                    .unwrap();
                let owner = $owner::test_fixture(Some(commands), events, Some(worker), 1);
                let mut finalization =
                    owner.begin_finalization(Instant::now() + Duration::from_secs(1));
                let terminal = finalization.poll().unwrap();
                assert!(matches!(terminal, $outcome::Failed { .. }));
                assert!(!finalization.retirement_complete());
                release.send(()).unwrap();
                let deadline = Instant::now() + Duration::from_secs(1);
                while !finalization.retirement_complete() {
                    assert_eq!(finalization.poll(), Some(terminal.clone()));
                    assert!(Instant::now() < deadline);
                    thread::yield_now();
                }
            }};
        }

        #[test]
        fn shutdown_send_failure_keeps_both_original_threads_until_actual_join() {
            exercise_send_failure!(
                ClientPreferenceCoordinator,
                ClientPreferenceCommand,
                ClientPreferenceFinalizeOutcome
            );
            exercise_send_failure!(
                PersistenceCoordinator,
                WorkerCommand,
                PersistenceFinalizeOutcome
            );
        }
    }

    // Local stand-in for the backend's desktop activation helper: publish a fresh
    // generation for a test-owned metadata directory.
    fn activate_test_store(
        metadata: &crate::persistence::UiMetadataStore,
        drafts: &crate::persistence::DraftStore,
    ) -> String {
        let paths = crate::persistence::paths_for_metadata_store(metadata);
        crate::persistence::migrate(crate::persistence::MigrationRequest {
            metadata_store: metadata,
            draft_store: drafts,
            paths: paths.clone(),
            generation: "gen-coordinator-test".into(),
            backend_id: octarium_api::BackendId::parse("local-coordinator-test").unwrap(),
        })
        .unwrap();
        crate::persistence::load_activation(&paths)
            .unwrap()
            .unwrap()
            .generation
    }

    // Records dropped by the non-blocking log sink, as opposed to records removed
    // by a semantic filter.
    fn log_sink_dropped(health: &serde_json::Value) -> u64 {
        let files = &health["files_json"];
        health["control_dropped"].as_u64().unwrap_or(0)
            + files["contention_dropped"].as_u64().unwrap_or(0)
            + files["queue_dropped"]
                .as_array()
                .map(|levels| levels.iter().filter_map(serde_json::Value::as_u64).sum())
                .unwrap_or(0)
    }

    #[test]
    fn logging_preferences_are_actual_receipts_with_writer_identity_patch_fields_and_no_poll_duplicates()
     {
        use super::*;
        let root = tempfile::tempdir().unwrap();
        let logs = tempfile::tempdir().unwrap();
        let metadata = UiMetadataStore::new(root.path().join("PRIVATE_PATH_SENTINEL.json"));
        let drafts = crate::persistence::DraftStore::for_metadata_path(metadata.path());
        let generation = activate_test_store(&metadata, &drafts);
        let store = crate::persistence::open_paired_client_store(
            crate::persistence::paths_for_metadata_store(&metadata),
            &generation,
        );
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
        let directory = logger.directory().unwrap().to_path_buf();
        let mut writer = ClientPreferenceCoordinator::new(store);
        writer.set_logger(Some(logger.clone()));
        let revision = writer
            .schedule(ClientPreferences::new(
                Default::default(),
                Default::default(),
                None,
            ))
            .unwrap();
        writer.flush(Duration::from_secs(2)).unwrap();
        for _ in 0..10 {
            let _ = writer.try_recv();
        }
        writer.flush(Duration::from_secs(2)).unwrap();
        writer.shutdown(Duration::from_secs(2)).unwrap();
        assert_eq!(logger.health().invalid_fields(), 0);
        assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
        let mut records = Vec::new();
        for entry in std::fs::read_dir(directory).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "log" || e == "jsonl") {
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(!text.contains("PRIVATE_"));
                if path.extension().unwrap() == "jsonl" {
                    records.extend(
                        text.lines()
                            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                    );
                }
            }
        }
        let writes: Vec<_> = records
            .iter()
            .filter(|r| r["event"] == "persistence.preferences.flushed")
            .collect();
        assert_eq!(writes.len(), 1);
        assert!(writes[0]["context"]["operation_id"].is_string());
        assert_eq!(writes[0]["fields"]["revision"], revision);
        assert_eq!(writes[0]["fields"]["preferences_present"], true);
        assert_eq!(writes[0]["fields"]["snapshot_count"], 0);
    }

    #[test]
    fn original_writer_receipts_keep_identity_through_finalization_at_same_revision() {
        use super::*;
        let logs = tempfile::tempdir().unwrap();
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
        let directory = logger.directory().unwrap().to_path_buf();
        let mut originals = Vec::new();
        let mut roots = Vec::new();
        for _ in 0..2 {
            let root = tempfile::tempdir().unwrap();
            let metadata = UiMetadataStore::new(root.path().join("metadata.json"));
            let drafts = crate::persistence::DraftStore::for_metadata_path(metadata.path());
            let generation = activate_test_store(&metadata, &drafts);
            let mut writer =
                ClientPreferenceCoordinator::new(crate::persistence::open_paired_client_store(
                    crate::persistence::paths_for_metadata_store(&metadata),
                    &generation,
                ));
            writer.set_logger(Some(logger.clone()));
            let revision = writer
                .schedule(ClientPreferences::new(
                    Default::default(),
                    Default::default(),
                    None,
                ))
                .unwrap();
            assert_eq!(revision, 1);
            writer.flush(Duration::from_secs(2)).unwrap();
            let context = writer.logger.lock().unwrap().context(&logger);
            originals.push(serde_json::to_value(context).unwrap());
            let mut finalizer = writer.begin_finalization(Instant::now() + Duration::from_secs(2));
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if let Some(outcome) = finalizer.poll() {
                    assert_eq!(
                        outcome,
                        ClientPreferenceFinalizeOutcome::Persisted { revision: 1 }
                    );
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::yield_now();
            }
            assert!(finalizer.retirement_complete());
            roots.push(root);
        }
        assert_ne!(originals[0], originals[1]);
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
        for context in originals {
            for name in [
                "persistence.preferences.flushed",
                "persistence.writer.finalized",
            ] {
                let matching: Vec<_> = records
                    .iter()
                    .filter(|r| r["event"] == name && r["context"] == context)
                    .collect();
                assert_eq!(
                    matching.len(),
                    1,
                    "{name} must retain original writer context"
                );
                assert_eq!(matching[0]["fields"]["revision"], 1);
            }
        }
    }

    #[test]
    fn captured_removal_snapshot_tracks_success_receipt_only() {
        for fail in [false, true] {
            (0..4)
                .find_map(|_| captured_removal_snapshot_attempt(fail))
                .expect("all fresh removal scenarios lost diagnostic evidence");
        }
    }

    fn captured_removal_snapshot_attempt(fail: bool) -> Option<()> {
        use super::*;
        use crate::{
            persistence::{CapturedClientWorkspaceRemoval, ClientWorkspaceRemoval},
            workspaces::api::WorkspaceRegistryAdapter,
        };
        {
            let root = tempfile::tempdir().unwrap();
            let logs = tempfile::tempdir().unwrap();
            let project = root.path().join("project");
            std::fs::create_dir(&project).unwrap();
            let metadata = UiMetadataStore::new(root.path().join("metadata.json"));
            let drafts = crate::persistence::DraftStore::for_metadata_path(metadata.path());
            let backend =
                octarium_api::identity::BackendId::parse("PRIVATE_BACKEND_SENTINEL").unwrap();
            let registry = WorkspaceRegistryAdapter::migrate_and_open(
                &metadata,
                &drafts,
                "removal",
                backend.clone(),
            )
            .unwrap();
            registry
                .register_project(project, "PRIVATE_PROJECT_SENTINEL".into(), None)
                .unwrap();
            // Registration leaves the project without a workspace; the guided
            // page's second command seeds the row this removal targets.
            let workspace = octarium_domain::workspace::WorkspaceId::new();
            registry
                .register_workspace(octarium_domain::workspace::WorkspaceDefinition {
                    id: workspace.clone(),
                    project_id: registry.snapshot().projects[0].id.clone(),
                    checkout: None,
                    name: "Default".into(),
                    session_ids: vec![],
                })
                .unwrap();
            let authority = registry.capture_release_authority().unwrap();
            let mut writer =
                ClientPreferenceCoordinator::new(crate::persistence::open_paired_client_store(
                    crate::persistence::paths_for_metadata_store(&metadata),
                    "removal",
                ));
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
            let directory = logger.directory().unwrap().to_path_buf();
            writer.set_logger(Some(logger.clone()));
            let mut receipt = writer
                .schedule_captured_workspace_removal(CapturedClientWorkspaceRemoval::new(
                    ClientWorkspaceRemoval {
                        backend_id: backend,
                        workspaces: vec![workspace],
                        projects: vec![],
                    },
                    authority,
                    if fail {
                        Instant::now()
                    } else {
                        Instant::now() + Duration::from_secs(2)
                    },
                ))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            let result = loop {
                if let Some(result) = receipt.try_poll() {
                    break result;
                }
                assert!(Instant::now() < deadline);
                thread::yield_now();
            };
            assert_eq!(result.is_err(), fail);
            // Join the original writer before sampling its diagnostic state, so
            // the sample cannot race the removal worker's final log emission.
            writer.shutdown(Duration::from_secs(2)).unwrap();
            writer.log_diagnostic_snapshot(&logger, &Default::default());
            assert_eq!(
                writer.logger.lock().unwrap().persisted_revision,
                if fail { 0 } else { 1 }
            );
            let report = guard.shutdown(Duration::from_millis(500));
            let health = serde_json::to_value(report.health()).unwrap();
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
            let snapshots: Vec<_> = records
                .iter()
                .filter(|r| r["event"] == "diagnostic.writer.snapshot")
                .collect();
            if !report.is_completed() || (snapshots.is_empty() && log_sink_dropped(&health) > 0) {
                return None;
            }
            assert_eq!(
                snapshots.len(),
                1,
                "snapshot absence without proven sink loss is a failure"
            );
            let snapshot = snapshots[0];
            assert_eq!(snapshot["fields"]["admitted_revision"], 1);
            assert_eq!(
                snapshot["fields"]["persisted_revision"],
                if fail { 0 } else { 1 }
            );
            assert_eq!(snapshot["fields"]["pending"], fail);
            Some(())
        }
    }
}
