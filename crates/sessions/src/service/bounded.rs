//! Opt-in bounded poll ownership: configuration, readiness and worker turn.

use std::{num::NonZeroUsize, sync::atomic::Ordering};

use octarium_api::{BackendError, ErrorCode};

use super::{AgentRuntimeHost, RuntimeService, poll::PollOutcome, producer_lock_error};

/// Copyable limits selected when a mode is enabled and captured by the poll job.
///
/// Both limited modes share readiness, failure and maintenance behavior; only
/// the worker port and the per-turn budgets differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PollLimits {
    /// Count-only bounded port with one envelope ceiling.
    Bounded { capacity: usize },
    /// Accounted port with record and producer-charged source-byte ceilings.
    Accounted {
        capacity: usize,
        max_records: usize,
        max_source_bytes: usize,
    },
}

impl PollLimits {
    #[cfg(test)]
    pub(super) fn capacity(self) -> usize {
        match self {
            Self::Bounded { capacity } | Self::Accounted { capacity, .. } => capacity,
        }
    }
}

/// Private opt-in state. `unresolved` means the source may have changed since
/// the last exactly-drained bounded poll. A bounded job takes (clears) the
/// reason when it reserves ownership; readiness marked while that job is in
/// flight therefore survives its claim, which only ORs a non-drained result.
pub(super) struct BoundedPollState {
    pub(super) limits: PollLimits,
    pub(super) unresolved: bool,
    pub(super) failure: Option<BoundedPollFailure>,
}

/// Typed refusal for an enabled bounded poll that cannot deliver a clean batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoundedPollFailure {
    Unsupported,
    InvalidMultiplier {
        multiplier: usize,
        capacity: usize,
    },
    RuntimePoisoned,
    Overproduced {
        reserved: usize,
        actual: usize,
    },
    /// The accounted port reported more examined source records than its quota.
    OverexaminedRecords {
        limit: usize,
        actual: usize,
    },
    /// The accounted port reported more producer-charged source bytes than the
    /// configured per-turn budget.
    OverexaminedSourceBytes {
        limit: usize,
        actual: usize,
    },
    /// The accounted port returned a batch that violates its own contract: the
    /// batch is marked as a composed-child violation, it charges source bytes
    /// without examining a record, or its refusal witness is invalid for the
    /// allowances and examined totals.
    AccountedContractViolation,
    /// A valid batch refused a whole source head whose producer charge exceeds
    /// the configured per-turn byte ceiling. No future turn under these limits
    /// can admit that head, even after the accepted prefix drains, so polling
    /// stays paused until explicit reconfiguration. If the same head stays
    /// queued, a new ceiling must admit its charge to make progress.
    AccountedOversizedHead {
        limit: usize,
        required_source_bytes: usize,
    },
}

