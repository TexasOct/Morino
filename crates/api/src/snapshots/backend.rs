//! Whole-backend snapshot and subscription payload.
use std::{num::NonZeroU64, sync::Arc};

use serde::{Deserialize, Serialize};

use super::{registry::RegistrySnapshot, session::SessionSnapshot};
use crate::{
    commands::QueueRecoverySnapshot,
    error::BackendError,
    events::{BackendEvent, Subscription},
    identity::{EventCursor, RuntimeLease, ServiceId},
    terminal_agents::TerminalAgentStates,
};

#[derive(Clone, Debug)]
pub struct BackendSnapshot {
    pub terminal_agents: TerminalAgentStates,
    pub queue_recoveries: Vec<QueueRecoverySnapshot>,
    pub cursor: EventCursor,
    pub registry: RegistrySnapshot,
    /// Immutable versions shared by bootstrap, events and retained clients.
    pub sessions: Vec<Arc<SessionSnapshot>>,
}
#[derive(Clone, Debug)]
pub struct ReleaseProgress {
    pub pending: Vec<RuntimeLease>,
    pub released: Vec<RuntimeLease>,
    pub failures: Vec<BackendError>,
}
/// A display-only stamp for an exact retained session publication, not the
/// stream cursor, a history-page cursor, or authority to perform operations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewportSource {
    pub service: ServiceId,
    pub publication: NonZeroU64,
}

pub struct SessionDetailSubscription {
    pub snapshot: Arc<SessionSnapshot>,
    pub cursor: EventCursor,
    pub publication: NonZeroU64,
    pub subscription: Subscription<BackendEvent>,
}

pub struct SnapshotSubscription {
    pub snapshot: BackendSnapshot,
    pub subscription: Subscription<BackendEvent>,
}
