//! The Git NSH panes: status drawer, commit graph, commit detail and the
//! tiled Git window.
//!
//! Panes read the host's published Git view and submit Git intents through
//! the host callback.
use std::{cell::RefCell, rc::Rc};

use octarium_i18n::message::UiText;
use octarium_ui_kit::design::FeedbackLevel;
use octarium_ui_surface::plugin::{
    FailureDisposition, LinkPhase, RequestKind, evaluate_error_text,
};

pub mod git;

/// Host-owned notification delivery for immediate Git action refusals.
#[derive(Clone)]
pub struct GitFeedback(pub Rc<dyn Fn(UiText, FeedbackLevel)>);

/// Host-owned link lifecycle state for silent reconnect handling in Git views.
#[derive(Clone, Copy)]
pub struct GitLinkState(pub nsh_core::prelude::Memo<LinkPhase>);

/// Host-owned reconnect wake callback triggered by interactive/mutation link failures.
#[derive(Clone)]
pub struct GitReconnect(pub Rc<dyn Fn()>);

/// Route retained failures through the host without mounting a notice row.
pub(crate) fn observe_error(read: impl Fn() -> Option<String> + 'static) {
    use nsh_core::prelude::*;

    let notify = use_context::<GitFeedback>();
    let link_state = use_context::<GitLinkState>();
    let reconnect = use_context::<GitReconnect>();
    let last = RefCell::new(None);
    effect(move || {
        let next = read().filter(|error| !error.is_empty());
        if *last.borrow() != next {
            if let (Some(notify), Some(error)) = (&notify, &next) {
                let phase = link_state
                    .map(|state| state.0.get_untracked())
                    .unwrap_or(LinkPhase::Connected);
                match evaluate_error_text(RequestKind::BackgroundRead, error, phase) {
                    FailureDisposition::Silent => {}
                    FailureDisposition::WakeSilently => {
                        if let Some(reconnect) = &reconnect {
                            (reconnect.0)();
                        }
                    }
                    FailureDisposition::WakeAndNotify(text) => {
                        if let Some(reconnect) = &reconnect {
                            (reconnect.0)();
                        }
                        (notify.0)(text, FeedbackLevel::Error);
                    }
                    FailureDisposition::Notify(text) => {
                        (notify.0)(text, FeedbackLevel::Error);
                    }
                }
            }
            *last.borrow_mut() = next;
        }
    });
}
