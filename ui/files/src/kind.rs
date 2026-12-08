//! The Files Dock kind, published by its feature crate.
//!
//! The window hands the kind a typed host on demand; this crate owns what
//! selecting, restoring, dragging and closing a file tab means.
use std::any::Any;
use std::rc::Rc;

use nsh_core::prelude::Memo;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{SessionTabLabels, WorkspaceFileId, WorkspacePanelPayload};
use octarium_ui_theme::style::StatusLight;
use octarium_ui_window::dock::tabs::DockCopy;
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

/// Window facts and actions the Files tab kind needs.
pub trait FileKindHost {
    /// This tab's presentation facts, as the feature crate defines them.
    fn presentation(
        &self,
        item: &PaneItem,
        status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Any>>;
    fn select_file_tab(&self, file: WorkspaceFileId);
    fn restore_file_host(&self, item: &PaneItem, workspace: &WorkspaceKey);
    fn close_unopened_file(&self, item: &PaneItem) -> bool;
    fn blocks_navigation(&self) -> bool;
    fn prepare_file_drop(
        &self,
        capture: &dyn Any,
        target: LeafId,
        edge: Option<Edge>,
        index: Option<usize>,
    ) -> Preparation;
    fn poll_file_drop(&self, pending: &dyn Any, capture: &dyn Any) -> PollResult;
    /// The editor instance that authorizes moving this tab, when one exists.
    fn file_drag_authority(&self, workspace: &WorkspaceKey) -> Option<std::sync::Arc<dyn Any>>;
    /// Whether a captured authority still matches the live editor and scope.
    fn file_drag_authority_is_current(&self, capture: &dyn Any) -> bool;
    fn file_drop_identity(
        &self,
        item: &PaneItem,
        workspace: &WorkspaceKey,
    ) -> Option<ResourceIdentity>;
    fn file_resource(&self, item: &PaneItem) -> Option<ResourceIdentity>;
    fn file_close_requirement(&self, item: &PaneItem) -> CloseKind;
    fn file_close_summary(&self, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem>;
    fn admit_file_close(
        &self,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String>;
    fn confirms_file_close(&self, identity: &ResourceIdentity) -> bool;
}

type Resolver = Rc<dyn Fn(&dyn TabHost) -> Option<Rc<dyn FileKindHost>>>;

/// The built-in Files kind.
pub struct FileKind {
    host: Resolver,
    drag: FileDrag,
    close: FileClose,
}

impl FileKind {
    pub fn new(resolve: impl Fn(&dyn TabHost) -> Option<Rc<dyn FileKindHost>> + 'static) -> Self {
        let host: Resolver = Rc::new(resolve);
        Self {
            host: host.clone(),
            drag: FileDrag(host.clone()),
            close: FileClose(host),
        }
    }

    fn host(&self, host: &dyn TabHost) -> Option<Rc<dyn FileKindHost>> {
        (self.host)(host)
    }
}

impl TabKind for FileKind {
    fn id(&self) -> &'static str {
        KIND_ID
    }

    fn tab<'a>(
        &self,
        host: &dyn TabHost,
        item: &'a PaneItem,
        status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Tab + 'a>> {
        let facts = self.host(host)?.presentation(item, status, copy)?;
        build_tab(item.identity(), Some(facts))
    }

    fn native_body(&self) -> Option<&'static str> {
        NATIVE_BODY
    }

    fn select(&self, host: &dyn TabHost, item: &PaneItem) {
        let (Some(host), Some(file)) = (self.host(host), item.as_file().cloned()) else {
            return;
        };
        host.select_file_tab(file);
    }

    fn owns_selection(&self) -> bool {
        true
    }

    fn restore_host(&self, host: &dyn TabHost, item: &PaneItem, workspace: &WorkspaceKey) {
        if let Some(host) = self.host(host) {
            host.restore_file_host(item, workspace);
        }
    }

    fn pre_close(&self, host: &dyn TabHost, item: &PaneItem) -> bool {
        self.host(host)
            .is_some_and(|host| host.close_unopened_file(item))
    }

