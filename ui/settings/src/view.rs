//! The Settings NSH page. [`panel`] owns its content, its trigger and the
//! appearance category; each other category is its own page section over the
//! same panel and selection.

use std::{cell::RefCell, rc::Rc};

use morino_ui_kit::design::FeedbackLevel;
mod fonts;
mod locale;
mod material;
mod navigation;
pub mod notifications;
mod preset;
mod shortcuts;

pub mod copy;
pub mod panel;
pub mod syntax;
pub mod updates;

/// Window-owned toast delivery; settings never reserve layout for feedback.
#[derive(Clone)]
pub struct SettingsFeedback(pub Rc<dyn Fn(String, FeedbackLevel)>);

fn observe_feedback<K: PartialEq + 'static>(
    read: impl Fn() -> (K, Vec<(String, FeedbackLevel)>) + 'static,
) {
    use nsh_core::prelude::*;
    let notify = use_context::<SettingsFeedback>();
    let last = RefCell::new(None::<(K, Vec<(String, FeedbackLevel)>)>);
    effect(move || {
        let next = read();
        if last
            .borrow()
            .as_ref()
            .is_some_and(|previous| previous.0 == next.0)
        {
            return;
        }
        if let Some(notify) = &notify {
            for (message, level) in &next.1 {
                if !message.is_empty()
                    && !last
                        .borrow()
                        .as_ref()
                        .is_some_and(|previous| previous.1.contains(&(message.clone(), *level)))
                {
                    (notify.0)(message.clone(), *level);
                }
            }
        }
        *last.borrow_mut() = Some(next);
    });
}
