use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::persistence::{UiMetadataStore, UiStateV3};
use octarium_client_store::finalization::{PersistenceFinalization, WriterRetirement};
pub use octarium_client_store::{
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
    pub fn begin_finalization(
        mut self,
        deadline: Instant,
    ) -> super::finalization::PersistenceFinalization {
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
pub(super) use octarium_client_store::ClientPreferenceCommand;
pub use octarium_client_store::{
    ClientFlushReceipt, ClientPreferenceCoordinator, ClientPreferenceFinalizeOutcome,
    ClientRemovalReceipt,
};

#[cfg(test)]
mod tests;
