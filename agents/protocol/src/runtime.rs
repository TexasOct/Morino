//! The live-session port.
//!
//! One host owns the sessions it started. Mutations require `&mut self`: there
//! is exactly one writer per host, and callers hold it behind a mutex or own it
//! on a worker thread.
//!
//! # Delivery obligations
//!
//! These are the behaviours the Pi adapter had to satisfy in practice. Every
//! implementation inherits them because the pump relies on them:
//!
//! 1. **Wake after enqueue.** An accepted event is drainable before the registered [`AgentWake`]
//!    runs, and the wake runs for every accepted event, including any terminal event that is
//!    enqueued. A coalesced signal is fine; losing the last one is not.
//! 2. **No interval.** Peers never learn about an event by waiting out a timer. An empty
//!    [`AgentRuntimeHost::poll`] means "nothing was pending", never "ask again later".
//! 3. **`poll` drains, it never waits.** It must not block on the agent.
//! 4. **`stop` is bounded and blocking.** It runs off the UI thread and reports the physical stop
//!    attempt. Terminal event delivery can remain pending until a subsequent drain; callers must
//!    retain exact-generation custody. Explicit successful stop may suppress an Exited event;
//!    physical outcomes do not replace queue drain barriers.
//! 5. **Reaping releases producers.** Output that can no longer be delivered is abandoned rather
//!    than blocking a reader thread forever.
//!
//! This revision models the long-lived sessions exercised by the current
//! implementation. A different process lifetime requires its own explicit
//! contract; it is not inferred from another tool's transport format.

use std::{sync::Arc, time::Duration};

use octarium_domain::SessionId;
use octarium_logging::{LogContext, Logger};

use crate::{
    AgentEnvelope, AgentLaunchRequest, AgentStartError, AgentStopOutcome, Generation, Receipt,
    SessionIntent, custody::QueueCustody, error::AgentCommandError, subagents::SubagentObserver,
};

/// Non-blocking wake attached to the event sink.
///
/// Implementations must return promptly and must not call into the UI directly.
pub type AgentWake = Arc<dyn Fn() + Send + Sync>;

/// Non-mutating context for a connection prepared outside the host lock.
/// Preparation must not install session state; the host installs it later.
#[derive(Clone, Default)]
pub struct StartPreparation {
    pub permission_consumer: octarium_domain::session::permission::PermissionConsumer,
    pub event_ready_wake: Option<AgentWake>,
    pub logger: Option<Logger>,
    pub identity: Option<LogContext>,
}

/// A connection prepared without the owning host lock, awaiting installation.
pub struct PreparedStart {
    key: crate::AgentKey,
    session: SessionId,
    payload: Box<dyn std::any::Any + Send>,
}

impl PreparedStart {
    pub fn new(
        key: crate::AgentKey,
        session: SessionId,
        payload: Box<dyn std::any::Any + Send>,
    ) -> Self {
        Self {
            key,
            session,
            payload,
        }
    }

    pub fn key(&self) -> &crate::AgentKey {
        &self.key
    }

    pub fn session(&self) -> &SessionId {
        &self.session
    }

    pub fn into_payload(self) -> Box<dyn std::any::Any + Send> {
        self.payload
    }
}

/// Lifecycle of one session inside a host.
///
/// Deliberately narrower than the product's `RuntimeState`: crash/retry/idle are
/// projected from [`crate::AgentEvent`]s, not from this status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentStatus {
    NotRunning,
    Running { generation: Generation },
    Stopping { generation: Generation },
}

impl AgentStatus {
    pub fn generation(&self) -> Option<Generation> {
        match self {
            Self::NotRunning => None,
            Self::Running { generation } | Self::Stopping { generation } => Some(*generation),
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }
}

/// Successful startup confirms native identity before any prompt is admitted.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentStartResult {
    pub generation: Generation,
    pub native: crate::NativeSessionIdentity,
    pub negotiated_recovery: Option<crate::SessionRecoverySupport>,
}

impl AgentStartResult {
    pub fn new(generation: Generation, native: crate::NativeSessionIdentity) -> Self {
        Self {
            generation,
            native,
            negotiated_recovery: None,
        }
    }

    pub fn with_negotiated_recovery(mut self, support: crate::SessionRecoverySupport) -> Self {
        self.negotiated_recovery = Some(support);
        self
    }
}

