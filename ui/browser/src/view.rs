//! Dock browser toolbar, embedded webview host, and workspace links dialog views.

use std::rc::Rc;

use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_theme::design::FeedbackLevel;

use crate::tab::TabCopy;

pub mod browser;
pub mod links;
mod surface;

/// Installed by desktop hosts that register a native Chromium component.
#[derive(Clone, Copy)]
pub struct ChromiumHost(pub fn() -> bool);

pub const CHROMIUM_COMPONENT: &str = "chromium-browser";

/// Window-level toast callback installed by the host UI for browser error notifications.
#[derive(Clone)]
pub struct BrowserFeedback(pub Rc<dyn Fn(UiText, FeedbackLevel)>);

pub(crate) fn tr(copy: TabCopy, id: MessageId) -> String {
    copy.with(|i18n| i18n.borrow_mut().tr(id, &[]))
}
