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
use octarium_ui_plugin::slot::{StoreSlot, StoreSlotFactory, StoreSlots};

use crate::{
    controller::mailbox::Watermarks,
    plugin::SessionsPublication,
    reading::{history::projection::HistoryView, row::SessionRow, viewport_cache},
    window::tab::{SavedLabel, SessionTabFacts, SessionTabSnapshot},
};

/// The window's session projection.
#[derive(Clone, Default, PartialEq)]
pub struct SessionsStore {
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

/// The window's session slot: the store's own signal, created under the
/// window's owner so no reactively owned value crosses into a `Send + Sync`
/// handle.
#[derive(Clone, Copy)]
pub(crate) struct SessionsSlot {
    store: Signal<SessionsStore>,
}

impl SessionsSlot {
    fn with<R>(&self, read: impl FnOnce(&SessionsStore) -> R) -> R {
        self.store.with(read)
    }

    fn with_untracked<R>(&self, read: impl FnOnce(&SessionsStore) -> R) -> R {
        self.store.with_untracked(read)
    }

    pub(crate) fn write(&self, update: impl FnOnce(&mut SessionsStore)) {
        self.store.update(update);
    }
}

/// Supplies the session slot to the window that registers the Sessions plugin.
pub(crate) struct SessionsSlotFactory;

impl StoreSlotFactory for SessionsSlotFactory {
    fn create(&self) -> Box<dyn StoreSlot> {
        Box::new(SessionsSlot {
            store: signal(SessionsStore::default()),
        })
    }
}

pub(crate) fn slot(slots: &StoreSlots) -> Option<SessionsSlot> {
    slots.get::<SessionsSlot>().copied()
}

/// Reads the window's session projection, tracked, so a renderer recomputes
/// when a publication lands.
pub fn with_store<R>(slots: &StoreSlots, read: impl FnOnce(&SessionsStore) -> R) -> Option<R> {
    slot(slots).map(|slot| slot.with(read))
}

/// Reads the session projection without subscribing the caller.
pub fn with_store_untracked<R>(
    slots: &StoreSlots,
    read: impl FnOnce(&SessionsStore) -> R,
) -> Option<R> {
    slot(slots).map(|slot| slot.with_untracked(read))
}

/// Writes the session projection without a publication.
///
/// Restore, fixture and test paths use this to stage rows; a frame never does,
/// because only the plugin owns a publication's landing rules.
pub fn write(slots: &StoreSlots, update: impl FnOnce(&mut SessionsStore)) {
    if let Some(slot) = slot(slots) {
        slot.write(update);
    }
}

/// The published rows, tracked.
pub fn rows(slots: &StoreSlots) -> Vec<SessionRow> {
    with_store(slots, |store| store.rows.clone()).unwrap_or_default()
}

/// One row, tracked.
pub fn row(slots: &StoreSlots, key: &SessionKey) -> Option<SessionRow> {
    with_store(slots, |store| store.row(key).cloned()).flatten()
}

/// Whether `key` is still published, tracked.
pub fn contains(slots: &StoreSlots, key: &SessionKey) -> bool {
    with_store(slots, |store| store.row(key).is_some()).unwrap_or(false)
}

/// The published row count, tracked.
pub fn len(slots: &StoreSlots) -> usize {
    with_store(slots, |store| store.rows.len()).unwrap_or(0)
}

/// Whether no rows are published, tracked.
pub fn is_empty(slots: &StoreSlots) -> bool {
    with_store(slots, |store| store.rows.is_empty()).unwrap_or(true)
}

/// The processing watermarks, tracked.
pub fn watermarks(slots: &StoreSlots) -> Watermarks {
    with_store(slots, |store| store.watermarks).unwrap_or_default()
}

/// The retained history views, tracked.
pub fn history(slots: &StoreSlots) -> HashMap<SessionKey, HistoryView> {
    with_store(slots, |store| store.history.clone()).unwrap_or_default()
}

/// One retained history view, tracked.
pub fn history_view(slots: &StoreSlots, key: &SessionKey) -> Option<HistoryView> {
    with_store(slots, |store| store.history.get(key).cloned()).flatten()
}

/// The per-key tab facts, tracked.
pub fn session_tabs(slots: &StoreSlots) -> HashMap<SessionKey, SessionTabSnapshot> {
    with_store(slots, |store| store.session_tabs.clone()).unwrap_or_default()
}

/// The viewport preview cache, tracked.
pub fn previews(slots: &StoreSlots) -> viewport_cache::Previews {
    with_store(slots, |store| store.viewport_previews.clone()).unwrap_or_default()
}

/// The viewport handoff cache, tracked.
pub fn handoffs(slots: &StoreSlots) -> viewport_cache::Handoffs {
    with_store(slots, |store| store.viewport_handoffs.clone()).unwrap_or_default()
}

/// The open creation submission, tracked.
pub fn creating(slots: &StoreSlots) -> Option<u64> {
    with_store(slots, |store| store.creating).flatten()
}

/// The latest created session, tracked.
pub fn created(slots: &StoreSlots) -> Option<(u64, SessionKey)> {
    with_store(slots, |store| store.created.clone()).flatten()
}

/// The latest settled creation submission, tracked.
pub fn creation_settled(slots: &StoreSlots) -> u64 {
    with_store(slots, |store| store.creation_settled).unwrap_or(0)
}

/// The facts one session tab merges, tracked.
pub fn tab_facts(
    slots: &StoreSlots,
    key: &SessionKey,
    cached: Option<&SessionTabLabel>,
) -> Option<SessionTabFacts> {
    with_store(slots, |store| store.tab_facts(key, cached))
}

/// The merged title and agent mark one session tab shows, tracked.
pub fn tab_label(
    slots: &StoreSlots,
    key: &SessionKey,
    cached: Option<&SessionTabLabel>,
) -> Option<(String, Option<&'static octarium_ui_theme::brand::AgentMark>)> {
    tab_facts(slots, key, cached).map(|facts| facts.merged())
}

/// Takes a publication's diagnostic, so the window shows it once.
pub fn take_error(slots: &StoreSlots) -> Option<String> {
    let slot = slot(slots)?;
    let mut error = None;
    slot.write(|store| error = store.error.take());
    error
}
