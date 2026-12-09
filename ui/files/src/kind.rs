//! The Files Dock kind, published by its feature crate.
//!
//! The window hands the kind a typed host on demand; this crate owns what
//! selecting, restoring, dragging and closing a file tab means.
use std::any::Any;

use nsh_core::prelude::Memo;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{SessionTabLabels, WorkspacePanelPayload};
use octarium_ui_plugin_wire::KindId;
use octarium_ui_theme::style::StatusLight;
use octarium_ui_window::dock::tabs::DockCopy;
use octarium_ui_window::window::tab::SavedPayload;
use octarium_ui_window::{
    dock::tiling::{Edge, LeafId},
    pane::PaneItem,
    placement::ResourceIdentity,
    window::{
        close::{CloseHandle, CloseKind, CloseOrder, ClosePromptItem},
        tab::{
            PollResult, Preparation, Tab, TabCloseBehavior, TabDragBehavior, TabHost, TabKind,
            UNSUPPORTED_TAB, UnopenedFiles,
        },
    },
};

use crate::{
    view::files::{KIND_ID, NATIVE_BODY, build_tab},
    window::{restore_file_tab, save_file_tab},
};

/// The built-in Files kind.
pub struct FileKind {
    drag: FileDrag,
    close: FileClose,
}

impl Default for FileKind {
    fn default() -> Self {
        Self::new()
    }
}

impl FileKind {
    pub fn new() -> Self {
        Self {
            drag: FileDrag,
            close: FileClose,
        }
    }
}

impl TabKind for FileKind {
    fn id(&self) -> KindId {
        KIND_ID
    }

    fn tab<'a>(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &'a PaneItem,
        status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Tab + 'a>> {
        let facts = (ops.presentation.presentation)(host, &KIND_ID, item, status, copy)?;
        build_tab(item.identity(), Some(facts))
    }

    fn native_body(&self) -> Option<&'static str> {
        NATIVE_BODY
    }

    fn select(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
    ) {
        (ops.selection.select)(host, &KIND_ID, item);
    }

    fn owns_selection(&self) -> bool {
        true
    }

    fn restore_host(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
        workspace: &WorkspaceKey,
    ) {
        (ops.selection.restore_host)(host, &KIND_ID, item, workspace);
    }

    fn pre_close(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
    ) -> bool {
        (ops.close.unopened)(host, &KIND_ID, item)
    }

    fn blocks_navigation(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
    ) -> bool {
        (ops.selection.blocks_navigation)(host, &KIND_ID)
    }

    fn drag(&self) -> Option<&dyn TabDragBehavior> {
        Some(&self.drag)
    }

    fn close(&self) -> Option<&dyn TabCloseBehavior> {
        Some(&self.close)
    }

    fn save(
        &self,
        _host: &dyn TabHost,
        _ops: &octarium_ui_window::window::tab::TabOps,
        _workspace: &WorkspaceKey,
        item: &PaneItem,
        _labels: &mut SessionTabLabels,
    ) -> Option<SavedPayload> {
        save_file_tab(item).map(SavedPayload::Known)
    }

    fn accepts(&self, payload: &WorkspacePanelPayload) -> bool {
        matches!(payload, WorkspacePanelPayload::File(_))
    }

    fn restore(
        &self,
        _host: &dyn TabHost,
        _ops: &octarium_ui_window::window::tab::TabOps,
        workspace: &WorkspaceKey,
        payload: WorkspacePanelPayload,
        unopened: &mut UnopenedFiles,
    ) -> Result<PaneItem, String> {
        restore_file_tab(workspace, payload, unopened).ok_or_else(|| UNSUPPORTED_TAB.to_owned())
    }

    fn resource(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
    ) -> Option<ResourceIdentity> {
        (ops.resource.resource)(host, &KIND_ID, item)
    }

    fn carries_resource(&self) -> bool {
        true
    }

    fn owns_resource(&self, item: &PaneItem, identity: &ResourceIdentity) -> bool {
        matches!(identity, ResourceIdentity::File { file, .. } if item.as_file() == Some(file))
    }
}

struct FileDrag;

impl TabDragBehavior for FileDrag {
    fn prepare(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        capture: &dyn Any,
        target: LeafId,
        edge: Option<Edge>,
        index: Option<usize>,
    ) -> Preparation {
        (ops.drag.prepare)(host, &KIND_ID, capture, target, edge, index)
    }

    fn poll(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        pending: &dyn Any,
        capture: &dyn Any,
    ) -> PollResult {
        (ops.drag.poll)(host, &KIND_ID, pending, capture)
    }

    fn identity(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
        workspace: &WorkspaceKey,
    ) -> Option<ResourceIdentity> {
        (ops.drag.identity)(host, &KIND_ID, item, workspace)
    }

    fn authority(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        _item: &PaneItem,
        workspace: &WorkspaceKey,
    ) -> Option<std::sync::Arc<dyn Any>> {
        (ops.drag.authority)(host, &KIND_ID, _item, workspace)
    }

    fn authority_is_current(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        capture: &dyn Any,
    ) -> bool {
        (ops.drag.authority_is_current)(host, &KIND_ID, capture)
    }
}

struct FileClose;

impl TabCloseBehavior for FileClose {
    fn requirement(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
    ) -> CloseKind {
        (ops.close.requirement)(host, &KIND_ID, item)
    }

    fn summary(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        pane: Option<&[PaneItem]>,
    ) -> Option<ClosePromptItem> {
        (ops.close.summary)(host, &KIND_ID, pane)
    }

    fn admit(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String> {
        (ops.close.admit)(host, &KIND_ID, id, workspace, identity)
    }

    fn confirms(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        identity: &ResourceIdentity,
    ) -> bool {
        (ops.close.confirms)(host, &KIND_ID, identity)
    }

    fn order(&self) -> CloseOrder {
        CloseOrder::Decision
    }
}

#[cfg(test)]
mod tests {
    use octarium_domain::workspace::{WorkspaceFileId, WorkspacePanelPayload};
    use octarium_ui_window::window::tab::TabKind;

    use super::*;

    fn kind() -> FileKind {
        FileKind::new()
    }

    #[test]
    fn files_payloads_belong_to_this_kind() {
        let file = WorkspaceFileId::from_absolute_path("/project/src/main.rs").expect("file");
        let payload = save_file_tab(&PaneItem::file(file.clone())).expect("payload");
        assert!(kind().accepts(&payload));
        assert!(!kind().accepts(&WorkspacePanelPayload::Git));
        assert_eq!(kind().native_body(), NATIVE_BODY);
    }

    #[test]
    fn a_file_tab_owns_only_its_own_incarnation() {
        let file = WorkspaceFileId::from_absolute_path("/project/src/main.rs").expect("file");
        let item = PaneItem::file(file.clone());
        assert!(kind().owns_resource(
            &item,
            &ResourceIdentity::File {
                file,
                incarnation: 3,
            }
        ));
        assert!(!kind().owns_resource(
            &item,
            &ResourceIdentity::Dock {
                kind: KindId::from_static("git"),
                key: "x".into(),
            }
        ));
    }
}
