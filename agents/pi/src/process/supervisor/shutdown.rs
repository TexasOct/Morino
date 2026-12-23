use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use octarium_agent_protocol::ObservationOrigin;
use octarium_domain::SessionId;

use super::{
    super::lifecycle::RuntimeStopOutcome, ExitReport, FORCED_STOP_TIMEOUT, GRACEFUL_STOP_TIMEOUT,
    MAX_KILL_AFTER, ProcessControl, RuntimeEvent, RuntimeEventKind, RuntimeSupervisor,
    StoppingRuntime,
};
use crate::instrumentation::{OUTPUT_TRUNCATED, STOP_REQUESTED};

impl RuntimeSupervisor {
    /// Release a session runtime without blocking the caller.
    ///
    /// The command sender closes, but queued writes may delay stdin EOF. The
    /// worker enforces a graceful deadline and retains process ownership until
    /// confirmed exit; start rejects this session while it remains reserved.
    /// Events from the released generation are dropped by [`Self::poll`].
    pub fn release(&mut self, session_id: &SessionId) {
        self.retire_exited(session_id);
        if let Some(handle) = self.stopping.get_mut(session_id) {
            handle.deliver_exit = false;
        }
        if let Some(handle) = self.runtimes.remove(session_id) {
            if let Some(logger) = &handle.events.logger {
                logger.emit(
                    &STOP_REQUESTED,
                    &handle
                        .events
                        .producer
                        .context(logger, &session_id.0, handle.generation),
                    |f| {
                        f.label("origin", "release");
                        f.unsigned("grace_ms", GRACEFUL_STOP_TIMEOUT.as_millis() as u64);
                    },
                );
            }
            let _ = handle.control_tx.send(ProcessControl::Stop {
                kill_after: GRACEFUL_STOP_TIMEOUT,
            });
            // The reservation outlives the sender. Buffered commands may still
            // be draining, so dropping it does not synchronously close stdin.
            self.stopping.insert(session_id.clone(), handle.into());
        }
        self.pending.retain(|(id, _), _| id != session_id);
        self.completions.remove(session_id);
        self.reap_stopping();
    }

    pub(super) fn reap_stopping(&mut self) {
        let mut completed = Vec::new();
        self.stopping.retain(|session_id, handle| {
            // is_finished is a nonblocking check. A reader held by the full
            // event queue keeps this slot reserved until poll frees capacity.
            // Joining that reader here without this check could hang forever.
            if handle.worker.finished_without_consuming() && handle.worker.io_finished() {
                let report = handle.worker.take_report();
                handle.worker.join();
                let dropped = handle.worker.dropped_output.load(Ordering::Acquire);
                if dropped > 0
                    && let Some(logger) = &handle.events.logger { logger.emit(&OUTPUT_TRUNCATED, &handle.events.producer.context(logger, &session_id.0, handle.generation), |f| { f.unsigned("dropped_count", dropped as u64); f.label("phase", "reap"); }); }
                if dropped > 0 && handle.deliver_exit {
                    completed.push(RuntimeEvent {
                        observation: handle.events.producer.observe(ObservationOrigin::Supervisor),
session_id: session_id.clone(),
                        generation: handle.generation,
                        kind: RuntimeEventKind::Stderr(format!(
                            "Pi RPC output truncated after process exit: at least {dropped} already-read records or diagnostics could not be delivered (event queue full or unterminated stdout; includes buffered stdout tails)"
                        )),
                    });
                }
                if handle.deliver_exit
                    && let Some(report) = report
                {
                    completed.push(RuntimeEvent {
                        observation: handle.events.producer.observe(ObservationOrigin::Supervisor),
session_id: session_id.clone(),
                        generation: handle.generation,
                        kind: RuntimeEventKind::Exited {
                            code: report.code(),
                        },
                    });
                }
                return false;
            }
            true
        });
        for event in completed {
            event.observation.trace(
                self.event_tx.logger.as_ref(),
                &event.session_id.0,
                event.generation,
                "created",
                "received",
                ("unknown", "unknown"),
            );
            self.completions
                .entry(event.session_id.clone())
                .or_default()
                .push(event);
        }
    }

    pub(super) fn retire_exited(&mut self, session_id: &SessionId) {
        if self.runtimes.get(session_id).is_some_and(|handle| {
            handle.worker.reaped.load(Ordering::Acquire) && handle.worker.io_finished()
        }) {
            let handle = self.runtimes.remove(session_id).expect("checked above");
            let mut stopping: StoppingRuntime = handle.into();
            stopping.deliver_exit = true;
            self.stopping.insert(session_id.clone(), stopping);
            self.pending.retain(|(id, _), _| id != session_id);
        }
    }

    /// Stop one session runtime deterministically within a bounded window.
    ///
    /// Closes the command queue, waits for confirmed exit, and forces a kill
    /// when the graceful window lapses. Buffered writes can delay stdin EOF.
    /// Blocking: call it from a teardown worker or the close coordinator, never
    /// from a rendered frame. A runtime already [`Self::release`]d remains reserved;
    /// stop can wait for and escalate its shutdown.
    pub fn stop(&mut self, session_id: &SessionId, timeout: Duration) -> RuntimeStopOutcome {
        let timeout = timeout.min(MAX_KILL_AFTER);
        self.stop_with_windows(session_id, timeout, None)
    }

