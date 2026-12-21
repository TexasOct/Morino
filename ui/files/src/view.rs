//! The Files NSH panes: the workspace tree ([`files`]) and the canonical-buffer
//! editor ([`editor`]). The Git panes live in `octarium-ui-git`.
//!
//! Panes read the App's published model through [`FilesModel`] on the App's
//! own signal, so tracked and untracked reads keep the App's semantics. Every
//! action that leaves this feature — opening a file (which navigates), the
//! connection's admission of an intent — is a closure the App injects.
use octarium_api::WorkspaceKey;

use crate::browser::FilesView;

pub mod editor;
pub mod files;
pub mod new_file;

pub type FileCopy =
    nsh_core::prelude::ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>;

/// Host-owned global notification delivery for immediate file action refusals.
/// The refusal keeps its authored text, so the host renders it in the locale
/// current at display time rather than the one that was active at refusal.
#[derive(Clone)]
pub struct FilesFeedback(
    pub std::rc::Rc<dyn Fn(octarium_i18n::message::UiText, octarium_ui_kit::design::FeedbackLevel)>,
);

/// Host-owned link lifecycle state for silent reconnect handling in Files views.
#[derive(Clone, Copy)]
pub struct FilesLinkState(pub nsh_core::prelude::Memo<octarium_ui_surface::plugin::LinkPhase>);

/// Host-owned reconnect wake callback triggered on silent or blocking link failures.
#[derive(Clone)]
pub struct FilesReconnect(pub std::rc::Rc<dyn Fn()>);

/// Route retained failures through the host without mounting a notice row.
fn observe_error(read: impl Fn() -> Option<String> + 'static) {
    use nsh_core::prelude::*;
    use octarium_ui_surface::plugin::{
        FailureDisposition, LinkPhase, RequestKind, evaluate_error_text,
    };
    let notify = use_context::<FilesFeedback>();
    let link_state = use_context::<FilesLinkState>();
    let reconnect = use_context::<FilesReconnect>();
    let last = std::cell::RefCell::new(None);
    effect(move || {
        let next = read().filter(|error| !error.is_empty());
        if *last.borrow() != next {
            if let (Some(notify), Some(error)) = (&notify, &next) {
                let phase = link_state
                    .map(|state| state.0.get_untracked())
                    .unwrap_or(LinkPhase::Connected);
                match evaluate_error_text(RequestKind::BackgroundRead, error, phase) {
                    FailureDisposition::Silent => {}
                    FailureDisposition::WakeSilently => {
                        if let Some(reconnect) = &reconnect {
                            (reconnect.0)();
                        }
                    }
                    FailureDisposition::WakeAndNotify(text) => {
                        if let Some(reconnect) = &reconnect {
                            (reconnect.0)();
                        }
                        (notify.0)(text, octarium_ui_kit::design::FeedbackLevel::Error);
                    }
                    FailureDisposition::Notify(text) => {
                        (notify.0)(text, octarium_ui_kit::design::FeedbackLevel::Error);
                    }
                }
            }
            *last.borrow_mut() = next;
        }
    });
}

fn observe_error_text(read: impl Fn() -> Option<octarium_i18n::message::UiText> + 'static) {
    use nsh_core::prelude::*;
    let notify = use_context::<FilesFeedback>();
    let last = std::cell::RefCell::new(None);
    effect(move || {
        let next = read();
        if *last.borrow() != next {
            if let (Some(notify), Some(error)) = (&notify, &next) {
                (notify.0)(error.clone(), octarium_ui_kit::design::FeedbackLevel::Error);
            }
            *last.borrow_mut() = next;
        }
    });
}

/// What the Files panes read from the plugin-owned projection. Pane geometry
/// and surface belong to the frame's inspector card: these bodies only fill it.
#[derive(Clone, PartialEq)]
pub struct FilesModel {
    /// The connection request this model was published under.
    pub request: u64,
    pub connected: bool,
    /// The workspace currently shown.
    pub selected: Option<WorkspaceKey>,
    pub files: FilesView,
    /// The selected workspace's active canonical file, when published.
    pub active_file: Option<octarium_domain::workspace::WorkspaceFileId>,
    /// File-input composition pin.
    pub composing: bool,
}

impl FilesModel {
    pub fn request(&self) -> u64 {
        self.request
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    pub fn selected(&self) -> Option<&WorkspaceKey> {
        self.selected.as_ref()
    }

    pub fn files(&self) -> &FilesView {
        &self.files
    }

    pub fn active_file(&self) -> Option<&octarium_domain::workspace::WorkspaceFileId> {
        self.active_file.as_ref()
    }

    pub fn files_composing(&self) -> bool {
        self.composing
    }
}
