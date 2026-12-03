//! Local validation and presentation for one captured file-create operation.
use std::{cell::Cell, time::Instant};

use octarium_api::BackendError;
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_theme::style::ColorRole;

use super::FileCopy;
use crate::{
    TreeProjectionKey,
    browser::{FilesAction, FilesIntent, FilesScope},
    create_receipts::Settlement,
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

pub(crate) fn create_status(
    copy: FileCopy,
    editable: bool,
    name: &str,
    error: Option<&BackendError>,
    finished: bool,
    settlement: Option<Settlement<'_>>,
) -> (String, ColorRole) {
    let tr = |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
    let failed = |reason: &str| {
        let text = copy.with(|i| {
            i.borrow_mut().tr(
                MessageId::FileCreateFailed,
                &[("reason", UiValue::Text(reason.into()))],
            )
        });
        (text, ColorRole::Danger)
    };
    if let Some(settlement) = settlement {
        return match settlement {
            Settlement::Succeeded => (String::new(), ColorRole::Muted),
            Settlement::Refused(detail) => failed(detail),
            Settlement::Unconfirmed => (tr(MessageId::FileCreateUnknown), ColorRole::Warning),
        };
    }
    if let Some(error) = error {
        return failed(&error.detail);
    }
    if finished {
        return (tr(MessageId::FileCreateUnavailable), ColorRole::Warning);
    }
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
