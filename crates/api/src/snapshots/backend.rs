//! Whole-backend snapshot and subscription payload.
use std::sync::Arc;

use super::{registry::RegistrySnapshot, session::SessionSnapshot};
use crate::{
    error::BackendError,
    events::{BackendEvent, Subscription},
    identity::{EventCursor, RuntimeLease, ServiceId},
};

#[derive(Clone, Debug)]
pub struct BackendSnapshot {
    pub terminal_agents: crate::terminal_agents::TerminalAgentStates,
    pub queue_recoveries: Vec<crate::commands::QueueRecoverySnapshot>,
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
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ViewportSource {
    pub service: ServiceId,
    pub publication: std::num::NonZeroU64,
}

pub struct SessionDetailSubscription {
    pub snapshot: Arc<SessionSnapshot>,
    pub cursor: EventCursor,
    pub publication: std::num::NonZeroU64,
    pub subscription: Subscription<BackendEvent>,
}

pub struct SnapshotSubscription {
    pub snapshot: BackendSnapshot,
    pub subscription: Subscription<BackendEvent>,
}
