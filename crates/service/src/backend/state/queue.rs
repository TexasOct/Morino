use std::collections::{HashMap, VecDeque};

use octarium_api::{BackendError, identity::RequestId};
use octarium_domain::SessionId;

use crate::backend::queue::{PendingQueueAdmission, PendingQueueControl, ReconciliationLedger};

/// Queue-control admissions and recovery publication state. Terminal request
/// order is kept here so queue completion can be observed without touching
/// retained outcomes.
pub(in crate::backend) struct QueueState {
    pub(in crate::backend) queue_controls: HashMap<SessionId, PendingQueueControl>,
    pub(in crate::backend) queue_admissions: VecDeque<PendingQueueAdmission>,
    pub(in crate::backend) queue_reconciliation: ReconciliationLedger,
    pub(in crate::backend) queue_recovery_publication_error: Option<BackendError>,
    pub(in crate::backend) queue_terminal_order: VecDeque<RequestId>,
}
