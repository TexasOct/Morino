use std::collections::{HashMap, HashSet};

use octarium_domain::SessionId;
use octarium_store::persistence::DurableHistoryStore;

use crate::backend::{
    history::{
        DeferredHistoryRead, HistoryReadSource,
        coalescer::LiveStreamCoalescer,
        durable_writer::{DurableHistoryFingerprint, DurableHistoryWriter},
        pages::PageReaders,
    },
    preview::{PreviewPressure, PreviewReceiptScope},
};

/// Deferred history reads and the sessions currently refreshing or recovering
/// history from a runtime.
pub(in crate::backend) struct HistoryState {
    pub(in crate::backend) pages: PageReaders,
    pub(in crate::backend) durable_history: DurableHistoryStore,
    pub(in crate::backend) durable_writer: DurableHistoryWriter,
    pub(in crate::backend) durable_fingerprints: HashMap<SessionId, DurableHistoryFingerprint>,
    pub(in crate::backend) live_coalescer: LiveStreamCoalescer,
    pub(in crate::backend) history_refresh: HashSet<SessionId>,
    pub(in crate::backend) history_recovery: HashSet<SessionId>,
    pub(in crate::backend) deferred_history_reads: HashMap<SessionId, DeferredHistoryRead>,
    /// Exact per-request source identity of accepted history commands.
    pub(in crate::backend) accepted_history_reads:
        HashMap<SessionId, HashMap<String, HistoryReadSource>>,
    /// Rotating offset into the exact pending reads for bounded pressure probes.
    pub(in crate::backend) history_probe_offset: usize,
    /// Metadata for the single blocked FIFO head. The original event and all
    /// suffix events remain owned by the runtime service queue.
    pub(in crate::backend) preview_pressure: Option<PreviewPressure>,
    /// Receipt scope of the one runtime poll batch this worker received. It
    /// fences queued preview growth to the source that produced its batch.
    pub(in crate::backend) preview_receipt_scopes: HashMap<SessionId, PreviewReceiptScope>,
}
