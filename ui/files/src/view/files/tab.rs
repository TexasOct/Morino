//! One workspace file as a Dock tab: labels, icon, close and rename policy.
//!
//! The feature owns the copy and the rules; the host owns admission, close
//! custody and the rename dialog.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_domain::{files::valid_entry_name, workspace::WorkspaceFileId};
use octarium_i18n::message::{MessageId, UiText, UiValue};
use octarium_ui_theme::style::dimension;
use octarium_ui_window::window::{
    close::{CloseKind, ClosePrompt},
    rename::RenameError,
    tab::Tab,
};

use super::icons::file_source;
use crate::view::editor::FileTabLabel;

pub type Copy = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;
/// One retained file tab. `label` is the active editor's presentation, absent
/// for files that are not the active document.
pub struct FileTab<'a> {
    pub file: &'a WorkspaceFileId,
    pub label: Option<FileTabLabel>,
    /// The workspace lane is connected: closing asks for a save decision.
    pub connected: bool,
    /// Localized copy, absent when the host only asks for close policy.
    pub copy: Option<Copy>,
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

    fn qualified(&self) -> String {
        match &self.label {
            Some(label) if !label.directory.is_empty() => {
                format!("{} · {}", self.title(), label.directory)
            }
            _ => self.title(),
        }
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

impl Tab for FileTab<'_> {
    fn title(&self) -> String {
        Self::title(self)
    }

    fn close_title(&self) -> String {
        self.title()
    }

    fn accessibility(&self) -> String {
        let (message, argument) = if self.dirty() {
            (MessageId::FileTabDirty, "name")
        } else {
            (MessageId::ShellSelectFile, "title")
        };
        let qualified = self.qualified();
        match self.copy {
            Some(copy) => copy.with(|i18n| {
                i18n.borrow_mut()
                    .tr(message, &[(argument, UiValue::Text(qualified))])
            }),
            None => qualified,
        }
    }

    fn dirty(&self) -> bool {
        Self::dirty(self)
    }

    /// The Files tree's own artwork, at the tree's size.
    fn decoration(&self) -> AnyElement {
        let name = self.entry_name();
        nsh_core::element::svg(move || file_source(&name))
            .size(px(dimension::FILE_TREE_ICON))
            .flex_none()
            .into_element()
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

pub fn close_summary(
    snapshot: &CloseSnapshot,
) -> Option<octarium_ui_window::window::close::ClosePromptItem> {
    let count = snapshot.documents.iter().filter(|dirty| **dirty).count();
    (count > 0).then(|| octarium_ui_window::window::close::ClosePromptItem {
        icon: "file-text",
        label: UiText::message(MessageId::WorkspaceCloseCountFiles)
            .with_arg("count", UiValue::Unsigned(count as u64)),
        danger: false,
    })
}

/// How many retained documents of one editor snapshot have unsaved edits.
/// Window prompts count this instead of testing documents themselves.
pub fn unsaved_documents(view: &crate::editor::EditorView) -> usize {
    view.documents
        .iter()
        .filter(|document| document.dirty)
        .count()
}

/// Facts the window publishes to build a file tab.
pub struct TabHost {
    pub label: Option<FileTabLabel>,
    pub connected: bool,
    pub copy: Option<Copy>,
}

/// This kind's tab construction.
pub struct Kind;
impl octarium_ui_window::window::tab::TabKind for Kind {
    fn id(&self) -> &'static str {
        "file"
    }

    fn native_body(&self) -> Option<&'static str> {
        Some("editor")
    }

    fn tab<'a>(
        &self,
        identity: &'a dyn std::any::Any,
        host: Option<Box<dyn std::any::Any>>,
    ) -> Option<Box<dyn Tab + 'a>> {
        let file = identity.downcast_ref::<WorkspaceFileId>()?;
        let host = *host?.downcast::<TabHost>().ok()?;
        Some(Box::new(FileTab {
            file,
            label: host.label,
            connected: host.connected,
            copy: host.copy,
        }))
    }
}
pub const KIND: Kind = Kind;

/// The confirmation copy for closing one file. A connected editor asks for a
/// decision; an unsaved buffer of a disconnected lane asks to confirm.
pub fn file_close_prompt(name: &str, connected: bool) -> ClosePrompt {
    let title = if connected {
        UiText::message(MessageId::WorkspaceCloseTabNamed)
            .with_arg("title", UiValue::Text(name.to_owned()))
    } else {
        UiText::message(MessageId::FileConfirmCloseTitle)
            .with_arg("title", UiValue::Text(name.to_owned()))
    };
    ClosePrompt::new(title, UiText::message(MessageId::FileConfirmCloseDetail))
        .with_confirm_label(UiText::message(MessageId::FileClose))
        .with_danger(false)
        .with_icon("file-text")
}

#[cfg(test)]
mod tests;

#[cfg(test)]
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

#[cfg(test)]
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
