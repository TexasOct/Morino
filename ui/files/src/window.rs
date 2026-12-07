//! Window-scoped state, navigation/create/mutate orchestration, and close adapters for Files resources.

mod create;
mod mutate;
mod navigation;

use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::Arc};

use nsh_core::{element::reactive::Owner, prelude::*};
use octarium_api::{BackendError, ServiceId, WorkspaceKey};
use octarium_domain::{files::FileOperationError, workspace::WorkspaceFileId};
use octarium_i18n::message::UiText;
use octarium_ui_ipc::request::Requests;
use octarium_ui_surface::{
    dock::tiling::LeafId,
    window::close::{CloseHandle, CloseKind, ClosePromptItem},
};
use octarium_ui_theme::design::FeedbackLevel;
use octarium_ui_window::{feature::WindowFeature, pane::PaneItem, placement::ResourceIdentity};

pub use self::navigation::{image_source_host, image_source_host_dynamic};
use crate::{
    browser::{FilesIntent, FilesScope},
    create::coordinator::RootTicket,
    editor::{
        Editor, FileNavigation, WindowNavigationRegistration, confirms_close, register_close,
        register_window_navigation,
    },
    mutate::{MutationTarget, TreeMutation},
    runtime::{FileCreateCapture, FilesHandle, FilesWorkspaceOwner},
    view::{
        editor::{DocumentLineJump, FileTabLabel},
        files::{
            CloseSnapshot, FileTab, close_summary,
            form::{FileMutation, MutationObservation, MutationRegistration, register_mutations},
        },
    },
};

pub type LinkFeedback = Rc<dyn Fn(UiText, FeedbackLevel)>;

pub struct Navigation {
    origin: crate::editor::NavigationOrigin,
    link_feedback: Option<LinkFeedback>,
    line: Option<usize>,
    navigation: FileNavigation,
    target: LeafId,
}

/// Narrow host port through which `FilesWindowState` reaches window placement, focus, and runtime lanes.
pub trait FilesWindowHost {
    fn active_content(&self) -> Self;
    fn navigation_blocked(&self) -> bool;
    fn cancel_other_focus(&self);
    fn leaf_id(&self) -> LeafId;
    fn selection_revision(&self) -> u64;
    fn activate_leaf(&self);
    fn active_leaf(&self) -> LeafId;
    fn topology_contains(&self, leaf: LeafId) -> bool;
    fn leaf_close_locked(&self, leaf: LeafId) -> bool;
    fn leaf_selection_revision(&self, leaf: LeafId) -> u64;
    fn selected_workspace(&self) -> Option<WorkspaceKey>;
    fn model_service(&self) -> Option<ServiceId>;
    fn is_observing(&self) -> bool;
    fn current_request(&self) -> u64;
    fn workspace_root(&self, workspace: &WorkspaceKey) -> Option<PathBuf>;
    fn image_requests(&self, workspace: &WorkspaceKey) -> Option<Arc<Requests>>;
    fn file_editor(&self, workspace: &WorkspaceKey) -> Option<Editor>;
    fn can_place_file(&self, leaf: LeafId, file: &WorkspaceFileId) -> bool;
    fn existing_file_owner(
        &self,
        workspace: &WorkspaceKey,
        file: &WorkspaceFileId,
    ) -> Option<LeafId>;
    fn publish_file_placement(
        &self,
        target: LeafId,
        file: &WorkspaceFileId,
        restoring: bool,
    ) -> bool;
    fn report_file_error(&self, error: String);

