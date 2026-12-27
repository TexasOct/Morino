//! One workspace file as a Dock tab: labels, icon, close and rename policy.
//!
//! The feature owns the copy and the rules; the host owns admission, close
//! custody and the rename dialog.
use std::{cell::RefCell, rc::Rc};

use morino_domain::{files::valid_entry_name, workspace::WorkspaceFileId};
use morino_plugin_sdk::i18n::{
    I18n,
    message::{MessageId, UiText, UiValue},
};
use morino_ui_surface::frame::close::{CloseKind, ClosePrompt, ClosePromptItem};
use nsh_core::prelude::*;

use crate::{editor::EditorView, view::editor::FileTabLabel};

/// Why a candidate file name is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenameError {
    Empty,
    TooLong,
    Invalid,
    Duplicate,
    Unavailable,
}

pub type FileCopy = ReadSignal<Rc<RefCell<I18n>>>;
/// One retained file tab. `label` is the active editor's presentation, absent
/// for files that are not the active document.
pub struct FileTab<'a> {
    pub file: &'a WorkspaceFileId,
    pub label: Option<FileTabLabel>,
    /// The workspace lane is connected: closing asks for a save decision.
    pub connected: bool,
    /// Localized copy, absent when the host only asks for close policy.
    pub copy: Option<FileCopy>,
}

impl FileTab<'_> {
    pub fn entry_name(&self) -> String {
        file_entry_name(self.file)
    }

    fn title(&self) -> String {
        self.label
            .as_ref()
            .map_or_else(|| self.entry_name(), |label| label.name.clone())
    }

    /// The label close menus and confirmations use.
    pub fn close_title(&self) -> String {
        self.title()
    }

    fn dirty(&self) -> bool {
        self.label.as_ref().is_some_and(|label| label.dirty)
    }

    /// Ask for a save decision on a connected lane; otherwise only an unsaved
    /// buffer needs consent, and a clean file closes directly.
    pub fn close_kind(&self) -> CloseKind {
        let prompt = file_close_prompt(&self.entry_name(), self.connected);
        if self.connected {
            CloseKind::Decide(prompt)
        } else if self.dirty() {
            CloseKind::Confirm(prompt)
        } else {
            CloseKind::Direct
        }
    }
}

pub fn file_entry_name(file: &WorkspaceFileId) -> String {
    let path = file.as_path();
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// The tree's rename rules, shared by the tab and the window's form:
/// the name must be a valid entry name and must differ from the current one.
pub fn validate_entry_name(candidate: &str) -> Result<(), RenameError> {
    if candidate.is_empty() {
        return Err(RenameError::Empty);
    }
    if !valid_entry_name(candidate) {
        return Err(if candidate.len() > 255 {
            RenameError::TooLong
        } else {
            RenameError::Invalid
        });
    }
    Ok(())
}

pub fn validate_entry_rename(current: &str, candidate: &str) -> Result<(), RenameError> {
    validate_entry_name(candidate)?;
    if candidate == current {
        return Err(RenameError::Duplicate);
    }
    Ok(())
}

/// The pure conditions of an inline rename form.
pub struct RenameDraft<'a> {
    pub current: &'a str,
    pub candidate: &'a str,
}

impl RenameDraft<'_> {
    /// Confirming needs a valid name that differs from the current one.
    pub fn confirmable(&self) -> bool {
        validate_entry_rename(self.current, self.candidate).is_ok()
    }

    /// Show the invalid-name hint only for a non-empty, changed name.
    pub fn shows_invalid(&self) -> bool {
        self.candidate != self.current
            && !self.candidate.is_empty()
            && validate_entry_name(self.candidate).is_err()
    }
}

/// What the inline rename form's status line should show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameStatus {
    Pending,
    Failed(String),
    Invalid,
    Idle,
}

impl RenameDraft<'_> {
    /// Host state first (pending, failure), then the name rules.
    pub fn status(&self, pending: bool, error: Option<&str>) -> RenameStatus {
        if pending {
            return RenameStatus::Pending;
        }
        if let Some(reason) = error {
            return RenameStatus::Failed(reason.to_owned());
        }
        if self.shows_invalid() {
            return RenameStatus::Invalid;
        }
        RenameStatus::Idle
    }
}

/// Where the inline rename form puts its caret: the extension stays out of
/// the selection for files, and the whole directory name is selected.
pub fn rename_caret_end(name: &str, is_directory: bool) -> u32 {
    let slice = if is_directory {
        name
    } else if let Some((stem, _extension)) = name.rsplit_once('.')
        && !stem.is_empty()
    {
        stem
    } else {
        name
    };
    u32::try_from(slice.encode_utf16().count()).unwrap_or(u32::MAX)
}

/// One flag per retained document: whether it has unsaved edits.
#[derive(Default)]
pub struct CloseSnapshot {
    pub documents: Vec<bool>,
}

pub fn close_summary(snapshot: &CloseSnapshot) -> Option<ClosePromptItem> {
    let count = snapshot.documents.iter().filter(|dirty| **dirty).count();
    (count > 0).then(|| {
        ClosePromptItem::new(
            UiText::from_ref(crate::i18n::FilesMessage::WorkspaceCloseCountFiles)
                .with_arg("count", UiValue::Unsigned(count as u64)),
            30,
        )
    })
}

/// How many retained documents of one editor snapshot have unsaved edits.
/// Window prompts count this instead of testing documents themselves.
pub fn unsaved_documents(view: &EditorView) -> usize {
    view.documents
        .iter()
        .filter(|document| document.dirty)
        .count()
}

pub const KIND_ID: &str = "file";

