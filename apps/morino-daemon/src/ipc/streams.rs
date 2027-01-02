//! Long-lived subscription registry and domain observation streams.
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use morino_protocol::{Limits, OperationRequest};
use morino_sync::PoisonExt;
use morino_wire::{
    error::{WireBackendError, WireErrorCode},
    files::OPERATION_FILES_TREE,
    host_agents::OPERATION_HOST_AGENTS_OBSERVE,
    host_update::OPERATION_HOST_UPDATE_OBSERVE,
    lifecycle::{OPERATION_SUBSCRIBE, OPERATION_UNSUBSCRIBE},
    notifications::OPERATION_OBSERVE_NOTIFICATIONS,
    observe::{
        OPERATION_OBSERVE_GIT_OVERVIEW, OPERATION_OBSERVE_MEMBERS, OPERATION_OBSERVE_SESSION_DETAIL,
    },
    pairing::OPERATION_DEVICE_ROUTES_OBSERVE,
    surface::OPERATION_OBSERVE_SURFACE,
};
use tokio::sync::Notify;

use crate::{backend::state::DaemonState, ipc::control::writer::Writer};

mod device_routes;
mod files_tree;
mod git_overview;
mod host_agents;
mod host_update;
mod members;
mod notifications;
pub(crate) mod presence;
mod session_detail;
mod subscription;
mod surface;
pub(crate) mod task;

#[cfg(test)]
pub(crate) use subscription::{ResyncDelivery, poll_subscription, retry_resync, wait_for_resync};

/// Subscriptions one lane may hold before the daemon reports backpressure.
const MAX_SUBSCRIPTIONS: usize = 32;

struct SubscriptionHandle {
    stop: Arc<AtomicBool>,
    files: Option<files_tree::InterestMailbox>,
    wake: Option<Arc<Notify>>,
    members: bool,
}

impl Drop for SubscriptionHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(wake) = &self.wake {
            wake.notify_one();
        }
        if let Some(files) = &self.files {
            files.wake();
        }
    }
}

enum ReserveError {
    Capacity,
    Duplicate,
    MembersAlreadyOpen,
}

/// Per-connection registry owning all active long-lived subscriptions and
/// domain observation streams.
#[derive(Clone, Default)]
pub(crate) struct StreamRegistry(Arc<Mutex<HashMap<u64, SubscriptionHandle>>>);

#[derive(Clone)]
struct WeakStreamRegistry(Weak<Mutex<HashMap<u64, SubscriptionHandle>>>);

impl WeakStreamRegistry {
    fn upgrade(&self) -> Option<StreamRegistry> {
        self.0.upgrade().map(StreamRegistry)
    }
}

impl StreamRegistry {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Route stream-control operations directly into the appropriate stream
    /// producer, returning `Some(request)` when the operation belongs on the
    /// standard request ledger/executor path.
    pub(crate) fn route(
        &self,
        state: &Arc<DaemonState>,
        origin: u64,
        request: OperationRequest,
        writer: &Writer,
        limits: &Limits,
        wire_schema: u32,
    ) -> Option<OperationRequest> {
        match request.name.as_str() {
            OPERATION_SUBSCRIBE => {
                subscription::subscribe(state, origin, request, writer, limits, self);
                None
            }
            OPERATION_UNSUBSCRIBE => {
                if request.id.backend != state.info().backend_id
                    || request.id.epoch != state.info().epoch
                {
                    writer.send_failed(
                        request.id,
                        WireBackendError::new(
                            WireErrorCode::StaleEpoch,
                            "unsubscribe names a different daemon service",
                        ),
                    );
                } else {
                    subscription::unsubscribe(request, writer, self);
                }
                None
            }
            OPERATION_OBSERVE_SESSION_DETAIL => {
                session_detail::open(state, origin, request, writer, self, wire_schema);
                None
            }
            OPERATION_OBSERVE_MEMBERS => {
                members::open(state, origin, request, writer, self, wire_schema);
                None
            }
            OPERATION_OBSERVE_NOTIFICATIONS => {
                notifications::open(state, origin, request, writer, self);
                None
            }
            OPERATION_OBSERVE_GIT_OVERVIEW => {
                git_overview::open(state, origin, request, writer, self);
                None
            }
            OPERATION_OBSERVE_SURFACE => {
                surface::open(state, origin, request, writer, self);
                None
            }
            OPERATION_FILES_TREE => {
                files_tree::route(state, origin, request, writer, self);
                None
            }
            OPERATION_DEVICE_ROUTES_OBSERVE => {
                device_routes::open(state, origin, request, writer, self);
                None
            }
            OPERATION_HOST_UPDATE_OBSERVE => {
                host_update::open(state, request, writer, self);
                None
            }
            OPERATION_HOST_AGENTS_OBSERVE => {
                host_agents::open(state, request, writer, self);
                None
            }
            _ => Some(request),
        }
    }

