//! Local validation and presentation for one captured file-create operation.
use std::{cell::Cell, time::Instant};

use octarium_api::BackendError;
use octarium_i18n::message::{MessageId, UiText, UiValue};
use octarium_ui_kit::design::FeedbackLevel;
use octarium_ui_kit::style::ColorRole;

use super::FileCopy;
use crate::{
    TreeProjectionKey,
    browser::{FilesAction, FilesIntent, FilesScope},
    create::Settlement,
};

#[cfg(test)]
mod tests;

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
            UiText::message(MessageId::FileCreateFailed)
                .with_arg("reason", UiValue::Text(reason.into())),
            FeedbackLevel::Error,
        )
    };
    if let Some(settlement) = settlement {
        return match settlement {
            Settlement::Succeeded => None,
            Settlement::Refused(detail) => Some(failed(detail)),
            Settlement::Unconfirmed => Some((
                UiText::message(MessageId::FileCreateUnknown),
                FeedbackLevel::Warning,
            )),
        };
    }
    if let Some(error) = error {
        return Some(failed(&error.detail));
    }
    if finished {
        return Some((
            UiText::message(MessageId::FileCreateUnavailable),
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
    let tr = |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
    if editable && !name.is_empty() && !valid_name(name) {
        return (tr(MessageId::FileCreateInvalid), ColorRole::Danger);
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
