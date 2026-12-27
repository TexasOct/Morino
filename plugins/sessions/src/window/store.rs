//! The window's session projection.
//!
//! Sessions owns how a publication lands and which rows a window has already
//! folded. The client renders the result and never holds a session field
//! itself, so a publication cannot leave a frozen copy behind in the window
//! model.

use std::collections::HashMap;

use morino_api::SessionKey;
use morino_domain::workspace::SessionTabLabel;
use nsh_core::prelude::*;

use crate::{
    controller::mailbox::Watermarks,
    plugin::SessionsPublication,
    reading::{history::projection::HistoryView, row::SessionRow, viewport_cache},
    window::tab::{SavedLabel, SessionTabFacts, SessionTabSnapshot, SettingsFacts},
};

/// The window's session projection.
#[derive(Clone, Default, PartialEq)]
pub struct SessionsStore {
    /// True once an authoritative `BackendSnapshot` has landed for the active
    /// scope, so missing session tabs represent closed sessions rather than
    /// cold connect/reconnect lag.
    pub snapshot_ready: bool,
    /// The assembled rows, in the order the dock and the activity fold read.
    pub rows: Vec<SessionRow>,
    pub watermarks: Watermarks,
    pub history: HashMap<SessionKey, HistoryView>,
    pub viewport_previews: viewport_cache::Previews,
    pub viewport_handoffs: viewport_cache::Handoffs,
    /// Per-key tab facts: agent, history loading, completion and unread.
    pub session_tabs: HashMap<SessionKey, SessionTabSnapshot>,
    /// The submission whose CreateSession request is still open.
    pub creating: Option<u64>,
    /// The latest created session and the submission that asked for it.
    pub created: Option<(u64, SessionKey)>,
    /// The latest submission the worker settled: refused, created or failed.
    pub creation_settled: u64,
    /// A publication's diagnostic, drained by the window once.
    pub error: Option<String>,
}

impl SessionsStore {
    /// Lands one publication.
    ///
    /// There is no dirty list to keep: a reader folds change per key from the
    /// rows and tab facts it already observed, and the row set here is the
    /// authority for what still exists.
    pub fn apply(&mut self, publication: SessionsPublication, preserve_error: bool) {
        let SessionsPublication {
            snapshot_ready,
            watermarks,
            sessions,
            history,
            viewport_previews,
            viewport_handoffs,
            session_tabs,
            creating,
            created,
            creation_settled,
            error,
        } = publication;
        self.snapshot_ready = snapshot_ready;
        self.watermarks = watermarks;
        self.rows = sessions;
        self.history = history;
        self.viewport_previews = viewport_previews;
        self.viewport_handoffs = viewport_handoffs;
        self.session_tabs = session_tabs;
        self.creating = creating;
        self.created = created;
        self.creation_settled = creation_settled;
        if preserve_error {
            if self.error.is_none() {
                self.error = error;
            }
        } else if error.is_some() {
            self.error = error;
        }
    }

    /// The one row for `key`, when it is still published.
    pub fn row(&self, key: &SessionKey) -> Option<&SessionRow> {
        self.rows.iter().find(|row| &row.key == key)
    }

    /// The exact facts one session tab merges: an observed row wins until it
    /// loads history, and a saved label carries a cold or unnamed session.
    pub fn tab_facts(&self, key: &SessionKey, cached: Option<&SessionTabLabel>) -> SessionTabFacts {
        let settings = self.session_tabs.get(key).map(|facts| SettingsFacts {
            agent: facts.settings_agent.clone(),
            history_loading: facts.history_loading,
        });
        SessionTabFacts::from_host(
            self.row(key).map(|row| row.title.clone()),
            settings,
            cached.map(|label| SavedLabel {
                title: label.title.clone(),
                agent: label.agent,
            }),
        )
    }
}

/// The published rows, tracked.
pub fn rows(store: Signal<SessionsStore>) -> Vec<SessionRow> {
    store.with(|store| store.rows.clone())
}

/// The per-key tab facts, tracked.
pub fn session_tabs(store: Signal<SessionsStore>) -> HashMap<SessionKey, SessionTabSnapshot> {
    store.with(|store| store.session_tabs.clone())
}
