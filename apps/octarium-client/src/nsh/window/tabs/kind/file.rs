//! Files: selection, the restored editor host, drag preparation and logical
//! close of an unopened file.
use std::any::Any;

use octarium_api::WorkspaceKey;
use octarium_ui_window::{
    dock::tiling::{Edge, LeafId},
    pane::PaneItem,
    placement::ResourceIdentity,
    window::{
        close::{CloseHandle, CloseKind, CloseOrder, ClosePromptItem},
        tab::{PollResult, Preparation, Tab, TabCloseBehavior, TabDragBehavior, TabHost, TabKind},
    },
};

use crate::nsh::window::{
    drag::Capture,
    tabs::{
        client,
        close::{self, registered},
        drag as drag_behavior, restore, unsupported_close,
    },
};

/// The built-in Files kind.
pub(super) struct File;

impl TabKind for File {
    fn id(&self) -> &'static str {
        octarium_ui_files::view::files::KIND.id()
    }

    fn tab<'a>(
        &self,
        identity: &'a dyn Any,
        host: Option<Box<dyn Any>>,
    ) -> Option<Box<dyn Tab + 'a>> {
        octarium_ui_files::view::files::KIND.tab(identity, host)
    }

    fn native_body(&self) -> Option<&'static str> {
        octarium_ui_files::view::files::KIND.native_body()
    }

    fn select(&self, host: &dyn TabHost, item: &PaneItem) {
        let Some(state) = client(host) else {
            return;
        };
        let Some(file) = item.as_file().cloned() else {
            return;
        };
        state.select_file(file);
    }

    fn owns_selection(&self) -> bool {
        true
    }

    fn restore_host(&self, host: &dyn TabHost, item: &PaneItem, workspace: &WorkspaceKey) {
        if let Some(state) = client(host) {
            restore::file_host(state, item, workspace);
        }
    }

    fn pre_close(&self, host: &dyn TabHost, item: &PaneItem) -> bool {
        client(host).is_some_and(|state| close::unopened_file(state, item))
    }

    fn blocks_navigation(&self, host: &dyn TabHost) -> bool {
        client(host).is_some_and(|state| {
            let files = state.files_window();
            files.composing.get() || files.activating.get()
        })
    }

    fn drag(&self) -> Option<&dyn TabDragBehavior> {
        Some(&FILE_DRAG)
    }

    fn close(&self) -> Option<&dyn TabCloseBehavior> {
        Some(&FILE_CLOSE)
    }
}

static FILE_DRAG: FileDrag = FileDrag;
static FILE_CLOSE: FileClose = FileClose;

struct FileDrag;

impl TabDragBehavior for FileDrag {
    fn prepare(
        &self,
        host: &dyn TabHost,
        capture: &dyn Any,
        target: LeafId,
        edge: Option<Edge>,
        index: Option<usize>,
    ) -> Preparation {
        let (Some(state), Some(capture)) = (client(host), capture.downcast_ref::<Capture>()) else {
            return Preparation::Refused;
        };
        drag_behavior::file_prepare(state, capture, target, edge, index)
    }

    fn poll(&self, host: &dyn TabHost, pending: &dyn Any, capture: &dyn Any) -> PollResult {
        let (Some(state), Some(capture)) = (client(host), capture.downcast_ref::<Capture>()) else {
            return PollResult::Failed("File activation state mismatch".into());
        };
        drag_behavior::file_poll(state, pending, capture)
    }

    fn identity(
        &self,
        host: &dyn TabHost,
        item: &PaneItem,
        workspace: &WorkspaceKey,
    ) -> Option<ResourceIdentity> {
        let state = client(host)?;
        state
            .model
            .with(|model| drag_behavior::file_identity(state, model, item, workspace))
    }
}

struct FileClose;

impl TabCloseBehavior for FileClose {
    fn requirement(&self, host: &dyn TabHost, item: &PaneItem) -> CloseKind {
        client(host).map_or(CloseKind::Direct, |state| {
            registered::file_requirement(state, item)
        })
    }

    fn summary(&self, host: &dyn TabHost, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
        registered::file_summary(client(host)?, pane)
    }

    fn admit(
        &self,
        host: &dyn TabHost,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String> {
        let state = client(host).ok_or_else(unsupported_close)?;
        let connection = state.connection.as_ref().ok_or_else(unsupported_close)?;
        registered::admit_file(connection, id, workspace, identity)
    }

    fn confirms(&self, host: &dyn TabHost, identity: &ResourceIdentity) -> bool {
        let Some(state) = client(host) else {
            return false;
        };
        state
            .model
            .with_untracked(|model| registered::confirms_file(state, model, identity))
    }

    fn order(&self) -> CloseOrder {
        CloseOrder::Decision
    }
}
