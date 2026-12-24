//! Resolved window locale, supplied independently from runtime authority.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_i18n::{
    I18n,
    message::{MessageId, UiValue},
};

/// Changing the window locale does not replace selection, disclosure or reading.
pub type SubagentsCopy = ReadSignal<Rc<RefCell<I18n>>>;

pub(super) fn tr(copy: SubagentsCopy, id: MessageId) -> String {
    args(copy, id, &[])
}

pub(super) fn args(copy: SubagentsCopy, id: MessageId, args: &[(&'static str, UiValue)]) -> String {
    copy.with(|i18n| i18n.borrow_mut().tr(id, args))
}