/// Opt-in partial drain bounded by source records examined, not by output size.
///
/// [`Self::max_envelopes_per_record`] is the conservative number of envelopes
/// the implementation's normalization can emit for one examined source record
/// (Pi declares 2 because one tool record also emits its presentation/output
/// annotation). Callers reserve
/// `max_records.saturating_mul(max_envelopes_per_record())` envelope slots
/// before accepting a batch. An odd spare envelope slot cannot admit another
/// source record safely; the implementation must not split an event pair to
/// fill it.
///
/// Every examined source record consumes one unit of `max_records`, including
/// stale or rejected records, and each deferred completion is itself a record.
/// A returned batch therefore contains at most
/// `max_records.saturating_mul(max_envelopes_per_record())` envelopes. The
/// implementation may not overread, run a hidden unbounded drain, retain an
/// internal remainder or truncate a normalized group.
///
/// `poll(0)` is a strict no-op: it returns empty before any reaping,
/// correlation or normalization mutation. A call with a positive quota may
/// still return empty, for example when it only examined stale records while
/// valid records remain queued. Such a partial or stale-only batch is not the
/// ordinary [`AgentRuntimeHost::poll`] emptiness guarantee and proves neither
/// exhaustion nor queue custody. Consumers must retain readiness and actively
/// continue the bounded drain without waiting for another wake.
///
/// Availability and `max_envelopes_per_record` stay stable throughout the
/// exclusive borrow returned by [`AgentRuntimeHost::bounded_poll`], including
/// repeated polls and runtime liveness changes caused by those polls. Wrappers
/// may rely on that stability while forwarding. After other host operations,
/// callers reacquire the port and its multiplier; neither may be cached across
/// lifecycle mutations such as a multiplexer creating another child host.
///
/// This is an opt-in partial-drain contract. The required ordinary
/// [`AgentRuntimeHost::poll`] keeps its full-drain contract. This port does not
/// itself reserve queue space or provide backpressure, producer progress
/// control or durable custody.
pub trait BoundedPoll {
    /// Conservative envelope count one examined source record can produce.
    fn max_envelopes_per_record(&self) -> usize;

    /// Examine at most `max_records` source records and return their normalized
    /// envelopes. See the trait contract for the zero, emptiness and quota
    /// rules.
    fn poll(&mut self, max_records: usize) -> Vec<AgentEnvelope>;

    /// Examine at most `max_records` source records and report whether this
    /// call actually observed the port's current source queues empty and its
    /// retained completion output drained.
    ///
    /// The default is conservative: it reports [`BoundedPollBatch::drained`]
    /// as `false` even for an empty batch, because [`Self::poll`] carries no
    /// exhaustion evidence. `drained` is a point-in-time observation, not a
    /// physical producer join, perpetual quiescence, source commit or consumer
    /// custody drain. A future enqueue or wake still needs consumer epoch
    /// fencing. `poll_with_status(0)` is a strict no-op returning the default
    /// batch.
    fn poll_with_status(&mut self, max_records: usize) -> BoundedPollBatch {
        if max_records == 0 {
            return BoundedPollBatch::default();
        }
        BoundedPollBatch {
            envelopes: self.poll(max_records),
            drained: false,
        }
    }
}

/// Result of one bounded drain with conservative exhaustion evidence.
///
/// [`Self::drained`] is true only when this call observed the port's current
/// source queues empty and any retained completion output drained. It never
/// implies producer join or custody.
#[derive(Debug, Default)]
pub struct BoundedPollBatch {
    pub envelopes: Vec<AgentEnvelope>,
    pub drained: bool,
}