/// The confirmation copy for closing one file. A connected editor asks for a
/// decision; an unsaved buffer of a disconnected lane asks to confirm.
pub fn file_close_prompt(name: &str, connected: bool) -> ClosePrompt {
    let title = if connected {
        UiText::message(MessageId::WorkspaceCloseTabNamed)
            .with_arg("title", UiValue::Text(name.to_owned()))
    } else {
        UiText::from_ref(crate::i18n::FilesMessage::FileConfirmCloseTitle)
            .with_arg("title", UiValue::Text(name.to_owned()))
    };
    ClosePrompt::new(
        title,
        UiText::from_ref(crate::i18n::FilesMessage::FileClose),
        UiText::message(MessageId::CommonCancel),
    )
    .with_detail(UiText::from_ref(
        crate::i18n::FilesMessage::FileConfirmCloseDetail,
    ))
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use morino_domain::settings::locale::SupportedLocale;
    use morino_plugin_sdk::i18n::I18n;
    use nsh_core::element::reactive::Runtime;

    use super::*;

    fn fixture(label: Option<FileTabLabel>, connected: bool) -> FileTab<'static> {
        // Leaked on purpose: the tab borrows its label and signal, as it does in
        // the App; the guard still leaves the graph when this function returns.
        let runtime: &'static Runtime = Box::leak(Box::new(Runtime::default()));
        let _entered = runtime.enter();
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            SignalEquals::Never,
        );
        let file = Box::leak(Box::new(WorkspaceFileId::new("src/main.rs").unwrap()));
        let label = label.unwrap_or_else(|| FileTabLabel {
            name: "main.rs".into(),
            directory: "src".into(),
            dirty: false,
        });
        FileTab {
            file,
            label: Some(label),
            connected,
            copy: Some(copy.read_only()),
        }
    }

    #[test]
    fn a_connected_file_asks_for_a_save_decision() {
        let tab = fixture(None, true);
        assert!(matches!(tab.close_kind(), CloseKind::Decide(_)));
        assert_eq!(tab.title(), "main.rs");
        assert_eq!(tab.close_title(), "main.rs");
        assert!(!tab.dirty());
    }

    #[test]
    fn an_unsaved_buffer_of_a_disconnected_lane_asks_to_confirm() {
        let tab = fixture(
            Some(FileTabLabel {
                name: "main.rs".into(),
                directory: "src".into(),
                dirty: true,
            }),
            false,
        );
        let kind = tab.close_kind();
        assert!(matches!(kind, CloseKind::Confirm(_)));
        assert!(kind.prompt().unwrap().detail.is_some());
        assert!(tab.dirty());
    }

    #[test]
    fn a_clean_file_closes_directly() {
        let tab = fixture(None, false);
        assert_eq!(tab.close_kind(), CloseKind::Direct);
    }

    #[test]
    fn rename_validation_uses_path_basename_not_the_display_label() {
        let tab = fixture(
            Some(FileTabLabel {
                name: "display.rs".into(),
                directory: "src".into(),
                dirty: false,
            }),
            false,
        );
        let name = file_entry_name(tab.file);
        assert_eq!(tab.title(), "display.rs");
        assert_eq!(validate_entry_rename(&name, ""), Err(RenameError::Empty));
        assert_eq!(
            validate_entry_rename(&name, "main.rs"),
            Err(RenameError::Duplicate)
        );
        assert_eq!(
            validate_entry_rename(&name, "a/b.rs"),
            Err(RenameError::Invalid)
        );
        assert_eq!(
            validate_entry_rename(&name, &"x".repeat(256)),
            Err(RenameError::TooLong)
        );
        assert_eq!(validate_entry_rename(&name, "lib.rs"), Ok(()));
    }

    mod naming_tests {
        use super::rename_caret_end;

        #[test]
        fn the_caret_stops_before_a_files_extension() {
            assert_eq!(rename_caret_end("main.rs", false), 4);
            assert_eq!(rename_caret_end("main", false), 4);
            assert_eq!(rename_caret_end(".env", false), 4);
            assert_eq!(rename_caret_end("src", true), 3);
        }
    }

    mod draft_tests {
        use super::RenameDraft;

        #[test]
        fn a_rename_draft_needs_a_changed_valid_name() {
            assert!(
                RenameDraft {
                    current: "a.rs",
                    candidate: "b.rs"
                }
                .confirmable()
            );
            assert!(
                !RenameDraft {
                    current: "a.rs",
                    candidate: "a.rs"
                }
                .confirmable()
            );
            assert!(
                !RenameDraft {
                    current: "a.rs",
                    candidate: ""
                }
                .confirmable()
            );
            assert!(
                RenameDraft {
                    current: "a.rs",
                    candidate: "dir/b.rs"
                }
                .shows_invalid()
            );
            assert!(
                !RenameDraft {
                    current: "a.rs",
                    candidate: "a.rs"
                }
                .shows_invalid()
            );
        }

        #[test]
        fn host_state_wins_over_name_rules_in_the_status_line() {
            use super::RenameStatus;
            let draft = RenameDraft {
                current: "a.rs",
                candidate: "dir/b.rs",
            };
            assert_eq!(draft.status(true, Some("boom")), RenameStatus::Pending);
            assert_eq!(
                draft.status(false, Some("boom")),
                RenameStatus::Failed("boom".into())
            );
            assert_eq!(draft.status(false, None), RenameStatus::Invalid);
            assert_eq!(
                RenameDraft {
                    current: "a.rs",
                    candidate: "b.rs"
                }
                .status(false, None),
                RenameStatus::Idle
            );
        }
    }
}
