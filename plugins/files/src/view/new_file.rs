//! Local validation and presentation for one captured file-create operation.
use std::{cell::Cell, time::Instant};

use morino_api::BackendError;
use morino_plugin_sdk::i18n::message::{UiText, UiValue};
use morino_ui_kit::{design::FeedbackLevel, style::ColorRole};

use super::FileCopy;
use crate::{
    TreeProjectionKey,
    browser::{FilesAction, FilesIntent, FilesScope},
    create::receipts::Settlement,
};

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 255
        && !name
            .chars()
            .any(|c| c.is_control() || c == '/' || c == '\\')
}

pub fn can_edit(confirming: bool, ready_until: Option<Instant>) -> bool {
    !confirming && ready_until.is_some_and(|until| Instant::now() < until)
}

pub fn can_confirm(editable: bool, composing: bool, name: &str) -> bool {
    editable && !composing && valid_name(name)
}

pub(crate) fn create_feedback(
    error: Option<&BackendError>,
    finished: bool,
    settlement: Option<Settlement<'_>>,
) -> Option<(UiText, FeedbackLevel)> {
    let failed = |reason: &str| {
        (
            UiText::from_ref(crate::i18n::FilesMessage::FileCreateFailed)
                .with_arg("reason", UiValue::Text(reason.into())),
            FeedbackLevel::Error,
        )
    };
    if let Some(settlement) = settlement {
        return match settlement {
            Settlement::Succeeded => None,
            Settlement::Refused(detail) => Some(failed(detail)),
            Settlement::Unconfirmed => Some((
                UiText::from_ref(crate::i18n::FilesMessage::FileCreateUnknown),
                FeedbackLevel::Warning,
            )),
        };
    }
    if let Some(error) = error {
        return Some(failed(&error.detail));
    }
    if finished {
        return Some((
            UiText::from_ref(crate::i18n::FilesMessage::FileCreateUnavailable),
            FeedbackLevel::Warning,
        ));
    }
    None
}

pub(crate) fn create_status(
    copy: FileCopy,
    editable: bool,
    name: &str,
    _error: Option<&BackendError>,
    _finished: bool,
    _settlement: Option<Settlement<'_>>,
) -> (String, ColorRole) {
    let tr = |id| copy.with(|i| i.borrow_mut().tr_ref(id, &[]));
    if editable && !name.is_empty() && !valid_name(name) {
        return (
            tr(crate::i18n::FilesMessage::FileCreateInvalid),
            ColorRole::Danger,
        );
    }
    (String::new(), ColorRole::Muted)
}

/// A completed original spends the single refresh opportunity, even after navigation.
pub struct RefreshCreatedDirectory {
    intent: FilesIntent,
    spent: Cell<bool>,
}

impl RefreshCreatedDirectory {
    pub fn new(scope: FilesScope, parent: TreeProjectionKey) -> Self {
        Self {
            intent: FilesIntent {
                scope,
                key: parent,
                action: FilesAction::Refresh,
            },
            spent: Cell::new(false),
        }
    }

    pub fn after_completion(
        &self,
        completed: bool,
        is_current: impl FnOnce(&FilesScope) -> bool,
        refresh: impl FnOnce(FilesIntent),
    ) {
        if completed && !self.spent.replace(true) && is_current(&self.intent.scope) {
            refresh(self.intent.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use morino_api::{BackendId, WorkspaceKey};
    use morino_domain::workspace::WorkspaceId;

    use super::*;
    use crate::FilesTreePath;

    fn scope() -> FilesScope {
        FilesScope {
            workspace: WorkspaceKey {
                backend: BackendId::parse("file-create").unwrap(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            request: 4,
            incarnation: 2,
        }
    }

    #[test]
    fn new_file_validation_preserves_the_exact_name() {
        for invalid in ["", ".", "..", "a/b", "a\\b", "a\nb"] {
            assert!(!can_confirm(true, false, invalid), "{invalid:?}");
        }
        assert!(can_confirm(true, false, " spaced 🐙.rs "));
        assert!(can_confirm(true, false, &"a".repeat(255)));
        assert!(!can_confirm(true, false, &"é".repeat(128)));
        assert!(!can_confirm(true, true, "valid.txt"));
        assert!(!can_confirm(false, false, "valid.txt"));
        let ready_until = Instant::now() + Duration::from_secs(5);
        assert!(can_edit(false, Some(ready_until)));
        assert!(!can_edit(true, Some(ready_until)));
        assert!(!can_edit(false, Some(Instant::now())));
    }

    #[test]
    fn completion_refreshes_the_captured_parent_once() {
        let scope = scope();
        let parent = TreeProjectionKey::Node(FilesTreePath::entry("captured/parent").unwrap());
        let refresh = RefreshCreatedDirectory::new(scope.clone(), parent.clone());
        refresh.after_completion(
            false,
            |_| panic!("no completion"),
            |_| panic!("no completion"),
        );
        let mut issued = Vec::new();
        refresh.after_completion(
            true,
            |captured| captured == &scope,
            |intent| issued.push(intent),
        );
        refresh.after_completion(
            true,
            |_| panic!("already spent"),
            |_| panic!("already spent"),
        );
        assert_eq!(issued.len(), 1);
        assert_eq!(issued[0].scope, scope);
        assert_eq!(issued[0].key, parent);
        assert!(matches!(issued[0].action, FilesAction::Refresh));
    }

    #[test]
    fn stale_completion_cannot_refresh_after_returning_to_the_directory() {
        let refresh =
            RefreshCreatedDirectory::new(scope(), TreeProjectionKey::Node(FilesTreePath::Root));
        refresh.after_completion(true, |_| false, |_| panic!("stale scope"));
        refresh.after_completion(
            true,
            |_| true,
            |_| panic!("completion was already consumed"),
        );
    }
}
