//! The window's Git projection.
//!
//! The store owns how a publication lands, so the client renders it without
//! interpreting Git data and without holding the Git fields itself. Only this
//! crate names [`GitStore`]: it hands the window a factory and reads the slot
//! back for the client's renderers.

use std::collections::HashMap;

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_ui_plugin::slot::{StoreSlot, StoreSlotFactory, StoreSlots};

use crate::{
    plugin::GitPublication,
    reader::{GitScope, GitView, WorkspaceGitSummary},
};

#[derive(Clone, Default, PartialEq)]
pub struct GitStore {
    pub view: GitView,
    /// One summary per workspace, published with every frame.
    pub summaries: HashMap<WorkspaceKey, WorkspaceGitSummary>,
}

impl GitStore {
    pub fn apply_snapshot(&mut self, publication: GitPublication) {
        self.view = publication.view;
        self.summaries = publication.summaries;
    }

    /// A frame publication may be stale for the view, but it always carries the
    /// current per-workspace summaries.
    pub fn apply_frame(&mut self, publication: GitPublication, accept_view: bool) {
        if accept_view {
            self.view = publication.view;
        }
        self.summaries = publication.summaries;
    }
}

/// The window's Git slot: the store's own signal, created under the window's
/// owner so no reactively owned value crosses into a `Send + Sync` handle.
#[derive(Clone, Copy)]
pub(crate) struct GitSlot {
    store: Signal<GitStore>,
}

impl GitSlot {
    fn with<R>(&self, read: impl FnOnce(&GitStore) -> R) -> R {
        self.store.with(read)
    }

    fn with_untracked<R>(&self, read: impl FnOnce(&GitStore) -> R) -> R {
        self.store.with_untracked(read)
    }

    pub(crate) fn write(&self, update: impl FnOnce(&mut GitStore)) {
        self.store.update(update);
    }
}

/// Supplies the Git slot to the window that registers the Git plugin.
pub(crate) struct GitSlotFactory;

impl StoreSlotFactory for GitSlotFactory {
    fn create(&self) -> Box<dyn StoreSlot> {
        Box::new(GitSlot {
            store: signal(GitStore::default()),
        })
    }
}

pub(crate) fn slot(slots: &StoreSlots) -> Option<GitSlot> {
    slots.get::<GitSlot>().copied()
}

/// Reads the window's Git projection, tracked, so a renderer recomputes when a
/// publication lands. `None` when the window registered no Git slot.
pub fn with_store<R>(slots: &StoreSlots, read: impl FnOnce(&GitStore) -> R) -> Option<R> {
    slot(slots).map(|slot| slot.with(read))
}

/// Reads the Git projection without subscribing the caller.
pub fn with_store_untracked<R>(slots: &StoreSlots, read: impl FnOnce(&GitStore) -> R) -> Option<R> {
    slot(slots).map(|slot| slot.with_untracked(read))
}

/// Writes the window's Git projection without a publication.
///
/// Restore and tests set a scope or a summary through this; a frame never does,
/// because only the plugin owns a publication's landing rules.
pub fn write(slots: &StoreSlots, update: impl FnOnce(&mut GitStore)) {
    if let Some(slot) = slot(slots) {
        slot.write(update);
    }
}

/// The window's Git view, tracked, for a body that renders the whole view.
pub fn view(slots: &StoreSlots) -> GitView {
    with_store(slots, |store| store.view.clone()).unwrap_or_default()
}

/// The workspace whose Git facts the current observation scope owns.
pub fn scope(slots: &StoreSlots) -> Option<GitScope> {
    with_store(slots, |store| store.view.scope.clone()).flatten()
}

/// The current workspace's live summary, when the observation scope still
/// matches it. It falls back to the published per-workspace row in the caller.
pub fn observed_summary(
    slots: &StoreSlots,
    connected: bool,
    request: u64,
    registry_request: Option<u64>,
    selected: Option<&WorkspaceKey>,
    registry_service: Option<&octarium_api::ServiceId>,
) -> Option<(WorkspaceKey, WorkspaceGitSummary)> {
    with_store(slots, |store| {
        store
            .view
            .observed_summary(
                connected,
                request,
                registry_request,
                selected,
                registry_service,
            )
            .map(|(key, summary)| (key.clone(), summary))
    })
    .flatten()
}