impl<A: AgentRuntimeHost + 'static> RuntimeService<A> {
    /// Shared refusal checks for every opt-in poll mode. Read-only: a refusal
    /// leaves the current mode, limits and failure unchanged.
    fn check_poll_configuration(&self) -> Result<(), BackendError> {
        if self.retiring {
            return Err(BackendError::new(
                ErrorCode::Stopping,
                "service is retiring",
            ));
        }
        if self.poll_in_flight
            || !self.poll_batch.is_empty()
            || !self.events.is_empty()
            || self.poll_maintenance.is_some()
        {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "poll ownership is either in flight or retained",
            ));
        }
        if self.runtime.is_poisoned() || self.event_wake_exhausted.load(Ordering::SeqCst) {
            return Err(BackendError::new(
                ErrorCode::WorkerFailed,
                "runtime or wake accounting is failed",
            ));
        }
        let producers = self.producers.try_lock().map_err(producer_lock_error)?;
        if producers.broken {
            return Err(BackendError::new(
                ErrorCode::WorkerFailed,
                "producer accounting is broken",
            ));
        }
        if !producers.running.is_empty() || !producers.unclaimed.is_empty() {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "producer accounting is not settled",
            ));
        }
        Ok(())
    }

    /// Opts this service into count-only bounded poll ownership.
    ///
    /// Refusals leave every field, including the current mode, unchanged. A
    /// successful call configures one envelope ceiling and resolves on the next
    /// poll; it does not touch the runtime.
    pub fn enable_bounded_poll(&mut self, max_envelopes: NonZeroUsize) -> Result<(), BackendError> {
        self.check_poll_configuration()?;
        self.bounded_poll = Some(BoundedPollState {
            limits: PollLimits::Bounded {
                capacity: max_envelopes.get(),
            },
            unresolved: true,
            failure: None,
        });
        Ok(())
    }

    /// Opts this service into accounted poll ownership.
    ///
    /// Each worker turn forwards `(min(max_records, max_envelopes /
    /// max_envelopes_per_record), max_source_bytes)` to the accounted port once
    /// and validates the reported totals before accepting the batch. The byte
    /// budget is a per-turn allowance, so it must admit the legal record sizes
    /// of the source: an allowance that refuses a retained head yields an empty
    /// `drained: false` result, which keeps the source unresolved for the next
    /// turn exactly like a count-limited empty result.
    ///
    /// The batch's `refused_head_source_bytes` witness distinguishes a
    /// residual-only refusal from a ceiling that can never admit the queued
    /// head. A valid witness no larger than `max_source_bytes` resumes through
    /// the ordinary unresolved/maintenance path. A valid witness larger than
    /// the configured per-turn ceiling reports
    /// [`BoundedPollFailure::AccountedOversizedHead`] and pauses polling until
    /// explicit reconfiguration after retained output and maintenance have
    /// settled. Reconfiguring with an insufficient ceiling can pause the next
    /// turn again. Wake-ups, claim turns and maintenance never raise the
    /// ceiling, discard the accepted prefix, or fall back to another port.
    ///
    /// Refusals leave every field, including the current mode, unchanged. A
    /// successful call only configures limits for the next poll; it does not
    /// touch the runtime, and nothing is enabled by default.
    pub fn enable_accounted_poll(
        &mut self,
        max_envelopes: NonZeroUsize,
        max_records: NonZeroUsize,
        max_source_bytes: NonZeroUsize,
    ) -> Result<(), BackendError> {
        self.check_poll_configuration()?;
        self.bounded_poll = Some(BoundedPollState {
            limits: PollLimits::Accounted {
                capacity: max_envelopes.get(),
                max_records: max_records.get(),
                max_source_bytes: max_source_bytes.get(),
            },
            unresolved: true,
            failure: None,
        });
        Ok(())
    }

    /// The latest typed refusal for either configured limited poll mode, if
    /// polling failed.
    pub fn bounded_poll_failure(&self) -> Option<&BoundedPollFailure> {
        self.bounded_poll
            .as_ref()
            .and_then(|state| state.failure.as_ref())
    }

    /// Marks the source as changed without clearing an epoch or a failure.
    pub(super) fn mark_bounded_poll_ready(&mut self) {
        if let Some(state) = self.bounded_poll.as_mut() {
            state.unresolved = true;
        }
    }

    /// Whether an enabled bounded poll has a source reason to run.
    pub(super) fn bounded_poll_ready(&self) -> bool {
        self.bounded_poll.as_ref().is_some_and(|state| {
            state.failure.is_none()
                && (self.runtime_cleanup_pending()
                    || state.unresolved
                    || self.event_wake_epoch.load(Ordering::SeqCst) != self.drained_event_epoch
                    || !self.queue_physical.is_empty()
                    || self
                        .sessions
                        .values()
                        .any(|session| !session.host.pending.is_empty()))
        })
    }

    /// Whether this service still owes bounded output or a maintenance turn.
    ///
    /// Kept separate from readiness: a failure holds the gate open for explicit
    /// re-enable but never authorizes another poll.
    pub(super) fn bounded_drain_gate(&self) -> bool {
        self.bounded_poll.as_ref().is_some_and(|state| {
            state.unresolved
                || state.failure.is_some()
                || self.poll_maintenance.is_some()
                || self.event_wake_epoch.load(Ordering::SeqCst) != self.drained_event_epoch
        })
    }
}

