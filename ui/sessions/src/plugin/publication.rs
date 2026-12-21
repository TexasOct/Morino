//! Session publication slice and coalescing latest-wins slot.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use octarium_api::SessionKey;
use octarium_sync::PoisonExt;
use octarium_ui_core::runtime::scope::{ScopeStamp, Scoped};
use tokio::sync::Notify;

use crate::{
    controller::mailbox::Watermarks, reading::history::projection::HistoryView,
    reading::row::SessionRow, reading::viewport_cache, window::tab::SessionTabSnapshot,
};

/// The full session snapshot one window renders.
///
/// There is no change list here: the window derives what changed per key from
/// the rows and tab facts it holds, and the assembler keeps its projection
/// deltas to itself.
#[derive(Clone, Default, PartialEq)]
pub struct SessionsPublication {
    /// True once an authoritative `BackendSnapshot` has landed for the active
    /// `(request, service, workspace)` scope and is not refreshing or closed.
    pub snapshot_ready: bool,
    pub watermarks: Watermarks,
    pub sessions: Vec<SessionRow>,
    pub history: HashMap<SessionKey, HistoryView>,
    pub viewport_previews: viewport_cache::Previews,
    pub viewport_handoffs: viewport_cache::Handoffs,
    pub session_tabs: HashMap<SessionKey, SessionTabSnapshot>,
    pub creating: Option<u64>,
    pub created: Option<(u64, SessionKey)>,
    pub creation_settled: u64,
    pub error: Option<String>,
}

/// Latest-wins slot: a frame reads the newest snapshot once.
pub struct SessionsSlot {
    inner: Mutex<SessionsSlotInner>,
    ui_wake: Arc<Notify>,
}

#[derive(Default)]
struct SessionsSlotInner {
    scope: ScopeStamp,
    latest: SessionsPublication,
    pending: bool,
}

impl SessionsSlot {
    pub fn new(ui_wake: Arc<Notify>) -> Self {
        Self {
            inner: Mutex::new(SessionsSlotInner::default()),
            ui_wake,
        }
    }

    pub fn publish(&self, scope: ScopeStamp, value: SessionsPublication) {
        let mut inner = self.inner.lock_or_recover();
        inner.scope = scope;
        inner.latest = value;
        inner.pending = true;
        drop(inner);
        self.ui_wake.notify_one();
    }

    pub fn try_take(&self) -> Option<Scoped<SessionsPublication>> {
        self.try_take_if(|_| true)
    }

    /// A feature wake may race ahead of the matching connection snapshot.
    /// Leave the publication pending until that scope is accepted.
    pub(crate) fn try_take_if(
        &self,
        accepts: impl FnOnce(&ScopeStamp) -> bool,
    ) -> Option<Scoped<SessionsPublication>> {
        let mut inner = self.inner.try_lock().ok()?;
        if !inner.pending || !accepts(&inner.scope) {
            return None;
        }
        inner.pending = false;
        Some(Scoped {
            scope: inner.scope.clone(),
            value: inner.latest.clone(),
        })
    }

    pub fn take_for_snapshot(&self) -> Scoped<SessionsPublication> {
        let mut inner = self.inner.lock_or_recover();
        inner.pending = false;
        Scoped {
            scope: inner.scope.clone(),
            value: inner.latest.clone(),
        }
    }

    /// Reads the latest publication if it matches `accepts`, even if `pending` was already consumed.
    pub(crate) fn snapshot_if(
        &self,
        accepts: impl FnOnce(&ScopeStamp) -> bool,
    ) -> Option<Scoped<SessionsPublication>> {
        let mut inner = self.inner.try_lock().ok()?;
        if !accepts(&inner.scope) {
            return None;
        }
        inner.pending = false;
        Some(Scoped {
            scope: inner.scope.clone(),
            value: inner.latest.clone(),
        })
    }

    pub fn snapshot(&self) -> Scoped<SessionsPublication> {
        let inner = self.inner.lock_or_recover();
        Scoped {
            scope: inner.scope.clone(),
            value: inner.latest.clone(),
        }
    }
}
