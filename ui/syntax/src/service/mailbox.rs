//! The one mailbox a service handle and its worker share: the accepted catalog,
//! resource receipts, observable diagnostics and a bootstrap failure.
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::atomic::{AtomicBool, Ordering},
};

use super::{
    acceptance::ParseFailure,
    admission::SyntaxAdmissionError,
    catalog::{CatalogRead, CatalogSnapshot},
};
use crate::registry::ResourceStatus;

/// Unclaimed resource receipts: admission is refused past this instead of
/// evicting a receipt.
const RECEIPT_LIMIT: usize = 8;
/// Observable diagnostics kept; older ones are counted in `dropped_diagnostics`.
const DIAGNOSTIC_LIMIT: usize = 8;

/// One typed resource action. `Completed` carries the accepted status after the
/// action (including candidate diagnostics); `Rejected` means the worker could
/// not run the action at all; `Unknown` means the worker stopped before
/// reporting — the mutation may or may not have happened and must not be
/// replayed automatically.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceOutcome {
    Completed {
        request: u64,
        status: ResourceStatus,
    },
    Rejected {
        request: u64,
        error: String,
    },
    Unknown {
        request: u64,
    },
}

impl ResourceOutcome {
    pub fn request(&self) -> u64 {
        match self {
            Self::Completed { request, .. }
            | Self::Rejected { request, .. }
            | Self::Unknown { request } => *request,
        }
    }
}

/// Observable worker/consumer diagnostics. Parse failures keep their exact
/// acceptance context; admission failures name the binding (0 when no binding
/// was admitted) and the reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyntaxDiagnostic {
    Parse(ParseFailure),
    Admission { binding: u64, error: String },
}

#[derive(Default)]
pub(super) struct Mailbox {
    catalog: Option<CatalogSnapshot>,
    receipts: BTreeMap<u64, ResourceOutcome>,
    /// Admitted resource requests whose terminal receipt has not arrived.
    pending: BTreeSet<u64>,
    /// Admitted actions whose terminal receipt is still unclaimed; stays within
    /// `RECEIPT_LIMIT` because reservation and rollback share this guard.
    unclaimed: usize,
    diagnostics: VecDeque<SyntaxDiagnostic>,
    dropped_diagnostics: u64,
    bootstrap: Option<String>,
}

impl Mailbox {
    /// The accepted catalog, or why it cannot be read right now. A busy (or
    /// momentarily poisoned) mailbox is never evidence that no catalog exists:
    /// the caller keeps the read retryable there.
    pub(super) fn catalog_read(&self, alive: bool) -> CatalogRead {
        match &self.catalog {
            // A published catalog stays usable even after the worker stops.
            Some(catalog) => CatalogRead::Ready(catalog.clone()),
            // Only a dead worker that never published anything is terminal here.
            None if self.bootstrap.is_some() || !alive => CatalogRead::Unavailable,
            None => CatalogRead::Pending,
        }
    }

    /// Pops one observable diagnostic, oldest first.
    pub(super) fn pop_diagnostic(&mut self) -> Option<SyntaxDiagnostic> {
        self.diagnostics.pop_front()
    }

    pub(super) fn bootstrap_error(&self) -> Option<String> {
        self.bootstrap.clone()
    }

    /// Takes the terminal receipt of exactly `request`. `None` while the action
    /// is still pending. The alive check, the pending→`Unknown` conversion and
    /// the take happen under one mailbox guard, so an admission rollback cannot
    /// leave an orphan receipt. A receipt is delivered at most once; after an
    /// abnormal worker exit an unresolved request becomes `Unknown` (never a
    /// fabricated success, never an automatic replay).
    pub(super) fn claim(&mut self, request: u64, alive: &AtomicBool) -> Option<ResourceOutcome> {
        if self.pending.contains(&request) {
            if alive.load(Ordering::Acquire) {
                return None;
            }
            self.pending.remove(&request);
            self.receipts
                .insert(request, ResourceOutcome::Unknown { request });
        }
        let outcome = self.receipts.remove(&request)?;
        self.unclaimed = self.unclaimed.saturating_sub(1);
        Some(outcome)
    }

    /// Reserves one receipt slot for a resource action whose request ID is
    /// allocated by `next`; the ID is only taken when capacity exists.
    pub(super) fn reserve_receipt(
        &mut self,
        next: impl FnOnce() -> u64,
    ) -> Result<u64, SyntaxAdmissionError> {
        if self.unclaimed >= RECEIPT_LIMIT {
            return Err(SyntaxAdmissionError::ReceiptsExhausted {
                limit: RECEIPT_LIMIT,
            });
        }
        let request = next();
        self.pending.insert(request);
        self.unclaimed += 1;
        Ok(request)
    }

    /// Removes exactly this reservation after a refused send; never touches a
    /// published result.
    pub(super) fn rollback_receipt(&mut self, request: u64) {
        self.pending.remove(&request);
        self.unclaimed -= 1;
    }

    /// Publishes the terminal receipt of `outcome`; capacity was reserved at
    /// admission, so this never evicts.
    pub(super) fn complete(&mut self, outcome: ResourceOutcome) {
        let request = outcome.request();
        self.pending.remove(&request);
        self.receipts.insert(request, outcome);
    }

    /// Publishes a rejection for a resource action the worker could not run.
    pub(super) fn reject(&mut self, request: u64, error: impl Into<String>) {
        self.pending.remove(&request);
        self.receipts.insert(
            request,
            ResourceOutcome::Rejected {
                request,
                error: error.into(),
            },
        );
    }

    pub(super) fn publish_catalog(&mut self, catalog: CatalogSnapshot) {
        self.catalog = Some(catalog);
    }

    pub(super) fn set_bootstrap(&mut self, error: String) {
        self.bootstrap = Some(error);
    }

    pub(super) fn push_diagnostic(&mut self, diagnostic: SyntaxDiagnostic) {
        self.diagnostics.push_back(diagnostic);
        while self.diagnostics.len() > DIAGNOSTIC_LIMIT {
            self.diagnostics.pop_front();
            self.dropped_diagnostics += 1;
        }
    }
}
