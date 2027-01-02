//! DTOs for typed observation; not registered as served operations by this crate.
use std::{num::NonZeroU64, sync::Arc};

use morino_api::{
    SessionKey,
    identity::RuntimeLease,
    observe::{
        Baseline, Close, CloseReason, ConnectionGeneration, Control, Cursor, Delivery, GitScope,
        Interest, InterestGeneration, ObservationError, Open, ResyncReason, StreamId, StreamState,
        SubscriptionId,
    },
    snapshots::SessionSnapshot,
};
use morino_domain::{
    session::{
        conversation::{TimelineItem, TimelineSource},
        history::CanonicalEntryKind,
        projection::ConversationSnapshot,
    },
    workspace::ClientFormFactor,
};
use serde::{Deserialize, Serialize};

use crate::{
    error::WireBackendError,
    ids::{
        WireBackendId, WireRequestId, WireServiceId, WireSessionKey, WireWorkspaceFileId,
        WireWorkspaceKey,
    },
    session::{WireSessionSnapshot, WireSessionUpdate},
};

mod live_baseline;
mod resources;
mod summary;
pub use live_baseline::{
    FEATURE_LIVE_BASELINE, LiveBaselineFallbackReason, WireLiveBaseline, WireSessionResumeCursor,
    build_resume_cursor,
};
pub use resources::{WireDirectory, WireDirectoryEntry, WireDirectoryPatch, WireGitOverview};
pub use summary::{WireInventory, WireMemberSummary, WireWorkspaceChange, WireWorkspaceMembers};

pub const OPERATION_OBSERVE_MEMBERS: &str = "observe.members";
pub const OPERATION_OBSERVE_SESSION_DETAIL: &str = "observe.session_detail";
pub const OPERATION_OBSERVE_GIT_OVERVIEW: &str = "observe.git_overview";
pub const OPERATION_VERIFY_VIEWPORT_SOURCE: &str = "observe.verify_viewport_source";

/// Checks an already captured display source; this requests no rows or lease.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireVerifyViewportSource {
    pub session: WireSessionKey,
    pub service: WireServiceId,
    pub publication: NonZeroU64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireInterest {
    MemberSummaries {
        backend: WireBackendId,
    },
    SessionDetail {
        session: WireSessionKey,
        timeline_limit: NonZeroU64,
    },
    FilesDirectory {
        workspace: WireWorkspaceKey,
        // Null is the root; omission is not an implicit root interest.
        #[serde(deserialize_with = "Deserialize::deserialize")]
        directory: Option<WireWorkspaceFileId>,
    },
    GitOverview {
        workspace: WireWorkspaceKey,
        scope: GitScope,
    },
    SurfaceState {
        backend: WireBackendId,
        form_factor: ClientFormFactor,
    },
    Notifications {
        backend: WireBackendId,
    },
}

impl TryFrom<&Interest> for WireInterest {
    type Error = WireBackendError;
    fn try_from(value: &Interest) -> Result<Self, Self::Error> {
        value.validate().map_err(invalid)?;
        Ok(match value {
            Interest::MemberSummaries { backend } => Self::MemberSummaries {
                backend: WireBackendId::from_api(backend),
            },
            Interest::SessionDetail {
                session,
                timeline_limit,
            } => Self::SessionDetail {
                session: session.into(),
                timeline_limit: *timeline_limit,
            },
            Interest::FilesDirectory {
                workspace,
                directory,
            } => Self::FilesDirectory {
                workspace: workspace.into(),
                directory: directory
                    .as_ref()
                    .map(WireWorkspaceFileId::from_api)
                    .transpose()?,
            },
            Interest::GitOverview { workspace, scope } => Self::GitOverview {
                workspace: workspace.into(),
                scope: *scope,
            },
            Interest::SurfaceState {
                backend,
                form_factor,
            } => Self::SurfaceState {
                backend: WireBackendId::from_api(backend),
                form_factor: *form_factor,
            },
            Interest::Notifications { backend } => Self::Notifications {
                backend: WireBackendId::from_api(backend),
            },
        })
    }
}