/// Opt-in partial drain bounded by source records examined and source bytes
/// admitted.
///
/// This port is independent of [`BoundedPoll`]: a capability returned by
/// [`AgentRuntimeHost::accounted_poll`] describes exactly this polling contract,
/// and neither port implies the other.
///
/// [`Self::max_envelopes_per_record`] carries the same conservative meaning as
/// [`BoundedPoll::max_envelopes_per_record`], and a whole source normalization
/// fanout is returned in one batch: an odd spare envelope slot cannot admit
/// another source record or split a pair. Callers reserve
/// `max_records.saturating_mul(max_envelopes_per_record())` envelope slots.
///
/// Every removed source record consumes one `max_records` unit and the original
/// admission bytes its producer measured against `max_source_bytes`, before any
/// stale or generation filtering. Locally synthesized completion diagnostics
/// charge the retained string bytes they carry. The charge bounds admitted
/// source bytes and says nothing about decoded heap size.
///
/// Either zero allowance is a strict no-op: the call returns the default batch
/// before reaping, correlation, normalization or any other mutation. A byte
/// refusal preserves the head and its charge for a later call, so the refusal
/// cannot establish exhaustion; an allowance smaller than the maximum record may
/// likewise leave a head pending. Reaching an exact quota before observing
/// empty also cannot establish exhaustion.
///
/// `drained` is a point-in-time observation that this call saw the current
/// source queues empty and retained completion output drained. It is separate
/// from the actual producer join and downstream custody, which it never proves.
///
/// A byte comparison that leaves a whole source head queued may report that
/// head's producer charge in [`AccountedPollBatch::refused_head_source_bytes`].
/// The witness is optional and local to the turn: it is neither a deficit nor
/// proof that no head remains pending, and it never establishes exhaustion.
///
/// Availability and `max_envelopes_per_record` stay stable throughout the
/// exclusive borrow returned by [`AgentRuntimeHost::accounted_poll`], including
/// repeated polls and runtime liveness changes caused by those polls. Wrappers
/// may rely on that stability while forwarding. After other host operations,
/// callers reacquire the port and its multiplier; neither may be cached across
/// lifecycle mutations such as a multiplexer creating another child host.
pub trait AccountedPoll {
    /// Conservative envelope count one examined source record can produce.
    fn max_envelopes_per_record(&self) -> usize;

    /// Examine at most `max_records` source records and at most
    /// `max_source_bytes` producer-charged source bytes. See the trait contract
    /// for the zero, refusal and exhaustion rules.
    fn poll_accounted(&mut self, max_records: usize, max_source_bytes: usize)
    -> AccountedPollBatch;
}

/// Result of one accounted drain with exact examined totals.
///
/// The examined scalars report the records and producer-charged source bytes
/// this call removed, including stale inputs and drained completion diagnostics.
/// They are not decoded heap usage. [`Self::drained`] is true only when this call
/// observed the port's current source queues empty and any retained completion
/// output drained; it never implies producer join or custody.
///
/// [`Self::contract_violation`] is set by a composing adapter that received an
/// invalid child batch: requested bounds were exceeded, the child marked
/// itself, or aggregate usage could not be represented. Every returned envelope
/// stays in its original sequence on a marked batch. A marked batch always
/// reports `drained: false`, and its totals may be saturated.
#[derive(Debug, Default)]
pub struct AccountedPollBatch {
    pub envelopes: Vec<AgentEnvelope>,
    pub examined_records: usize,
    pub examined_source_bytes: usize,
    pub drained: bool,
    pub contract_violation: bool,
    /// The maximum full producer charge of a source queue head that this turn
    /// left queued because that whole charge did not fit the remaining
    /// per-turn source-byte allowance.
    ///
    /// Pi reports the witness of its one source. A composing port reports at
    /// most one scalar for the batches it composes: the maximum witness among
    /// valid queried children, or `None` when no valid child actually refused
    /// a head or the aggregate is marked as a contract violation. A witness is
    /// neither a deficit nor a charge this turn examined. It is not a claim
    /// about sources the port skipped, and it does not establish durability of
    /// the queued head. `None` is not proof that no head remains pending: a
    /// source may stop before a byte comparison for record, envelope or child
    /// quota reasons.
    pub refused_head_source_bytes: Option<usize>,
}

