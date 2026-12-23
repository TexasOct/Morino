//! Client-owned per-file viewer presentation: mode and scroll offsets.
//!
//! Changes are kept locally and flushed through the host store; scroll events
//! only mark the state dirty so the rendering loop never performs disk IO.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_core::store::{FileViewMode, FileViewState, ScrollOffset};

use crate::runtime::FileViewStateStore;

#[derive(Clone)]
pub(super) struct ViewState {
    state: Rc<RefCell<FileViewState>>,
    dirty: Rc<Cell<bool>>,
    store: Option<Arc<dyn FileViewStateStore>>,
    workspace: WorkspaceKey,
    file: WorkspaceFileId,
}

impl ViewState {
    pub(super) fn load(
        store: Option<Arc<dyn FileViewStateStore>>,
        workspace: WorkspaceKey,
        file: WorkspaceFileId,
    ) -> Self {
        let mut state = store
            .as_ref()
            .and_then(|store| store.load(&workspace, &file))
            .unwrap_or_default();
        state.source_scroll = ScrollOffset::new(state.source_scroll.x, state.source_scroll.y);
        state.preview_scroll = ScrollOffset::new(state.preview_scroll.x, state.preview_scroll.y);
        Self {
            state: Rc::new(RefCell::new(state)),
            dirty: Rc::new(Cell::new(false)),
            store,
            workspace,
            file,
        }
    }

    pub(super) fn persisted(&self) -> bool {
        self.store.is_some()
    }

    pub(super) fn snapshot(&self) -> FileViewState {
        self.state.borrow().clone()
    }

    pub(super) fn source_scroll(&self) -> ScrollOffset {
        self.state.borrow().source_scroll
    }

    pub(super) fn preview_scroll(&self) -> ScrollOffset {
        self.state.borrow().preview_scroll
    }

    pub(super) fn set_mode(&self, mode: FileViewMode) {
        if self.state.borrow().mode == mode {
            return;
        }
        self.state.borrow_mut().mode = mode;
        if self.store.is_some() {
            self.dirty.set(true);
            self.flush();
        }
    }

    pub(super) fn set_source_scroll(&self, offset: ScrollOffset) {
        let offset = ScrollOffset::new(offset.x, offset.y);
        if self.state.borrow().source_scroll == offset {
            return;
        }
        self.state.borrow_mut().source_scroll = offset;
        if self.store.is_some() {
            self.dirty.set(true);
        }
    }

    pub(super) fn set_preview_scroll(&self, offset: ScrollOffset) {
        let offset = ScrollOffset::new(offset.x, offset.y);
        if self.state.borrow().preview_scroll == offset {
            return;
        }
        self.state.borrow_mut().preview_scroll = offset;
        if self.store.is_some() {
            self.dirty.set(true);
        }
    }

    pub(super) fn flush_if_dirty(&self) {
        if self.dirty.get() {
            self.flush();
        }
    }

    pub(super) fn flush(&self) {
        if !self.dirty.replace(false) {
            return;
        }
        let Some(store) = &self.store else {
            return;
        };
        let _ = store.save(&self.workspace, &self.file, self.state.borrow().clone());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;

    use super::*;

    #[derive(Default)]
    struct FakeStore {
        initial: Mutex<Option<FileViewState>>,
        saved: Mutex<Vec<FileViewState>>,
    }

    impl FileViewStateStore for FakeStore {
        fn load(&self, _: &WorkspaceKey, _: &WorkspaceFileId) -> Option<FileViewState> {
            self.initial.lock().unwrap().clone()
        }

        fn save(
            &self,
            _: &WorkspaceKey,
            _: &WorkspaceFileId,
            state: FileViewState,
        ) -> Result<(), String> {
            self.saved.lock().unwrap().push(state);
            Ok(())
        }
    }

    fn key() -> (WorkspaceKey, WorkspaceFileId) {
        (
            WorkspaceKey {
                backend: BackendId::parse("local").unwrap(),
                workspace: WorkspaceId::new(),
            },
            WorkspaceFileId::new("notes.md").unwrap(),
        )
    }

    #[test]
    fn mode_flushes_immediately_and_scrolls_flush_on_the_next_tick() {
        let (workspace, file) = key();
        let store = Arc::new(FakeStore {
            initial: Mutex::new(Some(FileViewState {
                mode: FileViewMode::Preview,
                source_scroll: ScrollOffset::new(-4.0, 80.0),
                preview_scroll: ScrollOffset::new(0.0, 40.0),
            })),
            saved: Mutex::default(),
        });
        let state = ViewState::load(Some(store.clone()), workspace, file);
        assert_eq!(state.snapshot().mode, FileViewMode::Preview);
        assert_eq!(state.source_scroll(), ScrollOffset { x: 0.0, y: 80.0 });
        assert!(store.saved.lock().unwrap().is_empty());

        state.set_source_scroll(ScrollOffset::new(2.0, 120.0));
        assert!(store.saved.lock().unwrap().is_empty());
        state.flush_if_dirty();
        assert_eq!(state.source_scroll(), ScrollOffset { x: 2.0, y: 120.0 });
        let saved = store.saved.lock().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].source_scroll, ScrollOffset { x: 2.0, y: 120.0 });
        drop(saved);

        state.set_preview_scroll(ScrollOffset::new(0.0, 12.0));
        state.set_preview_scroll(ScrollOffset::new(0.0, 12.0));
        assert!(store.saved.lock().unwrap().len() == 1);
        state.flush_if_dirty();
        assert_eq!(store.saved.lock().unwrap().len(), 2);

        state.set_mode(FileViewMode::Source);
        assert_eq!(state.snapshot().mode, FileViewMode::Source);
        assert_eq!(store.saved.lock().unwrap().len(), 3);
        state.set_mode(FileViewMode::Source);
        assert_eq!(store.saved.lock().unwrap().len(), 3);
    }

    #[test]
    fn without_a_store_state_stays_local_and_never_requires_a_writer() {
        let (workspace, file) = key();
        let state = ViewState::load(None, workspace, file);
        assert!(!state.persisted());
        state.set_mode(FileViewMode::Preview);
        state.set_source_scroll(ScrollOffset::new(1.0, 2.0));
        assert_eq!(state.snapshot().mode, FileViewMode::Preview);
        assert_eq!(state.source_scroll(), ScrollOffset { x: 1.0, y: 2.0 });
        state.flush();
    }
}