impl WireInterest {
    pub fn to_api(&self) -> Result<Interest, WireBackendError> {
        let value = match self {
            Self::MemberSummaries { backend } => Interest::MemberSummaries {
                backend: backend.to_api()?,
            },
            Self::SessionDetail {
                session,
                timeline_limit,
            } => Interest::SessionDetail {
                session: session.to_api()?,
                timeline_limit: *timeline_limit,
            },
            Self::FilesDirectory {
                workspace,
                directory,
            } => Interest::FilesDirectory {
                workspace: workspace.to_api()?,
                directory: directory
                    .as_ref()
                    .map(resources::relative_file)
                    .transpose()?,
            },
            Self::GitOverview { workspace, scope } => Interest::GitOverview {
                workspace: workspace.to_api()?,
                scope: *scope,
            },
            Self::SurfaceState {
                backend,
                form_factor,
            } => Interest::SurfaceState {
                backend: backend.to_api()?,
                form_factor: *form_factor,
            },
            Self::Notifications { backend } => Interest::Notifications {
                backend: backend.to_api()?,
            },
        };
        value.validate().map_err(invalid)?;
        Ok(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireStreamId {
    pub service: WireServiceId,
    pub connection: ConnectionGeneration,
    pub subscription: SubscriptionId,
    pub interest_generation: InterestGeneration,
}

impl From<&StreamId> for WireStreamId {
    fn from(value: &StreamId) -> Self {
        Self {
            service: (&value.service).into(),
            connection: value.connection,
            subscription: value.subscription,
            interest_generation: value.interest_generation,
        }
    }
}

impl WireStreamId {
    fn to_api(&self) -> Result<StreamId, WireBackendError> {
        Ok(StreamId {
            service: self.service.to_api()?,
            connection: self.connection,
            subscription: self.subscription,
            interest_generation: self.interest_generation,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireControl {
    Open {
        request: WireRequestId,
        stream: WireStreamId,
        interest: WireInterest,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<WireSessionResumeCursor>,
    },
    Close {
        request: WireRequestId,
        stream: WireStreamId,
        interest: WireInterest,
    },
}

impl TryFrom<&Control> for WireControl {
    type Error = WireBackendError;
    fn try_from(value: &Control) -> Result<Self, Self::Error> {
        Ok(match value {
            Control::Open(open) => {
                open.validate().map_err(invalid)?;
                Self::Open {
                    request: (&open.request).into(),
                    stream: (&open.stream).into(),
                    interest: (&open.interest).try_into()?,
                    resume: open.resume.as_ref().map(WireSessionResumeCursor::from),
                }
            }
            Control::Close(close) => {
                close.validate().map_err(invalid)?;
                Self::Close {
                    request: (&close.request).into(),
                    stream: (&close.stream).into(),
                    interest: (&close.interest).try_into()?,
                }
            }
        })
    }
}

impl TryFrom<WireControl> for Control {
    type Error = WireBackendError;
    fn try_from(value: WireControl) -> Result<Self, Self::Error> {
        Ok(match value {
            WireControl::Open {
                request,
                stream,
                interest,
                resume,
            } => {
                let open = Open {
                    request: request.to_api()?,
                    stream: stream.to_api()?,
                    interest: interest.to_api()?,
                    resume: resume.map(|cursor| cursor.to_api()).transpose()?,
                };
                open.validate().map_err(invalid)?;
                Self::Open(open)
            }
            WireControl::Close {
                request,
                stream,
                interest,
            } => {
                let close = Close {
                    request: request.to_api()?,
                    stream: stream.to_api()?,
                    interest: interest.to_api()?,
                };
                close.validate().map_err(invalid)?;
                Self::Close(close)
            }
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireEvent {
    pub stream: WireStreamId,
    pub interest: WireInterest,
    pub delivery: WireDelivery,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireDelivery {
    Baseline {
        opened: WireRequestId,
        cursor: Cursor,
        value: Box<WireBaseline>,
    },
    LiveBaseline {
        opened: WireRequestId,
        cursor: Cursor,
        value: Box<WireLiveBaseline>,
    },
    Change {
        base: Cursor,
        cursor: Cursor,
        value: Box<WireChange>,
    },
    Resync {
        reason: ResyncReason,
    },
    Closed {
        reason: CloseReason,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum WireBaseline {
    MemberSummaries(WireInventory),
    SessionDetail(Box<WireSessionSnapshot>),
    FilesDirectory(WireDirectory),
    GitOverview(WireGitOverview),
    Notifications(crate::notifications::WireNotificationBaseline),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum WireChange {
    MemberSummaries(Vec<WireWorkspaceChange>),
    SessionDetail(Box<WireSessionUpdate>),
    FilesDirectory(WireDirectoryPatch),
    GitOverview(WireGitOverview),
    Notifications(crate::notifications::WireNotificationDelta),
}

/// Decode and apply one exact stream atomically. Errors leave the projection
/// and delivered cursor unchanged; the driver can resync only this stream.
pub struct Receiver {
    state: StreamState,
    value: Option<Baseline>,
    resume_base: Option<Arc<SessionSnapshot>>,
    used_live_baseline: bool,
}

impl Receiver {
    pub fn new(open: Open) -> Result<Self, WireBackendError> {
        Self::new_with_resume(open, None)
    }

    pub fn new_with_resume(
        open: Open,
        resume_base: Option<Arc<SessionSnapshot>>,
    ) -> Result<Self, WireBackendError> {
        Ok(Self {
            state: StreamState::new(open).map_err(invalid)?,
            value: None,
            resume_base,
            used_live_baseline: false,
        })
    }

    pub fn state(&self) -> &StreamState {
        &self.state
    }
    pub fn value(&self) -> Option<&Baseline> {
        self.value.as_ref()
    }
    pub fn used_live_baseline(&self) -> bool {
        self.used_live_baseline
    }

    pub fn receive(&mut self, event: WireEvent) -> Result<(), WireBackendError> {
        let stream = event.stream.to_api()?;
        let interest = event.interest.to_api()?;
        let delivery = match &event.delivery {
            WireDelivery::Baseline { cursor, .. } => Delivery::Baseline(*cursor),
            WireDelivery::LiveBaseline { cursor, .. } => Delivery::LiveBaseline(*cursor),
            WireDelivery::Change { base, cursor, .. } => Delivery::Change {
                base: *base,
                cursor: *cursor,
            },
            WireDelivery::Resync { reason } => Delivery::Resync(*reason),
            WireDelivery::Closed { reason } => Delivery::Closed(*reason),
        };
        let current = self.value.as_ref();
        let resume_base = self.resume_base.as_deref();
        let mut applied_live_baseline = false;
        let mut adopted_baseline = false;
        self.value = self
            .state
            .advance_with(&stream, &interest, delivery, |open| {
                Ok::<_, WireBackendError>(match event.delivery {
                    WireDelivery::Baseline { opened, value, .. } => {
                        if opened.to_api()? != open.request {
                            return Err(WireBackendError::invalid(
                                "baseline answers a different Open",
                            ));
                        }
                        adopted_baseline = true;
                        Some(value.decode(&stream, &interest)?)
                    }
                    WireDelivery::LiveBaseline { opened, value, .. } => {
                        if opened.to_api()? != open.request {
                            return Err(WireBackendError::invalid(
                                "live baseline answers a different Open",
                            ));
                        }
                        let Interest::SessionDetail {
                            session,
                            timeline_limit,
                        } = &interest
                        else {
                            return Err(WireBackendError::invalid(
                                "live baseline applies only to session detail streams",
                            ));
                        };
                        let base = resume_base.ok_or_else(|| {
                            WireBackendError::invalid(
                                "live baseline received without a local resume base",
                            )
                        })?;
                        let snapshot = value.apply(base)?;
                        validate_session(&snapshot, &stream, session, *timeline_limit)?;
                        applied_live_baseline = true;
                        adopted_baseline = true;
                        Some(Baseline::SessionDetail(Box::new(snapshot)))
                    }
                    WireDelivery::Change {
                        base,
                        cursor,
                        value,
                    } => Some(value.apply(&stream, &interest, current, base, cursor)?),
                    WireDelivery::Resync { .. } | WireDelivery::Closed { .. } => None,
                })
            })?;
        if applied_live_baseline {
            self.used_live_baseline = true;
        }
        if adopted_baseline {
            self.resume_base = None;
        }
        Ok(())
    }

    /// A gap or overflow discovered locally invalidates this projection before
    /// reopening. The driver must allocate a fresh stream, not rewind this one.
    pub fn invalidate(&mut self, reason: ResyncReason) -> Result<(), WireBackendError> {
        let open = self.state.open().clone();
        self.state
            .advance(&open.stream, &open.interest, Delivery::Resync(reason))
            .map_err(invalid)?;
        self.value = None;
        self.resume_base = None;
        Ok(())
    }
}

fn invalid(error: ObservationError) -> WireBackendError {
    WireBackendError::invalid(error.to_string())
}

impl From<ObservationError> for WireBackendError {
    fn from(error: ObservationError) -> Self {
        invalid(error)
    }
}

impl TryFrom<&Baseline> for WireBaseline {
    type Error = WireBackendError;

    fn try_from(value: &Baseline) -> Result<Self, Self::Error> {
        Ok(match value {
            Baseline::MemberSummaries(value) => Self::MemberSummaries(value.into()),
            Baseline::SessionDetail(value) => {
                Self::SessionDetail(Box::new(value.as_ref().try_into()?))
            }
            Baseline::FilesDirectory(value) => Self::FilesDirectory(value.try_into()?),
            Baseline::GitOverview(value) => Self::GitOverview(value.try_into()?),
            Baseline::Notifications(value) => Self::Notifications(value.into()),
        })
    }
}

impl WireBaseline {
    fn decode(self, stream: &StreamId, interest: &Interest) -> Result<Baseline, WireBackendError> {
        match (self, interest) {
            (Self::MemberSummaries(value), Interest::MemberSummaries { backend }) => {
                let value = value.to_api()?;
                value.validate(backend).map_err(invalid)?;
                Ok(Baseline::MemberSummaries(value))
            }
            (
                Self::SessionDetail(value),
                Interest::SessionDetail {
                    session,
                    timeline_limit,
                },
            ) => {
                let snapshot = (*value).try_into()?;
                validate_session(&snapshot, stream, session, *timeline_limit)?;
                Ok(Baseline::SessionDetail(Box::new(snapshot)))
            }
            (
                Self::FilesDirectory(value),
                Interest::FilesDirectory {
                    workspace,
                    directory,
                },
            ) => {
                let value = value.to_api()?;
                value
                    .validate(workspace, directory.as_ref())
                    .map_err(invalid)?;
                Ok(Baseline::FilesDirectory(value))
            }
            (Self::GitOverview(value), Interest::GitOverview { scope, .. }) => {
                let value: morino_api::observe::resources::GitOverview = value.try_into()?;
                value.validate_scope(*scope).map_err(invalid)?;
                Ok(Baseline::GitOverview(value))
            }
            (Self::Notifications(value), Interest::Notifications { backend }) => {
                Ok(Baseline::Notifications(value.to_api(backend)?))
            }
            _ => Err(WireBackendError::invalid(
                "baseline does not match interest",
            )),
        }
    }
}

impl WireChange {
    fn apply(
        self,
        stream: &StreamId,
        interest: &Interest,
        before: Option<&Baseline>,
        base: Cursor,
        cursor: Cursor,
    ) -> Result<Baseline, WireBackendError> {
        match (self, interest, before) {
            (
                Self::MemberSummaries(changes),
                Interest::MemberSummaries { backend },
                Some(Baseline::MemberSummaries(before)),
            ) => {
                let changes = changes
                    .into_iter()
                    .map(WireWorkspaceChange::into_api)
                    .collect::<Result<_, _>>()?;
                let next = before.apply(backend, changes).map_err(invalid)?;
                Ok(Baseline::MemberSummaries(next))
            }
            (
                Self::SessionDetail(patch),
                Interest::SessionDetail {
                    session,
                    timeline_limit,
                },
                Some(Baseline::SessionDetail(before)),
            ) => {
                if !patch.matches_delivery(base.0, cursor.0) {
                    return Err(WireBackendError::invalid(
                        "detail patch has a different cursor interval",
                    ));
                }
                let next = patch.apply(before)?;
                validate_session(&next, stream, session, *timeline_limit)?;
                if next.revision < before.revision {
                    return Err(WireBackendError::invalid(
                        "detail revision rewinds the session",
                    ));
                }
                Ok(Baseline::SessionDetail(Box::new(next)))
            }
            (
                Self::FilesDirectory(patch),
                Interest::FilesDirectory {
                    workspace,
                    directory,
                },
                Some(Baseline::FilesDirectory(before)),
            ) => {
                let next = before
                    .apply(workspace, directory.as_ref(), patch.to_api()?)
                    .map_err(invalid)?;
                Ok(Baseline::FilesDirectory(next))
            }
            (
                Self::GitOverview(next),
                Interest::GitOverview { scope, .. },
                Some(Baseline::GitOverview(before)),
            ) => {
                let next: morino_api::observe::resources::GitOverview = next.try_into()?;
                next.validate_scope(*scope).map_err(invalid)?;
                // Presence may change under a live subscription (a repository
                // appearing or disappearing), but the resolved subject may not:
                // a different repository, worktree or root needs a reopen.
                if let (Some(before), Some(after)) = (before.repository(), next.repository())
                    && before != after
                {
                    return Err(WireBackendError::invalid(
                        "resolved repository or worktree changed; reopen observation",
                    ));
                }
                if let (Some(before), Some(after)) = (before.root(), next.root())
                    && before != after
                {
                    return Err(WireBackendError::invalid(
                        "resolved Git root changed; reopen observation",
                    ));
                }
                Ok(Baseline::GitOverview(next))
            }
            (
                Self::Notifications(delta),
                Interest::Notifications { .. },
                Some(Baseline::Notifications(before)),
            ) => {
                let mut next = before.clone();
                crate::notifications::apply_delta(&mut next, &delta.into_api());
                Ok(Baseline::Notifications(next))
            }
            _ => Err(WireBackendError::invalid(
                "change does not match baseline and interest",
            )),
        }
    }
}

fn starts_at_provisional_boundary(conversation: &ConversationSnapshot) -> bool {
    if conversation.provisional_timeline_start() == Some(0) {
        return true;
    }
    let Some(first) = conversation.timeline.first() else {
        return false;
    };
    let entry_id = match first {
        TimelineItem::HistoryMessage(message) => message.source_entry_id.as_deref(),
        TimelineItem::Compaction(item) => item.producer_id(),
        TimelineItem::Marker(marker) if marker.source == TimelineSource::History => marker
            .id
            .strip_suffix(":model")
            .or_else(|| marker.id.strip_suffix(":thinking"))
            .or_else(|| {
                conversation.history_entries.iter().find_map(|entry| {
                    let id = entry.id.as_deref()?;
                    marker
                        .id
                        .strip_prefix(id)
                        .and_then(|rest| rest.strip_prefix(':'))
                        .map(|_| id)
                })
            }),
        TimelineItem::Unknown(item) => item.source_entry_id.as_deref(),
        _ => None,
    };
    let Some(entry_id) = entry_id else {
        return false;
    };
    conversation.history_entries.iter().any(|entry| {
        entry.id.as_deref() == Some(entry_id) && entry.canonical_kind == CanonicalEntryKind::Unknown
    })
}

fn validate_session(
    snapshot: &SessionSnapshot,
    stream: &StreamId,
    session: &SessionKey,
    limit: NonZeroU64,
) -> Result<(), WireBackendError> {
    let check_lease = |lease: &RuntimeLease| {
        lease.session == *session
            && lease.service == stream.service
            && Some(lease.generation) == snapshot.generation
    };
    // A window may exceed the item limit only when it starts at the provisional/
    // live boundary: confirmed history must stay bounded and pageable, while the
    // unconfirmed suffix has no page source and must be delivered whole.
    // Windowed wire snapshots omit `pending_appended_entries` and
    // `pending_history_updates`, marking those unconfirmed entries as
    // `CanonicalEntryKind::Unknown` in `history_entries`.
    let exceeds_limit = snapshot.conversation.timeline.len() as u64 > limit.get();
    let provisional_tail =
        snapshot.reading_window.is_some() && starts_at_provisional_boundary(&snapshot.conversation);
    if snapshot.key != *session
        || snapshot.summary.id != session.session
        || (exceeds_limit && !provisional_tail)
        || snapshot
            .settings
            .confirmed_lease
            .as_ref()
            .is_some_and(|lease| !check_lease(lease))
        || snapshot
            .editor_text
            .as_ref()
            .is_some_and(|editor| !check_lease(&editor.lease))
        || snapshot
            .queue
            .iter()
            .any(|item| !check_lease(item.item.lease()))
        || [
            &snapshot.read_state.latest,
            &snapshot.read_state.read_through,
        ]
        .into_iter()
        .flatten()
        .any(|message| message.session != *session)
    {
        return Err(WireBackendError::invalid(
            "session detail does not match its exact interest, service or window",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
