//! Dock browser toolbar, WebView host, and workspace links dialog views.

use std::rc::Rc;

use morino_plugin_sdk::i18n::message::{MessageRef, UiText};
use morino_ui_kit::design::FeedbackLevel;

use crate::tab::TabCopy;

pub mod browser;
pub mod links;
mod surface;

/// Window-level toast callback installed by the host UI for browser error notifications.
#[derive(Clone)]
pub struct BrowserFeedback(pub Rc<dyn Fn(UiText, FeedbackLevel)>);

pub(crate) fn tr(copy: TabCopy, id: impl Into<MessageRef>) -> String {
    crate::i18n::register();
    copy.with(|i18n| i18n.borrow_mut().tr_ref(id, &[]))
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct TestWebViewAvailable;
