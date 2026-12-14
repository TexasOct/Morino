use std::{
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{Receiver, TryRecvError},
    },
    thread::JoinHandle,
    time::Instant,
};

use crate::coordinator::{
    ClientPreferenceFinalizeOutcome, PersistenceFinalizeOutcome, WriterEvidence,
};

pub struct AsyncWorkerHandle {
    pub handle: tokio::task::JoinHandle<()>,
    pub done: Arc<(Mutex<bool>, Condvar)>,
}

pub enum WorkerHandle {
    Thread(JoinHandle<()>),
    Task(AsyncWorkerHandle),
}

impl WorkerHandle {
    pub fn is_finished(&self) -> bool {
        match self {
            Self::Thread(handle) => handle.is_finished(),
            Self::Task(handle) => {
                *handle.done.0.lock().unwrap_or_else(|p| p.into_inner())
                    || handle.handle.is_finished()
            }
        }
    }

    #[allow(
        clippy::result_unit_err,
        reason = "preserves the existing WorkerHandle::join contract"
    )]
    pub fn join(self) -> Result<(), ()> {
        match self {
            Self::Thread(handle) => handle.join().map_err(|_| ()),
            Self::Task(handle) => {
                let (lock, cvar) = &*handle.done;
                let done = lock.lock().unwrap_or_else(|p| p.into_inner());
                let done = cvar
                    .wait_while(done, |done| !*done && !handle.handle.is_finished())
                    .unwrap_or_else(|p| p.into_inner());
                if *done { Ok(()) } else { Err(()) }
            }
        }
    }
}

/// Owns the original writer independently of its shutdown acknowledgement.
/// Callers retain this state through terminal delivery and late cleanup.
pub struct WriterRetirement {
    logger: Option<octarium_logging::Logger>,
    log_owner: u64,
    original_context: Option<octarium_logging::LogContext>,
    logged: bool,
    started: Instant,
    worker: Option<WorkerHandle>,
    wake: Option<tokio::sync::watch::Sender<u64>>,
    reply: Option<Receiver<Result<u64, String>>>,
    acknowledged: Option<Result<u64, String>>,
    outcome: Option<PersistenceFinalizeOutcome>,
    deadline: Instant,
    revision: u64,
    name: &'static str,
}

impl WriterRetirement {
    pub fn new(
        worker: Option<JoinHandle<()>>,
        reply: Option<Receiver<Result<u64, String>>>,
        acknowledged: Option<Result<u64, String>>,
        deadline: Instant,
        revision: u64,
        name: &'static str,
    ) -> Self {
        Self::new_with_handle(
            worker.map(WorkerHandle::Thread),
            reply,
            acknowledged,
            deadline,
            revision,
            name,
            None,
        )
    }