    /// Verify that a session detail viewport still matches the active lease
    /// and published source without creating a replayable ledger entry.
    pub(crate) fn verify_viewport(
        state: &DaemonState,
        origin: u64,
        request: OperationRequest,
        writer: &Writer,
    ) {
        session_detail::verify_viewport(state, origin, request, writer);
    }

    /// Stop and release every active stream on connection teardown.
    pub(crate) fn shutdown(&self) {
        if let Ok(mut subscriptions) = self.0.lock() {
            for (_, handle) in subscriptions.drain() {
                drop(handle);
            }
        }
    }

    fn downgrade(&self) -> WeakStreamRegistry {
        WeakStreamRegistry(Arc::downgrade(&self.0))
    }

    fn check_available(&self, id: u64) -> Result<(), ReserveError> {
        let slots = self.0.lock_or_recover();
        if slots.len() >= MAX_SUBSCRIPTIONS {
            return Err(ReserveError::Capacity);
        }
        if slots.contains_key(&id) {
            return Err(ReserveError::Duplicate);
        }
        Ok(())
    }

    fn insert_subscription(&self, id: u64, stop: Arc<AtomicBool>) {
        self.0.lock_or_recover().insert(
            id,
            SubscriptionHandle {
                stop,
                files: None,
                wake: None,
                members: false,
            },
        );
    }

    fn reserve(&self, id: u64, stop: Arc<AtomicBool>) -> Result<(), ReserveError> {
        self.reserve_handle(
            id,
            SubscriptionHandle {
                stop,
                files: None,
                wake: None,
                members: false,
            },
            false,
        )
    }

    fn reserve_files(
        &self,
        id: u64,
        stop: Arc<AtomicBool>,
        mailbox: files_tree::InterestMailbox,
    ) -> Result<(), ReserveError> {
        self.reserve_handle(
            id,
            SubscriptionHandle {
                stop,
                files: Some(mailbox),
                wake: None,
                members: false,
            },
            false,
        )
    }

    fn reserve_members(&self, id: u64, stop: Arc<AtomicBool>) -> Result<(), ReserveError> {
        self.reserve_handle(
            id,
            SubscriptionHandle {
                stop,
                files: None,
                wake: None,
                members: true,
            },
            true,
        )
    }

    fn reserve_handle(
        &self,
        id: u64,
        handle: SubscriptionHandle,
        unique_members: bool,
    ) -> Result<(), ReserveError> {
        let mut slots = self.0.lock_or_recover();
        if unique_members && slots.values().any(|slot| slot.members) {
            return Err(ReserveError::MembersAlreadyOpen);
        }
        if slots.len() >= MAX_SUBSCRIPTIONS {
            return Err(ReserveError::Capacity);
        }
        if slots.contains_key(&id) {
            return Err(ReserveError::Duplicate);
        }
        slots.insert(id, handle);
        Ok(())
    }

    fn remove(&self, id: u64) -> bool {
        self.0.lock_or_recover().remove(&id).is_some()
    }

    // Register the same coalescing wake the task uses for source changes. A
    // stale subscription can never change its replacement's wake or ownership.
    fn wake_on_stop(&self, id: u64, stop: &Arc<AtomicBool>, wake: Arc<Notify>) {
        let mut slots = self.0.lock_or_recover();
        if let Some(handle) = slots
            .get_mut(&id)
            .filter(|handle| Arc::ptr_eq(&handle.stop, stop))
        {
            handle.wake = Some(wake);
        }
    }

    fn remove_if_same(&self, id: u64, stop: &Arc<AtomicBool>) {
        let mut slots = self.0.lock_or_recover();
        if slots
            .get(&id)
            .is_some_and(|handle| Arc::ptr_eq(&handle.stop, stop))
        {
            slots.remove(&id);
        }
    }

    fn with_matching<T>(
        &self,
        id: u64,
        stop: &Arc<AtomicBool>,
        action: impl FnOnce() -> T,
    ) -> Option<T> {
        let slots = self.0.lock_or_recover();
        slots
            .get(&id)
            .filter(|handle| Arc::ptr_eq(&handle.stop, stop))
            .map(|_| action())
    }

    fn with_files_mailbox<T>(
        &self,
        id: u64,
        action: impl FnOnce(&files_tree::InterestMailbox) -> T,
    ) -> Option<T> {
        let slots = self.0.lock_or_recover();
        slots
            .get(&id)
            .and_then(|handle| handle.files.as_ref())
            .map(action)
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.0.lock_or_recover().is_empty()
    }
}
