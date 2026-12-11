//! Window-scoped state, navigation/create/mutate orchestration, and close adapters for Files resources.

mod api;
mod create;
mod drag;
mod mutate;
mod navigation;
mod tab;

use std::{cell::RefCell, rc::Rc};

use nsh_core::{element::reactive::Owner, prelude::*};
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_i18n::message::UiText;
use octarium_ui_theme::design::FeedbackLevel;
use octarium_ui_window::{
    dock::tiling::LeafId,
    plugin::{ResourceId, TabItem},
    window::close::{CloseHandle, CloseKind, ClosePromptItem},
};

pub use self::drag::{file_drag_authority, file_drag_identity, poll_file_drag, prepare_file_drag};
pub use self::navigation::{image_source_host, image_source_host_dynamic};
pub use self::tab::{
    close_unopened, close_unopened_file, confirms_workspace_file_close, editor_close_decision,
    restore_file_host, workspace_file_close_requirement, workspace_file_close_summary,
};
use crate::{
    editor::{
        Editor, FileNavigation, WindowNavigationRegistration, confirms_close, register_close,
        register_window_navigation,
    },
    runtime::{FilesHandle, FilesWorkspaceOwner},
    view::{
        editor::{DocumentLineJump, FileTabLabel},
        files::{
            CloseSnapshot, FileTab, close_summary,
            form::{FileMutation, MutationRegistration, register_mutations},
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

pub use self::api::FilesWindowApi;

/// Window-scoped Files state owned by the Files plugin.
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

pub fn confirms_file_close(editor: &Editor, resource: &ResourceId) -> bool {
    let Some(key) = crate::plugin::kernel::FileResource::from_id(resource) else {
        return false;
    };
    confirms_close(editor, &key.file, key.incarnation)
}

pub fn admit_file_close<O: FilesWorkspaceOwner>(
    files: &FilesHandle<O>,
    workspace: &WorkspaceKey,
    resource: &ResourceId,
) -> Result<Option<CloseHandle>, String> {
    let key = crate::plugin::kernel::FileResource::from_id(resource)
        .ok_or("File close identity mismatch")?;
    let editor = files.editor(workspace).ok_or("File owner is unavailable")?;
    register_close(editor, key.file, key.incarnation).map(Some)
}

pub fn file_close_requirement(
    item: &TabItem,
    label: Option<FileTabLabel>,
    connected: bool,
) -> CloseKind {
    let Some(file) = item
        .payload::<crate::plugin::kernel::FileTabData>()
        .map(|data| &data.file)
    else {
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
    pane: Option<&[TabItem]>,
    active_file: Option<&WorkspaceFileId>,
    label: Option<FileTabLabel>,
    retained_editors: &[Editor],
) -> Option<ClosePromptItem> {
    let documents = match pane {
        Some(items) => {
            let dirty = label.is_some_and(|label| label.dirty);
            items
                .iter()
                .map(|item| {
                    dirty
                        && item
                            .payload::<crate::plugin::kernel::FileTabData>()
                            .is_some_and(|data| active_file == Some(&data.file))
                })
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