    pub fn new_with_handle(
        worker: Option<WorkerHandle>,
        reply: Option<Receiver<Result<u64, String>>>,
        acknowledged: Option<Result<u64, String>>,
        deadline: Instant,
        revision: u64,
        name: &'static str,
        wake: Option<tokio::sync::watch::Sender<u64>>,
    ) -> Self {
        let outcome = acknowledged
            .as_ref()
            .and_then(|result| result.as_ref().err())
            .map(|error| PersistenceFinalizeOutcome::Failed {
                error: error.clone(),
            });
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            logger: None,
            log_owner: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            original_context: None,
            logged: false,
            started: Instant::now(),
            worker,
            wake,
            reply,
            acknowledged,
            outcome,
            deadline,
            revision,
            name,
        }
    }

    pub fn with_writer_evidence(mut self, evidence: WriterEvidence) -> Self {
        self.original_context = evidence
            .logger
            .as_ref()
            .map(|logger| evidence.context(logger));
        self.logger = evidence.logger;
        self.log_terminal();
        self
    }
    #[cfg(test)]
    pub(super) fn with_logger(mut self, logger: Option<octarium_logging::Logger>) -> Self {
        self.logger = logger;
        self.log_terminal();
        self
    }
    fn log_terminal(&mut self) {
        if self.logged || self.outcome.is_none() {
            return;
        }
        self.logged = true;
        if let Some(logger) = &self.logger {
            let outcome = self.outcome.as_ref().expect("terminal");
            let mut context = octarium_logging::LogContext::new();
            if let Some(reference) = logger.reference(
                octarium_logging::IdentityKind::Operation,
                None,
                &format!("writer:{}", self.log_owner),
            ) {
                context =
                    context.with_reference(octarium_logging::IdentityKind::Operation, reference);
            }
            logger.emit(
                if matches!(outcome, PersistenceFinalizeOutcome::Persisted { .. }) {
                    &crate::instrumentation::WRITER_FINALIZED
                } else {
                    &crate::instrumentation::WRITER_FAILED
                },
                self.original_context.as_ref().unwrap_or(&context),
                |f| {
                    f.unsigned("revision", self.revision);
                    f.boolean("retirement_complete", self.retirement_complete());
                    f.unsigned(
                        "duration_ms",
                        self.started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                    );
                    f.label(
                        "outcome",
                        match outcome {
                            PersistenceFinalizeOutcome::Persisted { .. } => "persisted",
                            PersistenceFinalizeOutcome::Failed { .. } => "failed",
                            PersistenceFinalizeOutcome::TimedOut => "timed_out",
                        },
                    );
                },
            );
        }
    }
    pub fn poll(&mut self) -> Option<PersistenceFinalizeOutcome> {
        // Expiry is checked even when a receipt is already available. A late
        // physical join is cleanup, never evidence of timely persistence.
        if self.outcome.is_none() && Instant::now() >= self.deadline {
            self.outcome = Some(PersistenceFinalizeOutcome::TimedOut);
        }
        if self.acknowledged.is_none() {
            self.acknowledged = match self.reply.as_ref().map(Receiver::try_recv) {
                Some(Ok(result)) => Some(result),
                Some(Err(TryRecvError::Empty)) => None,
                Some(Err(TryRecvError::Disconnected)) => Some(Err(format!(
                    "{} worker stopped without reporting shutdown",
                    self.name
                ))),
                None => Some(Err(format!("{} worker is unavailable", self.name))),
            };
            if self.acknowledged.is_some() {
                self.reply = None;
            }
        }
        if self.outcome.is_none() {
            match &self.acknowledged {
                Some(Err(error)) => {
                    self.outcome = Some(PersistenceFinalizeOutcome::Failed {
                        error: error.clone(),
                    })
                }
                Some(Ok(revision)) if *revision != self.revision => {
                    self.outcome = Some(PersistenceFinalizeOutcome::Failed {
                        error: format!(
                            "{} shutdown revision disagrees with admitted patches",
                            self.name
                        ),
                    });
                }
                _ => {}
            }
        }
        if self.worker.as_ref().is_some_and(WorkerHandle::is_finished) {
            let joined = self.worker.take().expect("finished original writer").join();
            if let Some(wake) = &self.wake {
                wake.send_modify(|seq| *seq = seq.wrapping_add(1));
            }
            if self.outcome.is_none() {
                self.outcome = if joined.is_err() {
                    Some(PersistenceFinalizeOutcome::Failed {
                        error: format!("{} worker panicked during shutdown", self.name),
                    })
                } else if Instant::now() >= self.deadline {
                    Some(PersistenceFinalizeOutcome::TimedOut)
                } else {
                    None
                };
            }
        }
        if self.outcome.is_none()
            && self.retirement_complete()
            && let Some(Ok(revision)) = self.acknowledged
        {
            self.outcome = Some(PersistenceFinalizeOutcome::Persisted { revision });
        }
        self.log_terminal();
        self.outcome.clone()
    }

    pub fn retirement_complete(&self) -> bool {
        self.worker.is_none()
    }
}

/// Nonblocking finalization and physical retirement of the original metadata writer.
/// A terminal failure remains immutable; retain this owner until retirement completes.
pub struct PersistenceFinalization(pub WriterRetirement);

impl PersistenceFinalization {
    pub fn poll(&mut self) -> Option<PersistenceFinalizeOutcome> {
        self.0.poll()
    }
    pub fn retirement_complete(&self) -> bool {
        self.0.retirement_complete()
    }
}

/// Nonblocking finalization and physical retirement of the original client writer.
/// Polling after a timeout collects cleanup without changing the terminal outcome.
pub struct ClientPreferenceFinalization(pub WriterRetirement);

impl ClientPreferenceFinalization {
    pub fn subscribe_wake(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.0
            .wake
            .as_ref()
            .map(tokio::sync::watch::Sender::subscribe)
    }
    pub fn poll(&mut self) -> Option<ClientPreferenceFinalizeOutcome> {
        self.0.poll().map(|outcome| match outcome {
            PersistenceFinalizeOutcome::Persisted { revision } => {
                ClientPreferenceFinalizeOutcome::Persisted { revision }
            }
            PersistenceFinalizeOutcome::Failed { error } => {
                ClientPreferenceFinalizeOutcome::Failed { error }
            }
            PersistenceFinalizeOutcome::TimedOut => ClientPreferenceFinalizeOutcome::TimedOut,
        })
    }
    pub fn retirement_complete(&self) -> bool {
        self.0.retirement_complete()
    }
}

#[cfg(test)]
mod tests;