    fn create_blocked(&self) -> bool;
    fn can_restore_focus(&self) -> bool;
    fn connection_available(&self) -> bool;
    fn with_create_observation<R>(
        &self,
        f: impl FnOnce(crate::create::window::Observation<'_>) -> R,
    ) -> R;
    fn prepare_file_directory(
        &self,
        capture: FileCreateCapture,
        parent: String,
    ) -> Result<RootTicket, BackendError>;
    fn scope_is_current(&self, scope: &FilesScope) -> bool;
    fn refresh_files(&self, intent: FilesIntent);

    fn mutation_observation(&self) -> MutationObservation;
    fn start_file_mutation(
        &self,
        target: MutationTarget,
        operation: TreeMutation,
    ) -> Result<tokio::task::JoinHandle<Result<(), FileOperationError>>, FileOperationError>;
}

/// Window-scoped Files state registered as a `WindowFeature` plugin.
#[derive(Clone)]
pub struct FilesWindowState {
    pub composing: Signal<bool>,
    /// Incremented whenever a user-initiated file open publishes placement.
    pub opened: Signal<u64>,
    /// Short actor activation reservation; distinct from composition and close.
    pub activating: Signal<bool>,
    pub navigation: Rc<RefCell<Option<Navigation>>>,
    pub navigation_registration: WindowNavigationRegistration,
    pub line_jump: Signal<Option<DocumentLineJump>>,
    pub creation: crate::create::window::Registration,
    pub mutation: ReadSignal<Option<FileMutation>>,
    pub mutation_registration: MutationRegistration,
}

impl FilesWindowState {
    pub fn new(owner: Owner) -> Self {
        let mutation_registration = register_mutations(owner);
        Self {
            composing: signal(false),
            opened: signal(0),
            activating: signal(false),
            navigation: Rc::default(),
            navigation_registration: register_window_navigation(),
            line_jump: signal(None),
            creation: crate::create::window::register(),
            mutation: mutation_registration.active(),
            mutation_registration,
        }
    }
}

impl WindowFeature for FilesWindowState {
    fn id(&self) -> &'static str {
        "files"
    }

    fn blocks_navigation(&self) -> bool {
        self.composing.get() || self.activating.get()
    }
}

pub fn confirms_file_close(editor: &Editor, identity: &ResourceIdentity) -> bool {
    let ResourceIdentity::File { file, incarnation } = identity else {
        return false;
    };
    confirms_close(editor, file, *incarnation)
}

pub fn admit_file_close<O: FilesWorkspaceOwner>(
    files: &FilesHandle<O>,
    workspace: &WorkspaceKey,
    identity: &ResourceIdentity,
) -> Result<Option<CloseHandle>, String> {
    let ResourceIdentity::File { file, incarnation } = identity else {
        return Err("File close identity mismatch".into());
    };
    let editor = files.editor(workspace).ok_or("File owner is unavailable")?;
    register_close(editor, file.to_owned(), *incarnation).map(Some)
}

pub fn file_close_requirement(
    item: &PaneItem,
    label: Option<FileTabLabel>,
    connected: bool,
) -> CloseKind {
    let Some(file) = item.as_file() else {
        return CloseKind::Direct;
    };
    FileTab {
        file,
        label,
        connected,
        copy: None,
    }
    .close_kind()
}

pub fn file_close_summary(
    pane: Option<&[PaneItem]>,
    active_file: Option<&WorkspaceFileId>,
    label: Option<FileTabLabel>,
    retained_editors: &[Editor],
) -> Option<ClosePromptItem> {
    let documents = match pane {
        Some(items) => {
            let dirty = label.is_some_and(|label| label.dirty);
            items
                .iter()
                .map(|item| dirty && item.as_file().is_some_and(|file| active_file == Some(file)))
                .collect()
        }
        None => retained_editors
            .iter()
            .flat_map(|editor| {
                let view = editor.view();
                view.documents
                    .iter()
                    .map(|document| document.dirty)
                    .collect::<Vec<_>>()
            })
            .collect(),
    };
    close_summary(&CloseSnapshot { documents })
}

#[cfg(test)]
mod tests {
    use nsh_core::element::reactive::{Owner, Runtime, create_root};

    use super::*;

    #[test]
    fn files_window_state_reports_navigation_blocks() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let state = FilesWindowState::new(Owner::current());
            assert_eq!(state.id(), "files");
            assert!(!state.blocks_navigation());
            state.composing.set(true);
            assert!(state.blocks_navigation());
            state.composing.set(false);
            state.activating.set(true);
            assert!(state.blocks_navigation());
            state.activating.set(false);
            assert!(!state.blocks_navigation());
        });
        owner.dispose();
    }
}