    fn blocks_navigation(&self, host: &dyn TabHost) -> bool {
        self.host(host).is_some_and(|host| host.blocks_navigation())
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
        _workspace: &WorkspaceKey,
        item: &PaneItem,
        _labels: &mut SessionTabLabels,
    ) -> Option<WorkspacePanelPayload> {
        save_file_tab(item)
    }

    fn accepts(&self, payload: &WorkspacePanelPayload) -> bool {
        matches!(payload, WorkspacePanelPayload::File(_))
    }

    fn restore(
        &self,
        _host: &dyn TabHost,
        workspace: &WorkspaceKey,
        payload: WorkspacePanelPayload,
        unopened: &mut UnopenedFiles,
    ) -> Result<PaneItem, String> {
        restore_file_tab(workspace, payload, unopened).ok_or_else(|| UNSUPPORTED_TAB.to_owned())
    }

    fn resource(&self, host: &dyn TabHost, item: &PaneItem) -> Option<ResourceIdentity> {
        self.host(host)?.file_resource(item)
    }

    fn carries_resource(&self) -> bool {
        true
    }

    fn owns_resource(&self, item: &PaneItem, identity: &ResourceIdentity) -> bool {
        matches!(identity, ResourceIdentity::File { file, .. } if item.as_file() == Some(file))
    }
}

struct FileDrag(Resolver);

impl FileDrag {
    fn host(&self, host: &dyn TabHost) -> Option<Rc<dyn FileKindHost>> {
        (self.0)(host)
    }
}

impl TabDragBehavior for FileDrag {
    fn prepare(
        &self,
        host: &dyn TabHost,
        capture: &dyn Any,
        target: LeafId,
        edge: Option<Edge>,
        index: Option<usize>,
    ) -> Preparation {
        let Some(host) = self.host(host) else {
            return Preparation::Refused;
        };
        host.prepare_file_drop(capture, target, edge, index)
    }

    fn poll(&self, host: &dyn TabHost, pending: &dyn Any, capture: &dyn Any) -> PollResult {
        let Some(host) = self.host(host) else {
            return PollResult::Failed("File activation state mismatch".into());
        };
        host.poll_file_drop(pending, capture)
    }

    fn identity(
        &self,
        host: &dyn TabHost,
        item: &PaneItem,
        workspace: &WorkspaceKey,
    ) -> Option<ResourceIdentity> {
        self.host(host)?.file_drop_identity(item, workspace)
    }

    fn authority(
        &self,
        host: &dyn TabHost,
        _item: &PaneItem,
        workspace: &WorkspaceKey,
    ) -> Option<std::sync::Arc<dyn Any>> {
        self.host(host)?.file_drag_authority(workspace)
    }

    fn authority_is_current(&self, host: &dyn TabHost, capture: &dyn Any) -> bool {
        self.host(host)
            .is_some_and(|host| host.file_drag_authority_is_current(capture))
    }
}

struct FileClose(Resolver);

impl FileClose {
    fn host(&self, host: &dyn TabHost) -> Option<Rc<dyn FileKindHost>> {
        (self.0)(host)
    }
}

impl TabCloseBehavior for FileClose {
    fn requirement(&self, host: &dyn TabHost, item: &PaneItem) -> CloseKind {
        self.host(host)
            .map_or(CloseKind::Direct, |host| host.file_close_requirement(item))
    }

    fn summary(&self, host: &dyn TabHost, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
        self.host(host)?.file_close_summary(pane)
    }

    fn admit(
        &self,
        host: &dyn TabHost,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String> {
        self.host(host)
            .ok_or_else(|| "Unsupported close kind".to_owned())?
            .admit_file_close(id, workspace, identity)
    }

    fn confirms(&self, host: &dyn TabHost, identity: &ResourceIdentity) -> bool {
        self.host(host)
            .is_some_and(|host| host.confirms_file_close(identity))
    }

    fn order(&self) -> CloseOrder {
        CloseOrder::Decision
    }
}

#[cfg(test)]
mod tests {
    use octarium_ui_window::window::tab::TabKind;

    use super::*;

    fn kind() -> FileKind {
        FileKind::new(|_| None)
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
                kind: "git",
                key: "x".into(),
            }
        ));
    }
}
