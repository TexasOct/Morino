//! Typed, read-only observations. Keys select demand, not authority. A host
//! must still resolve and authorize each Open on its authenticated connection.
use std::{
    error::Error,
    fmt::{Display, Formatter},
    num::NonZeroU64,
    path::Path,
};

use morino_domain::workspace::{ClientFormFactor, WorkspaceFileId};
use serde::{Deserialize, Serialize};

use crate::{
    identity::{BackendId, RequestId, ServiceId, SessionKey, WorkspaceKey},
    snapshots::SessionSnapshot,
};

pub mod demand;
pub mod resources;
pub mod summary;

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum Interest {
    MemberSummaries {
        backend: BackendId,
    },
    SessionDetail {
        session: SessionKey,
        timeline_limit: NonZeroU64,
    },
    FilesDirectory {
        workspace: WorkspaceKey,
        directory: Option<WorkspaceFileId>,
    },
    GitOverview {
        workspace: WorkspaceKey,
        scope: GitScope,
    },
    SurfaceState {
        backend: BackendId,
        form_factor: ClientFormFactor,
    },
    Notifications {
        backend: BackendId,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitScope {
    Workspace,
    Repository,
}

impl Interest {
    pub fn backend(&self) -> &BackendId {
        match self {
            Self::MemberSummaries { backend }
            | Self::SurfaceState { backend, .. }
            | Self::Notifications { backend } => backend,
            Self::SessionDetail { session, .. } => &session.workspace.backend,
            Self::FilesDirectory { workspace, .. } | Self::GitOverview { workspace, .. } => {
                &workspace.backend
            }
        }
    }

    pub fn validate(&self) -> Result<(), ObservationError> {
        match self {
            Self::SessionDetail {
                session,
                timeline_limit,
            } => {
                if !crate::identity::is_durable_session_id(&session.session) {
                    return Err(ObservationError::InvalidInterest);
                }
                usize::try_from(timeline_limit.get())
                    .map_err(|_| ObservationError::InvalidInterest)?;
            }
            Self::FilesDirectory {
                directory: Some(path),
                ..
            } => validate_relative_file(path)?,
            _ => {}
        }
        Ok(())
    }
}

pub fn validate_relative_file(file: &WorkspaceFileId) -> Result<(), ObservationError> {
    let path = file.as_path();
    if path.is_absolute() || path == Path::new("") || file.to_string().chars().any(char::is_control)
    {
        return Err(ObservationError::InvalidInterest);
    }
    Ok(())
}

macro_rules! nonzero_identity {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub NonZeroU64);
    };
}
nonzero_identity!(ConnectionGeneration);
nonzero_identity!(SubscriptionId);
nonzero_identity!(InterestGeneration);

/// The authenticated transport supplies the expected connection generation;
/// receiving this value from a peer does not establish that connection.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct StreamId {
    pub service: ServiceId,
    pub connection: ConnectionGeneration,
    pub subscription: SubscriptionId,
    pub interest_generation: InterestGeneration,
}

impl StreamId {
    pub fn validate(&self, interest: &Interest) -> Result<(), ObservationError> {
        interest.validate()?;
        if self.service.epoch == 0 || &self.service.backend != interest.backend() {
            return Err(ObservationError::IdentityMismatch);
        }
        Ok(())
    }
}

/// Optional resume anchor sent only on `SessionDetail` opens when both peers
/// advertise `sync.live_baseline.v1`. Allows the daemon to answer with a
/// `LiveBaseline` delta instead of resending the already-held confirmed prefix.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionResumeCursor {
    pub opening_incarnation: Option<u64>,
    pub history_epoch: u64,
    pub history_through_seq: u64,
    pub live_revision: morino_domain::LiveRevision,
    pub generation: Option<u64>,
    pub last_confirmed_entry_id: String,
    pub confirmed_prefix_len: u64,
    pub active_activity_ids: Vec<String>,
}

pub const MAX_RESUME_ACTIVITY_IDS: usize = 64;
pub const MAX_RESUME_ENTRY_ID_BYTES: usize = 1024;

