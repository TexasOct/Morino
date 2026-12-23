//! Exact-generation protection and physical drain proof for queue responses.
//!
//! A transport receipt establishes acceptance, not delivery or semantic command
//! completion. Optional custody protects responses across stop/replacement until
//! the consumer has routed them or established a physical join/drain barrier.
//! Absence supplies no proof: it can never mean "drained". Host-managed FIFO
//! transactions additionally require an owned dispatch hold, acquired before
//! runtime send can poll pending turn completion and retained through recovery.

use octarium_domain::SessionId;

use crate::{AgentCommandError, Generation, Receipt, SessionIntent};

pub(crate) mod dispatch;
pub(crate) mod gate;
pub mod inputs;
use dispatch::QueueDispatchHold;
use gate::QueueDispatchGate;

/// Whether automatic queue dispatch is outside host control, or must be held
/// during a destructive queue transaction. Response custody alone is not a hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueDispatchPolicy {
    Remote,
    HostManaged,
}

pub trait QueueCustody: Send {
    /// Existing remote queues retain their native transaction semantics. A host
    /// FIFO must opt in and implement `hold_dispatch`; never infer this from
    /// response custody or agent identity.
    fn dispatch_policy(
        &mut self,
        _session: &SessionId,
        _generation: Generation,
    ) -> QueueDispatchPolicy {
        QueueDispatchPolicy::Remote
    }

    /// Acquire under the runtime lock, before any send/poll may auto-dispatch.
    /// None is refusal, not an empty or successfully released hold.
    fn hold_dispatch(
        &mut self,
        _session: &SessionId,
        _generation: Generation,
    ) -> Option<QueueDispatchHold> {
        None
    }

    /// An owned readiness gate for a host-managed queue. Missing is unknown,
    /// never permission to automatically dispatch. Native remote queues omit it.
    fn dispatch_gate(
        &mut self,
        _session: &SessionId,
        _generation: Generation,
    ) -> Option<QueueDispatchGate> {
        None
    }

    /// Rebuild one known-unsent occurrence with its original provenance while
    /// dispatch is held. Host-managed adapters must validate the original receipt;
    /// remote queues continue through their ordinary prompt send path.
    fn replay(
        &mut self,
        _session: &SessionId,
        _generation: Generation,
        _original: &Receipt,
        _intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        Err(AgentCommandError::InvalidCommand)
    }

    /// Reserve one owner's custody for this exact session and generation before
    /// sending. Success protects its responses through stop and replacement;
    /// it does not prove delivery. Each successful reservation needs one release.
    /// `false` means no custody was acquired; never send on that authority.
    fn reserve(&mut self, session: &SessionId, generation: Generation) -> bool;

    /// Whether the reserved generation's producers have physically joined and
    /// their response output has drained through the host's poll boundary.
    /// Unknown/unreserved generations and missing proof return `false`.
    /// This query does not advance the boundary or settle semantic outcomes;
    /// consumers must also account for all extracted batches and pending work.
    /// A mutable receiver allows wrappers to reach the same optional host port.
    fn drained(&mut self, session: &SessionId, generation: Generation) -> bool;

    /// Release one reservation for this exact generation, including after the
    /// current execution claim has gone. Releasing is not drain proof.
    fn release(&mut self, session: &SessionId, generation: Generation);
}