/// One worker-side limited poll turn, dispatched strictly by the mode captured
/// at `request_poll`. A missing port is a typed refusal, never a fallback.
/// Malformed totals are classified here; the adapter batch is never truncated.
pub(super) fn run_bounded_poll<A: AgentRuntimeHost>(
    runtime: &mut A,
    limits: PollLimits,
) -> PollOutcome {
    match limits {
        PollLimits::Bounded { capacity } => run_count_bounded_poll(runtime, capacity),
        PollLimits::Accounted {
            capacity,
            max_records,
            max_source_bytes,
        } => run_accounted_poll(runtime, capacity, max_records, max_source_bytes),
    }
}

fn run_count_bounded_poll<A: AgentRuntimeHost>(runtime: &mut A, capacity: usize) -> PollOutcome {
    let Some(bounded) = runtime.bounded_poll() else {
        return PollOutcome::Blocked(BoundedPollFailure::Unsupported);
    };
    let multiplier = bounded.max_envelopes_per_record();
    if multiplier == 0 || multiplier > capacity {
        return PollOutcome::Blocked(BoundedPollFailure::InvalidMultiplier {
            multiplier,
            capacity,
        });
    }
    let quota = capacity / multiplier;
    let reserved = quota * multiplier;
    let batch = bounded.poll_with_status(quota);
    let actual = batch.envelopes.len();
    let failure =
        (actual > reserved).then_some(BoundedPollFailure::Overproduced { reserved, actual });
    PollOutcome::Bounded {
        envelopes: batch.envelopes,
        drained: batch.drained,
        failure,
    }
}

fn run_accounted_poll<A: AgentRuntimeHost>(
    runtime: &mut A,
    capacity: usize,
    max_records: usize,
    max_source_bytes: usize,
) -> PollOutcome {
    let Some(accounted) = runtime.accounted_poll() else {
        return PollOutcome::Blocked(BoundedPollFailure::Unsupported);
    };
    let multiplier = accounted.max_envelopes_per_record();
    if multiplier == 0 || multiplier > capacity {
        return PollOutcome::Blocked(BoundedPollFailure::InvalidMultiplier {
            multiplier,
            capacity,
        });
    }
    // A record quota never exceeds what the envelope ceiling can reserve.
    let quota = max_records.min(capacity / multiplier);
    let batch = accounted.poll_accounted(quota, max_source_bytes);
    let structural_failure = if batch.contract_violation {
        Some(BoundedPollFailure::AccountedContractViolation)
    } else if batch.examined_records > quota {
        Some(BoundedPollFailure::OverexaminedRecords {
            limit: quota,
            actual: batch.examined_records,
        })
    } else if batch.examined_source_bytes > max_source_bytes {
        Some(BoundedPollFailure::OverexaminedSourceBytes {
            limit: max_source_bytes,
            actual: batch.examined_source_bytes,
        })
    } else if batch.examined_records == 0 && batch.examined_source_bytes > 0 {
        Some(BoundedPollFailure::AccountedContractViolation)
    } else {
        // Records were validated against the quota, so `examined_records *
        // multiplier` fits within `capacity` and cannot overflow here.
        let reserved = batch.examined_records * multiplier;
        let actual = batch.envelopes.len();
        if actual > reserved {
            Some(BoundedPollFailure::Overproduced { reserved, actual })
        } else if !batch.respects_limits(quota, max_source_bytes, multiplier) {
            Some(BoundedPollFailure::AccountedContractViolation)
        } else {
            None
        }
    };
    debug_assert_eq!(
        structural_failure.is_none(),
        batch.respects_limits(quota, max_source_bytes, multiplier),
        "service classification must agree with the accounted batch contract",
    );
    // A valid witness proves only that this turn's residual was too small.
    // When the whole charge exceeds the configured ceiling no future turn can
    // admit it, so the service refuses to schedule again until reconfiguration.
    let failure = structural_failure.or_else(|| {
        batch
            .refused_head_source_bytes
            .filter(|charge| *charge > max_source_bytes)
            .map(
                |required_source_bytes| BoundedPollFailure::AccountedOversizedHead {
                    limit: max_source_bytes,
                    required_source_bytes,
                },
            )
    });
    PollOutcome::Bounded {
        envelopes: batch.envelopes,
        drained: batch.drained,
        failure,
    }
}
