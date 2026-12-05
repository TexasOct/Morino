//! App error adaptation for Sessions detail streams.
use std::num::NonZeroU64;

use octarium_api::{
    ServiceId, SessionKey,
    observe::{Status, StreamId},
    snapshots::{SessionSnapshot, ViewportSource},
};
use octarium_ui_sessions::transport::detail;

use super::*;

pub struct SessionDetail(detail::SessionDetail);

impl RemoteClient {
    /// Start a detail stream for an already acquired workspace. The service
    /// identity is the one returned by workspace acquisition, not the handshake.
    pub fn observe_session_detail(
        self: &Arc<Self>,
        service: &ServiceId,
        key: SessionKey,
        timeline_limit: NonZeroU64,
    ) -> Result<SessionDetail, RemoteError> {
        detail::SessionDetail::open(self.requests.clone(), service, key, timeline_limit, None)
            .map(SessionDetail)
            .map_err(RemoteError::from)
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(crate) fn observe_session_detail_woken(
        self: &Arc<Self>,
        service: &ServiceId,
        key: SessionKey,
        timeline_limit: NonZeroU64,
        waker: &std::task::Waker,
    ) -> Result<SessionDetail, RemoteError> {
        detail::SessionDetail::open(
            self.requests.clone(),
            service,
            key,
            timeline_limit,
            Some(waker),
        )
        .map(SessionDetail)
        .map_err(RemoteError::from)
    }
}

impl SessionDetail {
    pub fn id(&self) -> &StreamId {
        self.0.id()
    }

    pub fn status(&self) -> Status {
        self.0.status()
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(crate) fn snapshot_arc(&self) -> Option<&Arc<SessionSnapshot>> {
        self.0.snapshot_arc()
    }

    pub fn viewport_source(&self) -> Option<ViewportSource> {
        self.0.viewport_source()
    }

    #[cfg(test)]
    pub(in crate::ipc) fn received_revision(&self) -> u64 {
        self.0.received_revision()
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(crate) fn register_waker(&self, waker: &std::task::Waker) {
        self.0.register_waker(waker);
    }

    pub fn poll(&mut self) -> Result<Option<&SessionSnapshot>, RemoteError> {
        self.0.poll().map_err(RemoteError::from)
    }
}