impl SessionResumeCursor {
    pub fn validate(&self) -> Result<(), ObservationError> {
        if self.history_epoch == 0
            || self.last_confirmed_entry_id.is_empty()
            || self.last_confirmed_entry_id.len() > MAX_RESUME_ENTRY_ID_BYTES
            || self.confirmed_prefix_len == 0
            || self.active_activity_ids.len() > MAX_RESUME_ACTIVITY_IDS
            || self
                .active_activity_ids
                .iter()
                .any(|id| id.is_empty() || id.len() > MAX_RESUME_ENTRY_ID_BYTES)
        {
            return Err(ObservationError::InvalidInterest);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Open {
    pub request: RequestId,
    pub stream: StreamId,
    pub interest: Interest,
    pub resume: Option<SessionResumeCursor>,
}

impl Open {
    pub fn validate(&self) -> Result<(), ObservationError> {
        self.validate_connection(&self.stream.service, self.stream.connection)
    }

    pub fn validate_connection(
        &self,
        service: &ServiceId,
        connection: ConnectionGeneration,
    ) -> Result<(), ObservationError> {
        self.stream.validate(&self.interest)?;
        if let Some(resume) = &self.resume {
            if !matches!(self.interest, Interest::SessionDetail { .. }) {
                return Err(ObservationError::InvalidInterest);
            }
            resume.validate()?;
        }
        if self.request.sequence == 0
            || self.request.service != *service
            || self.stream.service != *service
            || self.stream.connection != connection
        {
            return Err(ObservationError::IdentityMismatch);
        }
        Ok(())
    }
}

/// Only meaningful with the enclosing exact `StreamId`. Not an EventCursor,
/// runtime revision or a resumable token across Open calls.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Cursor(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResyncReason {
    CursorMismatch,
    Overflow,
    SourceReset,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseReason {
    Released,
    Revoked,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    AwaitingBaseline,
    Observing(Cursor),
    ResyncRequired(ResyncReason),
    Closed(CloseReason),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Delivery {
    Baseline(Cursor),
    LiveBaseline(Cursor),
    Change { base: Cursor, cursor: Cursor },
    Resync(ResyncReason),
    Closed(CloseReason),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObservationError {
    InvalidInterest,
    IdentityMismatch,
    CursorMismatch,
    InvalidTransition,
    InvalidPayload,
}

impl Display for ObservationError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInterest => f.write_str("invalid observation interest"),
            Self::IdentityMismatch => f.write_str("observation identity does not match"),
            Self::CursorMismatch => f.write_str("observation cursor does not match"),
            Self::InvalidTransition => f.write_str("observation delivery is out of phase"),
            Self::InvalidPayload => f.write_str("invalid observation payload"),
        }
    }
}
impl Error for ObservationError {}

/// Keeps sequencing independent of projection. Check first, then commit only
/// after the domain payload has been validated/applied successfully.
#[derive(Clone, Debug)]
pub struct StreamState {
    open: Open,
    status: Status,
}

impl StreamState {
    pub fn new(open: Open) -> Result<Self, ObservationError> {
        open.validate()?;
        Ok(Self {
            open,
            status: Status::AwaitingBaseline,
        })
    }

    pub fn open(&self) -> &Open {
        &self.open
    }
    pub fn status(&self) -> Status {
        self.status
    }

    pub fn check_identity(
        &self,
        stream: &StreamId,
        interest: &Interest,
    ) -> Result<(), ObservationError> {
        if *stream != self.open.stream || *interest != self.open.interest {
            return Err(ObservationError::IdentityMismatch);
        }
        Ok(())
    }

    pub fn check(
        &self,
        stream: &StreamId,
        interest: &Interest,
        delivery: Delivery,
    ) -> Result<Status, ObservationError> {
        self.check_identity(stream, interest)?;
        match (self.status, delivery) {
            (
                Status::AwaitingBaseline,
                Delivery::Baseline(cursor) | Delivery::LiveBaseline(cursor),
            ) => Ok(Status::Observing(cursor)),
            (Status::Observing(delivered), Delivery::Change { base, cursor }) => {
                if base != delivered || cursor <= base {
                    return Err(ObservationError::CursorMismatch);
                }
                Ok(Status::Observing(cursor))
            }
            (Status::AwaitingBaseline | Status::Observing(_), Delivery::Resync(reason)) => {
                Ok(Status::ResyncRequired(reason))
            }
            (
                Status::AwaitingBaseline | Status::Observing(_) | Status::ResyncRequired(_),
                Delivery::Closed(reason),
            ) => Ok(Status::Closed(reason)),
            _ => Err(ObservationError::InvalidTransition),
        }
    }

    pub fn advance(
        &mut self,
        stream: &StreamId,
        interest: &Interest,
        delivery: Delivery,
    ) -> Result<(), ObservationError> {
        self.advance_with(stream, interest, delivery, |_| Ok(()))
    }

    /// Check the delivery before decoding, and commit its cursor only on success.
    pub fn advance_with<T, E: From<ObservationError>>(
        &mut self,
        stream: &StreamId,
        interest: &Interest,
        delivery: Delivery,
        apply: impl FnOnce(&Open) -> Result<T, E>,
    ) -> Result<T, E> {
        let next = self.check(stream, interest, delivery)?;
        let value = apply(&self.open)?;
        self.status = next;
        Ok(value)
    }
}

/// Release observation only, never a close-session/stop-work command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Close {
    pub request: RequestId,
    pub stream: StreamId,
    pub interest: Interest,
}

impl Close {
    pub fn validate(&self) -> Result<(), ObservationError> {
        self.stream.validate(&self.interest)?;
        if self.request.sequence == 0 || self.request.service != self.stream.service {
            return Err(ObservationError::IdentityMismatch);
        }
        Ok(())
    }

    pub fn validate_for(&self, state: &StreamState) -> Result<(), ObservationError> {
        self.validate()?;
        state.check_identity(&self.stream, &self.interest)?;
        if self.request == state.open().request {
            return Err(ObservationError::IdentityMismatch);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Control {
    Open(Open),
    Close(Close),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Baseline {
    MemberSummaries(summary::Inventory),
    SessionDetail(Box<SessionSnapshot>),
    FilesDirectory(resources::Directory),
    GitOverview(resources::GitOverview),
    Notifications(crate::notifications::NotificationBaseline),
}

#[cfg(test)]
mod tests;
