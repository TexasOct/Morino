//! The window's session projection.
//!
//! Sessions owns how a publication lands and which rows a window has already
//! folded. The client renders the result and never holds a session field
//! itself, so a publication cannot leave a frozen copy behind in the window
//! model.

use std::collections::HashMap;

use nsh_core::prelude::*;
use octarium_api::SessionKey;
use octarium_domain::workspace::SessionTabLabel;

use crate::{
    controller::mailbox::Watermarks,
    plugin::SessionsPublication,
    reading::{history::projection::HistoryView, row::SessionRow, viewport_cache},
    window::tab::{SavedLabel, SessionTabFacts, SessionTabSnapshot},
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
        let settings = self
            .session_tabs
            .get(key)
            .map(|facts| crate::window::tab::SettingsFacts {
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

/// Reads the window's session projection, tracked, so a renderer recomputes
/// when a publication lands.
pub fn with_store<R>(store: Signal<SessionsStore>, read: impl FnOnce(&SessionsStore) -> R) -> R {
    store.with(read)
}

/// Reads the session projection without subscribing the caller.
pub fn with_store_untracked<R>(
    store: Signal<SessionsStore>,
    read: impl FnOnce(&SessionsStore) -> R,
) -> R {
    store.with_untracked(read)
}

/// Writes the session projection without a publication.
///
/// Restore, fixture and test paths use this to stage rows; a frame never does,
/// because only the plugin owns a publication's landing rules.
pub fn write(store: Signal<SessionsStore>, update: impl FnOnce(&mut SessionsStore)) {
    store.update(update);
}

/// The published rows, tracked.
pub fn rows(store: Signal<SessionsStore>) -> Vec<SessionRow> {
    with_store(store, |store| store.rows.clone())
}

/// One row, tracked.
pub fn row(store: Signal<SessionsStore>, key: &SessionKey) -> Option<SessionRow> {
    with_store(store, |store| store.row(key).cloned())
}

/// Whether `key` is still published, tracked.
pub fn contains(store: Signal<SessionsStore>, key: &SessionKey) -> bool {
    with_store(store, |store| store.row(key).is_some())
}

/// The published row count, tracked.
pub fn len(store: Signal<SessionsStore>) -> usize {
    with_store(store, |store| store.rows.len())
}

/// Whether no rows are published, tracked.
pub fn is_empty(store: Signal<SessionsStore>) -> bool {
    with_store(store, |store| store.rows.is_empty())
}

/// The processing watermarks, tracked.
pub fn watermarks(store: Signal<SessionsStore>) -> Watermarks {
    with_store(store, |store| store.watermarks)
}

/// The retained history views, tracked.
pub fn history(store: Signal<SessionsStore>) -> HashMap<SessionKey, HistoryView> {
    with_store(store, |store| store.history.clone())
}

/// One retained history view, tracked.
pub fn history_view(store: Signal<SessionsStore>, key: &SessionKey) -> Option<HistoryView> {
    with_store(store, |store| store.history.get(key).cloned())
}

/// The per-key tab facts, tracked.
pub fn session_tabs(store: Signal<SessionsStore>) -> HashMap<SessionKey, SessionTabSnapshot> {
    with_store(store, |store| store.session_tabs.clone())
}

/// The viewport preview cache, tracked.
pub fn previews(store: Signal<SessionsStore>) -> viewport_cache::Previews {
    with_store(store, |store| store.viewport_previews.clone())
}

/// The viewport handoff cache, tracked.
pub fn handoffs(store: Signal<SessionsStore>) -> viewport_cache::Handoffs {
    with_store(store, |store| store.viewport_handoffs.clone())
}

/// The open creation submission, tracked.
pub fn creating(store: Signal<SessionsStore>) -> Option<u64> {
    with_store(store, |store| store.creating)
}

/// The latest created session, tracked.
pub fn created(store: Signal<SessionsStore>) -> Option<(u64, SessionKey)> {
    with_store(store, |store| store.created.clone())
}

/// The latest settled creation submission, tracked.
pub fn creation_settled(store: Signal<SessionsStore>) -> u64 {
    with_store(store, |store| store.creation_settled)
}

/// The facts one session tab merges, tracked.
pub fn tab_facts(
    store: Signal<SessionsStore>,
    key: &SessionKey,
    cached: Option<&SessionTabLabel>,
) -> SessionTabFacts {
    with_store(store, |store| store.tab_facts(key, cached))
}

/// The merged title and agent mark one session tab shows, tracked.
pub fn tab_label(
    store: Signal<SessionsStore>,
    key: &SessionKey,
    cached: Option<&SessionTabLabel>,
) -> (String, Option<&'static octarium_ui_kit::brand::AgentMark>) {
    tab_facts(store, key, cached).merged()
}

/// Takes a publication's diagnostic, so the window shows it once.
pub fn take_error(store: Signal<SessionsStore>) -> Option<String> {
    let mut error = None;
    store.update(|store| error = store.error.take());
    error
}
