//! Session publication slice and coalescing latest-wins slot.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use octarium_api::SessionKey;
use octarium_sync::PoisonExt;
use octarium_ui_runtime::scope::{ScopeStamp, Scoped};
use tokio::sync::Notify;

use crate::{
    controller::mailbox::Watermarks,
    plugin::invalidations::{self, Invalidations},
    reading::history::projection::HistoryView,
    reading::row::SessionRow,
    reading::viewport_cache,
    window::tab::SessionTabSnapshot,
};

/// Session publication slice consumed by the window model.
#[derive(Clone, Default, PartialEq)]
pub struct SessionsPublication {
    pub watermarks: Watermarks,
    pub sessions: Vec<SessionRow>,
    pub sessions_dirty: Vec<SessionKey>,
    pub sessions_reset: bool,
    pub history: HashMap<SessionKey, HistoryView>,
    pub viewport_previews: viewport_cache::Previews,
    pub viewport_handoffs: viewport_cache::Handoffs,
    pub session_tabs: HashMap<SessionKey, SessionTabSnapshot>,
    pub creating: Option<u64>,
    pub created: Option<(u64, SessionKey)>,
    pub creation_settled: u64,
    pub error: Option<String>,
}

/// Coalescing latest-wins slot that unions dirty session keys across unconsumed publications.
pub struct SessionsSlot {
    inner: Mutex<SessionsSlotInner>,
    ui_wake: Arc<Notify>,
}

#[derive(Default)]
struct SessionsSlotInner {
    scope: ScopeStamp,
    latest: SessionsPublication,
    invalidations: Invalidations,
    pending: bool,
}

impl SessionsSlot {
    pub fn new(ui_wake: Arc<Notify>) -> Self {
        Self {
            inner: Mutex::new(SessionsSlotInner::default()),
            ui_wake,
        }
    }

    pub fn publish(&self, scope: ScopeStamp, mut value: SessionsPublication) {
        let dirty = std::mem::take(&mut value.sessions_dirty);
        let reset = std::mem::take(&mut value.sessions_reset);
        let mut inner = self.inner.lock_or_recover();
        inner.invalidations.record(
            invalidations::Scope {
                request: scope.request,
                service: scope.service.clone(),
                workspace: scope.workspace.clone(),
            },
            dirty,
            reset,
        );
        inner.scope = scope;
        inner.latest = value;
        inner.pending = true;
        drop(inner);
        self.ui_wake.notify_one();
    }

    pub fn try_take(&self) -> Option<Scoped<SessionsPublication>> {
        let mut inner = self.inner.try_lock().ok()?;
        if !inner.pending {
            return None;
        }
        inner.pending = false;
        let (dirty, reset) = inner.invalidations.drain();
        let mut value = inner.latest.clone();
        value.sessions_dirty = dirty;
        value.sessions_reset = reset;
        Some(Scoped {
            scope: inner.scope.clone(),
            value,
        })
    }

    pub fn take_for_snapshot(&self) -> Scoped<SessionsPublication> {
        let mut inner = self.inner.lock_or_recover();
        inner.pending = false;
        let (dirty, reset) = inner.invalidations.drain();
        let mut value = inner.latest.clone();
        value.sessions_dirty = dirty;
        value.sessions_reset = reset;
        Scoped {
            scope: inner.scope.clone(),
            value,
        }
    }

    pub fn snapshot(&self) -> Scoped<SessionsPublication> {
        let inner = self.inner.lock_or_recover();
        Scoped {
            scope: inner.scope.clone(),
            value: inner.latest.clone(),
        }
    }
}
