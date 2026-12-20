use std::collections::HashMap;

use crate::domain::SessionId;

/// Deferred history reads and the sessions currently refreshing or recovering
/// history from a runtime.
pub(in crate::backend) struct HistoryState {
    pub(in crate::backend) pages: crate::backend::history::pages::PageReaders,
    pub(in crate::backend) durable_history: octarium_store::persistence::DurableHistoryStore,
    pub(in crate::backend) durable_writer:
        crate::backend::history::durable_writer::DurableHistoryWriter,
    pub(in crate::backend) durable_fingerprints:
        HashMap<SessionId, crate::backend::history::durable_writer::DurableHistoryFingerprint>,
    pub(in crate::backend) live_coalescer:
        crate::backend::history::coalescer::LiveStreamCoalescer,
    pub(in crate::backend) history_refresh: std::collections::HashSet<SessionId>,
    pub(in crate::backend) history_recovery: std::collections::HashSet<SessionId>,
    /// Sessions whose retained history came from cold cache hydration and must
    /// reconcile from `HistoryAnchor::Head` on the next authoritative read.
    pub(in crate::backend) history_needs_full_reconciliation: std::collections::HashSet<SessionId>,
    pub(in crate::backend) deferred_history_reads:
        HashMap<SessionId, crate::backend::history::DeferredHistoryRead>,
    /// Exact per-request source identity of accepted history commands.
    pub(in crate::backend) accepted_history_reads:
        HashMap<SessionId, HashMap<String, crate::backend::history::HistoryReadSource>>,
    /// Rotating offset into the exact pending reads for bounded pressure probes.
    pub(in crate::backend) history_probe_offset: usize,
    /// Metadata for the single blocked FIFO head. The original event and all
    /// suffix events remain owned by the runtime service queue.
    pub(in crate::backend) preview_pressure: Option<crate::backend::preview::PreviewPressure>,
    /// Receipt scope of the one runtime poll batch this worker received. It
    /// fences queued preview growth to the source that produced its batch.
    pub(in crate::backend) preview_receipt_scopes:
        HashMap<SessionId, crate::backend::preview::PreviewReceiptScope>,
}
