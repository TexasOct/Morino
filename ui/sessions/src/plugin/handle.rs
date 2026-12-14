//! Non-blocking UI handle for the Sessions runtime plugin.

#[cfg(feature = "test-support")]
use std::sync::atomic::AtomicUsize;
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::SyncSender,
    },
};
#[cfg(feature = "test-support")]
use std::{sync::Mutex, time::Instant};

use octarium_api::{ServiceId, SessionKey};
#[cfg(feature = "test-support")]
use octarium_sync::PoisonExt;
#[cfg(feature = "test-support")]
use octarium_ui_core::runtime::scope::ScopeStamp;
use octarium_ui_core::runtime::scope::Scoped;
use tokio::sync::Notify;

use super::publication::{SessionsPublication, SessionsSlot};
#[cfg(feature = "test-support")]
use crate::{controller::closing::CloseAuthority, reading::row::SessionRow};
use crate::{
    controller::{
        closing::CloseIntent,
        details::MountedDemand,
        mailbox::SessionMailbox,
        naming::{SessionCapture, SessionTicket},
    },
    reading::viewport_cache,
};

pub(super) struct SessionRenameQueued(pub(super) Option<(SessionCapture, String, SessionTicket)>);

impl Drop for SessionRenameQueued {
    fn drop(&mut self) {
        if let Some((_, _, ticket)) = self.0.take() {
            ticket.fail_before_dispatch("The connection closed before the rename was sent".into());
        }
    }
}

pub(super) enum SessionCommand {
    Close(CloseIntent),
    Rename(SessionRenameQueued),
}

#[cfg(feature = "test-support")]
pub(super) type TestSessionsSeedSlot = Arc<Mutex<Option<(ScopeStamp, Vec<SessionRow>)>>>;

/// Non-blocking UI handle to the Sessions runtime plugin.
#[derive(Clone)]
pub struct SessionsHandle {
    pub(super) mailbox: Arc<SessionMailbox>,
    pub(super) reading_demand: octarium_ui_sessions_demand::DemandSlotAlias,
    pub(super) request: Arc<AtomicU64>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) worker_notify: Arc<Notify>,
    pub(super) commands: SyncSender<SessionCommand>,
    pub(super) publication: Arc<SessionsSlot>,
    #[cfg(feature = "test-support")]
    pub(super) test_close_authorities: Arc<Mutex<Vec<(u64, CloseAuthority)>>>,
    #[cfg(feature = "test-support")]
    pub(super) test_sessions_seed: TestSessionsSeedSlot,
    #[cfg(feature = "test-support")]
    pub(super) pending_closes: Arc<AtomicUsize>,
}

// Keep alias local so struct signature stays concise.
mod octarium_ui_sessions_demand {
    pub(super) type DemandSlotAlias = crate::controller::details::DemandSlot;
}

impl SessionsHandle {
    pub fn mailbox(&self) -> &Arc<SessionMailbox> {
        &self.mailbox
    }

    pub fn close_session(&self, intent: CloseIntent) -> Result<(), String> {
        self.commands
            .try_send(SessionCommand::Close(intent))
            .map_err(|e| format!("Session close not admitted: {e}"))?;
        self.worker_notify.notify_one();
        Ok(())
    }

    pub fn rename_session(
        &self,
        capture: SessionCapture,
        name: String,
    ) -> Result<SessionTicket, String> {
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != capture.request
        {
            return Err("The captured session observation changed".into());
        }
        let ticket = SessionTicket::default();
        self.commands
            .try_send(SessionCommand::Rename(SessionRenameQueued(Some((
                capture,
                name,
                ticket.clone(),
            )))))
            .map_err(|_| "The rename command mailbox is busy or unavailable".to_owned())?;
        self.worker_notify.notify_one();
        Ok(ticket)
    }

    fn register_reading_demand(&self) -> MountedDemand<'_> {
        MountedDemand::register(&self.reading_demand, &self.request, &self.stop)
    }

    pub fn preview_is_current(
        &self,
        request: u64,
        key: &SessionKey,
        preview: &viewport_cache::Preview,
    ) -> bool {
        self.register_reading_demand()
            .preview_is_current(request, key, preview)
    }

    pub fn set_reading_demand(
        &self,
        request: u64,
        service: Option<ServiceId>,
        visible: HashSet<SessionKey>,
        inspector: Option<SessionKey>,
    ) {
        if self
            .register_reading_demand()
            .publish(request, service, visible, inspector)
        {
            self.worker_notify.notify_one();
        }
    }

    pub fn try_take(&self) -> Option<Scoped<SessionsPublication>> {
        self.publication.try_take()
    }

    pub(crate) fn take_for_scope(
        &self,
        scope: &octarium_ui_core::runtime::scope::ScopeStamp,
    ) -> Option<SessionsPublication> {
        self.publication
            .try_take_if(|pending| pending.matches(scope))
            .map(|p| p.value)
    }

    pub(crate) fn snapshot_for_scope(
        &self,
        scope: &octarium_ui_core::runtime::scope::ScopeStamp,
    ) -> Option<SessionsPublication> {
        self.publication
            .snapshot_if(|current| current.matches(scope))
            .map(|p| p.value)
    }

    pub fn take_for_snapshot(&self) -> Scoped<SessionsPublication> {
        self.publication.take_for_snapshot()
    }

    pub fn snapshot(&self) -> Scoped<SessionsPublication> {
        self.publication.snapshot()
    }

    #[cfg(feature = "test-support")]
    pub fn set_fixture_visible(
        &self,
        request: u64,
        service: &ServiceId,
        key: &SessionKey,
    ) -> Instant {
        self.set_reading_demand(
            request,
            Some(service.clone()),
            HashSet::from([key.clone()]),
            None,
        );
        self.reading_demand
            .lock_or_recover()
            .as_ref()
            .unwrap()
            .visible_since(key)
            .unwrap()
    }

    #[cfg(feature = "test-support")]
    pub fn register_close_authority_for_test(&self, request: u64, authority: CloseAuthority) {
        self.test_close_authorities
            .lock_or_recover()
            .push((request, authority));
    }

    #[cfg(feature = "test-support")]
    pub fn pending_closes_for_test(&self) -> usize {
        self.pending_closes.load(Ordering::Acquire)
    }

    #[cfg(feature = "test-support")]
    pub fn seed_sessions_for_test(&self, scope: ScopeStamp, sessions: Vec<SessionRow>) {
        *self.test_sessions_seed.lock_or_recover() = Some((scope, sessions));
    }
}