impl AccountedPollBatch {
    /// Whether this batch is a valid result for the allowances that produced
    /// it and the declared envelope fanout of the queried port.
    ///
    /// A composing adapter marks a child batch invalid rather than forwarding
    /// it as trustworthy. Callers handle zero allowances before polling, so a
    /// zero `max_envelopes_per_record` is always invalid here. A positive
    /// source-byte charge always belongs to at least one examined record, so a
    /// batch that charges bytes without reporting a record is invalid too.
    ///
    /// A refusal witness is valid only for positive input allowances and a
    /// still-undrained batch, and its charge must not fit the remaining source
    /// byte allowance after the examined bytes:
    /// `charge > max_source_bytes.saturating_sub(examined_source_bytes)`.
    /// Zero charges, charges that still fit, and a witness on a drained batch
    /// are all invalid.
    pub fn respects_limits(
        &self,
        max_records: usize,
        max_source_bytes: usize,
        max_envelopes_per_record: usize,
    ) -> bool {
        !self.contract_violation
            && max_envelopes_per_record != 0
            && self.examined_records <= max_records
            && self.examined_source_bytes <= max_source_bytes
            && (self.examined_records != 0 || self.examined_source_bytes == 0)
            && self.envelopes.len()
                <= self
                    .examined_records
                    .saturating_mul(max_envelopes_per_record)
            && self.refused_head_source_bytes.is_none_or(|charge| {
                max_records != 0
                    && max_source_bytes != 0
                    && !self.drained
                    && charge > max_source_bytes.saturating_sub(self.examined_source_bytes)
            })
    }
}

/// Ownership and transport for a set of live sessions.
pub trait AgentRuntimeHost: Send {
    /// Optional safe logger. Bounded emission only; never raw protocol bytes.
    fn set_logger(&mut self, _logger: Option<Logger>) {}

    /// Canonical logging identity applied to the matching process start.
    /// Old events keep the identity they were emitted with.
    fn bind_session_identity(&mut self, _session: &SessionId, _context: LogContext) {}

    /// Attach the wake this host must signal once an event is drainable.
    ///
    /// Signalling before the event is enqueued lets an empty `poll` swallow it;
    /// signalling only for some events starves the pump. See the module
    /// delivery obligations.
    fn set_event_ready_wake(&mut self, _wake: Option<AgentWake>) {}

    /// Explicit responding client interest. Absence must fail closed; dropping
    /// the last guard cancels old requests rather than reviving them on reconnect.
    fn set_permission_consumer(
        &mut self,
        _consumer: octarium_domain::session::permission::PermissionConsumer,
    ) {
    }

    fn status(&self, session: &SessionId) -> AgentStatus;

    /// Retained cleanup that is not represented by an attached session.
    ///
    /// This is a nonblocking, side-effect-free lifecycle observation, separate
    /// from output exhaustion and queue custody. A failed start may have created
    /// a process without returning a generation to its caller. Its owner reports
    /// true until that exact process and retained custody have been reaped.
    /// Compositions aggregate their own responsibility and forward child state.
    /// False is not proof that running sessions were explicitly stopped.
    fn has_pending_cleanup(&self) -> bool {
        false
    }

    /// True when the specified session and generation is in terminal teardown
    /// or still holds an un-polled `AgentEvent::Exited` terminal proof.
    ///
    /// Used by runtime ownership reconciliation to distinguish a draining or
    /// un-routed exit from a missing runtime or replacement generation.
    fn has_pending_exit(&self, _session: &SessionId, _generation: u64) -> bool {
        false
    }

    /// Bring a session up and return its generation. The implementation owns
    /// discovery, argv, environment, storage layout and handshake, and may block
    /// on any of them: callers run this off the UI thread.
    /// The complete captured request is authoritative. Implementations interpret
    /// their own native resume references and explicitly refuse unsupported ones.
    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError>;

    /// Optional slow half of a start for adapters whose handshake should not
    /// hold the host's writer lock. Must establish the native connection and
    /// return its opaque state without installing any session. Callers run this
    /// without the host lock and then call [`Self::install_start`].
    fn prepare_start(
        &self,
        _request: &AgentLaunchRequest,
        _preparation: StartPreparation,
    ) -> Option<Result<Box<dyn std::any::Any + Send>, AgentStartError>> {
        None
    }

    /// Install a connection produced by [`Self::prepare_start`] on this host.
    fn install_start(
        &mut self,
        _request: AgentLaunchRequest,
        _prepared: PreparedStart,
    ) -> Result<AgentStartResult, AgentStartError> {
        Err(AgentStartError::Unavailable {
            reason: "prepared start is unsupported".into(),
            hint: None,
        })
    }

