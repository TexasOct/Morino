//! The window's Files projection.
//!
//! Files owns how a publication lands and which file its editor shows, so the
//! client renders the result without holding the fields itself. Only this crate
//! names [`FilesStore`]: it hands the window a factory, writes the slot from its
//! plugin, and reads it back for the client's renderers and drag authority.

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_plugin::slot::{StoreSlot, StoreSlotFactory, StoreSlots};

use crate::{browser::FilesView, plugin::FilesPublication, view::FilesModel};

#[derive(Clone, Default, PartialEq)]
pub struct FilesStore {
    pub view: FilesView,
    /// The selected workspace's active canonical file, as the editor reports it.
    pub active_file: Option<WorkspaceFileId>,
    /// File-input composition pin; the desktop composer and the window share it.
    pub composing: bool,
    /// A publication's editor diagnostic, drained by the window once.
    pub error: Option<String>,
}

impl FilesStore {
    pub fn apply_snapshot(&mut self, publication: FilesPublication) {
        self.view = publication.view;
        if self.error.is_none() {
            self.error = publication.editor_error;
        }
    }

    /// A frame publication may be stale for the view but never for ergonomics;
    /// the caller decides whether to hand it over at all.
    pub fn apply_frame(&mut self, publication: FilesPublication) {
        self.view = publication.view;
        if let Some(error) = publication.editor_error {
            self.error = Some(error);
        }
    }

    pub fn apply_window_state(&mut self, active_file: Option<WorkspaceFileId>, composing: bool) {
        self.active_file = active_file;
        self.composing = composing;
    }

    pub fn set_composing(&mut self, composing: bool) {
        self.composing = composing;
    }
}

/// The window's Files slot: the store's own signal, created under the window's
/// owner so no reactively owned value crosses into a `Send + Sync` handle.
#[derive(Clone, Copy)]
pub(crate) struct FilesSlot {
    store: Signal<FilesStore>,
}

impl FilesSlot {
    pub(crate) fn with<R>(&self, read: impl FnOnce(&FilesStore) -> R) -> R {
        self.store.with(read)
    }

    fn with_untracked<R>(&self, read: impl FnOnce(&FilesStore) -> R) -> R {
        self.store.with_untracked(read)
    }

    pub(crate) fn write(&self, update: impl FnOnce(&mut FilesStore)) {
        self.store.update(update);
    }

    fn write_and_take<R>(&self, update: impl FnOnce(&mut FilesStore) -> R) -> Option<R> {
        let mut result = None;
        self.store.update(|store| result = Some(update(store)));
        result
    }
}

/// Supplies the Files slot to the window that registers the Files plugin.
pub(crate) struct FilesSlotFactory;

impl StoreSlotFactory for FilesSlotFactory {
    fn create(&self) -> Box<dyn StoreSlot> {
        Box::new(FilesSlot {
            store: signal(FilesStore::default()),
        })
    }
}

pub(crate) fn slot(slots: &StoreSlots) -> Option<FilesSlot> {
    slots.get::<FilesSlot>().copied()
}

/// Reads the window's Files projection, tracked, so a renderer recomputes when
/// a publication lands.
pub fn with_store<R>(slots: &StoreSlots, read: impl FnOnce(&FilesStore) -> R) -> Option<R> {
    slot(slots).map(|slot| slot.with(read))
}

/// Reads the Files projection without subscribing the caller.
pub fn with_store_untracked<R>(
    slots: &StoreSlots,
    read: impl FnOnce(&FilesStore) -> R,
) -> Option<R> {
    slot(slots).map(|slot| slot.with_untracked(read))
}

/// Writes the window's Files projection without a publication.
///
/// Restore and tests set the active file or composition through this; a frame
/// never does, because only the plugin owns a publication's landing rules.
pub fn write(slots: &StoreSlots, update: impl FnOnce(&mut FilesStore)) {
    if let Some(slot) = slot(slots) {
        slot.write(update);
    }
}

/// The observed tree projection, tracked.
pub fn view(slots: &StoreSlots) -> FilesView {
    with_store(slots, |store| store.view.clone()).unwrap_or_default()
}

/// The scope the tree was published for, tracked.
pub fn scope(slots: &StoreSlots) -> Option<crate::browser::FilesScope> {
    with_store(slots, |store| store.view.scope.clone()).flatten()
}

/// Whether the tree was published for exactly `scope`.
pub fn scope_is_current(slots: &StoreSlots, scope: &crate::browser::FilesScope) -> bool {
    with_store(slots, |store| store.view.scope.as_ref() == Some(scope)).unwrap_or(false)
}

/// The active canonical file, tracked.
pub fn active_file(slots: &StoreSlots) -> Option<WorkspaceFileId> {
    with_store(slots, |store| store.active_file.clone()).flatten()
}

/// Takes a publication's editor diagnostic, so the window shows it once.
pub fn take_error(slots: &StoreSlots) -> Option<String> {
    slot(slots).and_then(|slot| slot.write_and_take(|store| store.error.take()).flatten())
}

/// Whether file input is composing, tracked.
pub fn composing(slots: &StoreSlots) -> bool {
    with_store(slots, |store| store.composing).unwrap_or(false)
}

/// Every fact one Files render needs, captured once per publication.
///
/// The view port still receives one value with an inline [`FilesView`], because
/// a render reads the tree many times per frame; the client builds this once
/// from its model facts and the store instead of the model owning the tree.
#[derive(Clone, Default, PartialEq)]
pub struct FilesSnapshot {
    pub request: u64,
    pub connected: bool,
    pub selected: Option<WorkspaceKey>,
    pub files: FilesView,
    pub active_file: Option<WorkspaceFileId>,
    pub composing: bool,
}

impl FilesModel for FilesSnapshot {
    fn request(&self) -> u64 {
        self.request
    }

    fn connected(&self) -> bool {
        self.connected
    }

    fn selected(&self) -> Option<&WorkspaceKey> {
        self.selected.as_ref()
    }

    fn files(&self) -> &FilesView {
        &self.files
    }

    fn active_file(&self) -> Option<&WorkspaceFileId> {
        self.active_file.as_ref()
    }

    fn files_composing(&self) -> bool {
        self.composing
    }
}

/// The render subject for a Files surface: this frame's host facts plus the
/// window's store. Tracked on both, so a render follows either source.
pub fn snapshot(
    slots: &StoreSlots,
    request: u64,
    connected: bool,
    selected: Option<&WorkspaceKey>,
) -> FilesSnapshot {
    with_store(slots, |store| FilesSnapshot {
        request,
        connected,
        selected: selected.cloned(),
        files: store.view.clone(),
        active_file: store.active_file.clone(),
        composing: store.composing,
    })
    .unwrap_or(FilesSnapshot {
        request,
        connected,
        selected: selected.cloned(),
        ..FilesSnapshot::default()
    })
}
