//! Resolved window locale, supplied independently from runtime authority.
use std::{cell::RefCell, rc::Rc};

use morino_plugin_sdk::i18n::{
    I18n,
    message::{MessageRef, UiValue},
};
use nsh_core::prelude::*;

/// Changing the window locale does not replace selection, disclosure or reading.
pub type SubagentsCopy = ReadSignal<Rc<RefCell<I18n>>>;

pub(super) fn tr(copy: SubagentsCopy, id: impl Into<MessageRef>) -> String {
    args(copy, id, &[])
}

pub(super) fn args(
    copy: SubagentsCopy,
    id: impl Into<MessageRef>,
    args: &[(&'static str, UiValue)],
) -> String {
    let id = id.into();
    copy.with(|i18n| i18n.borrow_mut().tr_ref(id, args))
}