    /// Deliver one intent. Returns a receipt for intents whose answer arrives
    /// asynchronously ([`crate::AgentEvent::Response`]); other intents may return
    /// a receipt that nothing correlates to.
    fn send(
        &mut self,
        session: &SessionId,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError>;
    /// Dialog replies have no ordinary asynchronous command receipt.
    fn extension_response_typed(
        &mut self,
        session: &SessionId,
        reply: crate::ExtensionReply,
    ) -> Result<(), AgentCommandError>;

    /// Blocking, bounded shutdown. Callers run this off the UI thread. The
    /// outcome describes the physical stop attempt, not delivery of an Exited
    /// envelope. Terminal I/O and exit delivery can remain pending for poll;
    /// consumers retain exact-generation custody until their lifecycle checks pass.
    fn stop(&mut self, session: &SessionId, timeout: Duration) -> AgentStopOutcome;

    /// Drain already-produced envelopes without waiting.
    ///
    /// Callers reach this method because a wake fired or a write completed, never
    /// because an interval elapsed.
    fn poll(&mut self) -> Vec<AgentEnvelope>;

    /// Optional nonblocking, bounded extraction of one already decoded history
    /// reply. Never dequeues across an earlier event of this session, alters
    /// poll exhaustion, or falls back to a general poll.
    fn take_history_response(
        &mut self,
        _session: &SessionId,
        _generation: u64,
        _request: &str,
    ) -> Option<AgentEnvelope> {
        None
    }

    /// Optional bounded neutral drain, when the implementation can honor the
    /// [`BoundedPoll`] source-record quota. `None` means unsupported; callers
    /// must not silently fall back to unbounded [`Self::poll`] while claiming
    /// bounded operation.
    fn bounded_poll(&mut self) -> Option<&mut dyn BoundedPoll> {
        None
    }

    /// Optional accounted neutral drain, when the implementation can honor the
    /// [`AccountedPoll`] source-record and source-byte quotas. Independent of
    /// [`Self::bounded_poll`]. `None` means unsupported; callers must not
    /// silently fall back to unbounded [`Self::poll`] while claiming accounted
    /// operation.
    fn accounted_poll(&mut self) -> Option<&mut dyn AccountedPoll> {
        None
    }

    /// Queue-response custody, when the agent can protect accepted responses
    /// through physical stop and prove their eventual drain. This port remains
    /// available while reservations outlive the current runtime generation.
    /// `None` supplies neither reservation authority nor drain proof; callers
    /// keep their conservative barrier.
    fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
        None
    }

    /// Subagent inspection/steering, when [`crate::Capability::SubagentControl`]
    /// is declared. `None` means the capability must not be declared.
    fn subagents(&mut self) -> Option<&mut dyn SubagentObserver> {
        None
    }
}

#[cfg(test)]
mod tests {
    //! Conservative default evidence for the optional bounded port.

    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use octarium_domain::SessionId;

    use crate::{AgentEnvelope, AgentEvent, AgentObservation, BoundedPoll};

    struct LegacyPoll {
        calls: Arc<AtomicUsize>,
        output: Vec<AgentEnvelope>,
    }

    impl BoundedPoll for LegacyPoll {
        fn max_envelopes_per_record(&self) -> usize {
            1
        }

        fn poll(&mut self, max_records: usize) -> Vec<AgentEnvelope> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.output.iter().take(max_records).cloned().collect()
        }
    }

    fn assert_legacy_default(output: Vec<AgentEnvelope>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut port = LegacyPoll {
            calls: Arc::clone(&calls),
            output,
        };

        let zero = port.poll_with_status(0);
        assert!(zero.envelopes.is_empty());
        assert!(!zero.drained);
        assert_eq!(calls.load(Ordering::SeqCst), 0, "zero is a strict no-op");

        let batch = port.poll_with_status(4);
        assert_eq!(batch.envelopes, port.output);
        assert!(
            !batch.drained,
            "the old-only implementation cannot supply exhaustion evidence"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn default_status_never_infers_drain_proof_from_output() {
        assert_legacy_default(Vec::new());
        let session = SessionId::new("legacy");
        assert_legacy_default(vec![AgentEnvelope {
            session_id: session,
            generation: 1,
            observation: AgentObservation::synthetic(),
            kind: AgentEvent::Stderr("legacy".into()),
        }]);
    }
}
