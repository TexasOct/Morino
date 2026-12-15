use std::collections::{HashMap, VecDeque};

use octarium_api::{BackendError, identity::RequestId};

use crate::domain::SessionId;

/// Queue-control admissions and recovery publication state. Terminal request
/// order is kept here so queue completion can be observed without touching
/// retained outcomes.
pub(in crate::backend) struct QueueState {
    pub(in crate::backend) queue_controls:
        HashMap<SessionId, crate::backend::queue::PendingQueueControl>,
    pub(in crate::backend) queue_admissions: VecDeque<crate::backend::queue::PendingQueueAdmission>,
    pub(in crate::backend) queue_reconciliation: crate::backend::queue::ReconciliationLedger,
    pub(in crate::backend) queue_recovery_publication_error: Option<BackendError>,
    pub(in crate::backend) queue_terminal_order: VecDeque<RequestId>,
}