    /// Stop one session runtime within a caller's **total** wall-clock budget.
    ///
    /// Unlike [`Self::stop`], which treats `timeout` as the graceful wait before
    /// escalating to `SIGKILL`, this reserves kill/reap headroom inside
    /// `total_budget` and caps the graceful phase at [`GRACEFUL_STOP_TIMEOUT`].
    /// If the stop still misses `total_budget` (or cannot confirm exit in time),
    /// the background worker delivers `Exited` on the next [`Self::poll`] so
    /// upstream session ownership cannot remain stranded in `Draining`.
    pub(crate) fn stop_within(
        &mut self,
        session_id: &SessionId,
        total_budget: Duration,
    ) -> RuntimeStopOutcome {
        let total_budget = total_budget.min(MAX_KILL_AFTER);
        let kill_reserve = FORCED_STOP_TIMEOUT.min(total_budget / 2);
        let graceful = total_budget
            .saturating_sub(kill_reserve)
            .min(GRACEFUL_STOP_TIMEOUT);
        self.stop_with_windows(session_id, graceful, Some(Instant::now() + total_budget))
    }

    fn stop_with_windows(
        &mut self,
        session_id: &SessionId,
        graceful: Duration,
        deadline: Option<Instant>,
    ) -> RuntimeStopOutcome {
        if let Some(handle) = self.stopping.get_mut(session_id) {
            handle.deliver_exit = false;
        }
        if let Some(handle) = self.runtimes.remove(session_id) {
            if let Some(logger) = &handle.events.logger {
                logger.emit(
                    &STOP_REQUESTED,
                    &handle
                        .events
                        .producer
                        .context(logger, &session_id.0, handle.generation),
                    |f| {
                        f.label("origin", "explicit_stop");
                        f.unsigned("grace_ms", graceful.as_millis() as u64);
                    },
                );
            }
            // Dropping the sender does not synchronously close stdin: buffered
            // commands can keep the writer (and stdin) alive or block in write.
            let _ = handle.control_tx.send(ProcessControl::Stop {
                kill_after: graceful,
            });
            self.stopping.insert(session_id.clone(), handle.into());
        } else if !self.stopping.contains_key(session_id) {
            return RuntimeStopOutcome::NotRunning {
                session_id: session_id.clone(),
            };
        }
        self.pending.retain(|(id, _), _| id != session_id);

        let generation = self.stopping[session_id].generation;
        let first_wait = graceful.saturating_add(FORCED_STOP_TIMEOUT);
        let first_wait = match deadline {
            Some(deadline) => first_wait.min(deadline.saturating_duration_since(Instant::now())),
            None => first_wait,
        };
        let mut report = self
            .stopping
            .get_mut(session_id)
            .expect("reserved above")
            .worker
            .wait(first_wait);
        if report.is_none() {
            let kill_wait = match deadline {
                Some(deadline) => deadline.saturating_duration_since(Instant::now()),
                None => FORCED_STOP_TIMEOUT,
            };
            let handle = self.stopping.get_mut(session_id).expect("reserved above");
            let _ = handle.control_tx.send(ProcessControl::Kill);
            report = handle.worker.wait(kill_wait);
        }
        if let Some(report) = report {
            // The child is reaped; I/O may still be delivering to a full queue.
            let drain_deadline = match deadline {
                Some(deadline) => deadline.min(Instant::now() + FORCED_STOP_TIMEOUT),
                None => Instant::now() + FORCED_STOP_TIMEOUT,
            };
            self.stopping[session_id]
                .worker
                .wait_io_finished(drain_deadline);
            let missed_deadline = deadline.is_some_and(|d| Instant::now() >= d);
            if self.stopping[session_id].worker.io_finished() {
                let mut handle = self.stopping.remove(session_id).expect("reserved above");
                handle.worker.join();
                if missed_deadline {
                    let event = RuntimeEvent {
                        observation: handle
                            .events
                            .producer
                            .observe(ObservationOrigin::Supervisor),
                        session_id: session_id.clone(),
                        generation: handle.generation,
                        kind: RuntimeEventKind::Exited {
                            code: report.code(),
                        },
                    };
                    event.observation.trace(
                        self.event_tx.logger.as_ref(),
                        &event.session_id.0,
                        event.generation,
                        "created",
                        "received",
                        ("unknown", "unknown"),
                    );
                    self.completions
                        .entry(session_id.clone())
                        .or_default()
                        .push(event);
                }
            } else if missed_deadline {
                self.stopping
                    .get_mut(session_id)
                    .expect("reserved above")
                    .deliver_exit = true;
            }
            match report {
                ExitReport::Exited { code } => RuntimeStopOutcome::Stopped {
                    session_id: session_id.clone(),
                    generation,
                    code,
                },
                ExitReport::Killed { code } => RuntimeStopOutcome::Forced {
                    session_id: session_id.clone(),
                    generation,
                    code,
                },
            }
        } else {
            // The background owner continues kill/reap attempts; keep
            // `deliver_exit = true` so the eventual reap unblocks upstream
            // `Draining` ownership once the child exits.
            self.stopping
                .get_mut(session_id)
                .expect("reserved above")
                .deliver_exit = true;
            RuntimeStopOutcome::TimedOut {
                session_id: session_id.clone(),
                generation,
            }
        }
    }
}
