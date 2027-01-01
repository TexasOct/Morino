//! Transport-independent notification producer, observation, and command types.

use std::{
    error::Error,
    fmt::{Display, Formatter},
};

use morino_domain::notification::{
    NotificationArgs, NotificationDisposition, NotificationId, NotificationKey,
    NotificationRecord, NotificationResolution, NotificationSeverity, NotificationTarget,
    NotificationTemplate,
};

use crate::identity::BackendId;

/// Producer intent submitted after committing authoritative domain state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotificationIntent {
    pub key: NotificationKey,
    pub template: NotificationTemplate,
    pub args: NotificationArgs,
    pub severity: NotificationSeverity,
    pub disposition: NotificationDisposition,
    pub target: NotificationTarget,
}

impl NotificationIntent {
    pub fn validate(&self) -> Result<(), String> {
        self.key.validate()?;
        self.target.validate()?;
        Ok(())
    }
}

/// Non-blocking notification sink errors. Notification failure never blocks business work.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NotificationError {
    QueueFull,
    InvalidIntent(String),
    Unavailable,
    NotFound,
}

impl Display for NotificationError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::QueueFull => f.write_str("notification queue is full"),
            Self::InvalidIntent(detail) => write!(f, "invalid notification intent: {detail}"),
            Self::Unavailable => f.write_str("notification service is unavailable"),
            Self::NotFound => f.write_str("notification record was not found"),
        }
    }
}

impl Error for NotificationError {}

/// Backend-owned sink called by business owners outside domain locks.
pub trait NotificationSink: Send + Sync {
    fn raise(&self, intent: NotificationIntent) -> Result<NotificationId, NotificationError>;
    fn resolve(&self, key: NotificationKey, resolution: NotificationResolution);
}

/// Full baseline snapshot delivered when opening `Interest::Notifications`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotificationBaseline {
    pub backend: BackendId,
    pub service_epoch: u128,
    pub records: Vec<NotificationRecord>,
    pub unread_count: usize,
    pub pending_count: usize,
}

/// Incremental update delivered on an open notifications observation stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NotificationDelta {
    Upsert {
        record: NotificationRecord,
        deliverable: bool,
    },
    Resolved {
        id: NotificationId,
        revision: u64,
        resolved_at_ms: u64,
        resolution: NotificationResolution,
    },
    ReadChanged {
        id: NotificationId,
        revision: u64,
        read_at_ms: Option<u64>,
    },
    Pruned {
        ids: Vec<NotificationId>,
    },
}

/// Backend-scoped user command for notification read state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NotificationCommand {
    MarkRead { id: NotificationId, read: bool },
    MarkAllRead,
}

/// Outcome returned by `notifications.command`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NotificationCommandOutcome {
    pub changed: usize,
}
