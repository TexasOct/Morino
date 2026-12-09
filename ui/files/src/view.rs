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
    pub  std::rc::Rc<
        dyn Fn(octarium_i18n::message::UiText, octarium_ui_theme::design::FeedbackLevel),
    >,
);

/// Route retained failures through the host without mounting a notice row.
fn observe_error(read: impl Fn() -> Option<String> + 'static) {
    use nsh_core::prelude::*;
    let notify = use_context::<FilesFeedback>();
    let last = std::cell::RefCell::new(None);
    effect(move || {
        let next = read().filter(|error| !error.is_empty());
        if *last.borrow() != next {
            if let (Some(notify), Some(error)) = (&notify, &next) {
                (notify.0)(
                    octarium_i18n::message::UiText::verbatim(error),
                    octarium_ui_theme::design::FeedbackLevel::Error,
                );
            }
            *last.borrow_mut() = next;
        }
    });
}

/// What the Files panes read from the App's published model. Pane geometry
/// and surface belong to the App's inspector card: these bodies only fill it.
pub trait FilesModel: Clone + PartialEq + 'static {
    /// The connection request this model was published under.
    fn request(&self) -> u64;
    fn connected(&self) -> bool;
    /// The workspace the App currently shows.
    fn selected(&self) -> Option<&WorkspaceKey>;
    fn files(&self) -> &FilesView;

    /// The selected workspace's active canonical file, when the App publishes it.
    /// Older adapters can omit selection without changing file activation.
    fn active_file(&self) -> Option<&octarium_domain::workspace::WorkspaceFileId> {
        None
    }

    /// File-input composition pin. The App should expose the same pin it uses
    /// for editor navigation; older adapters retain their admission-side guard.
    fn files_composing(&self) -> bool {
        false
    }
}
