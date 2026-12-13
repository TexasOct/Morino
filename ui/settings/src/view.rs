//! The Settings NSH page. [`panel`] owns its content, its trigger and the
//! appearance category; each other category is its own page section over the
//! same panel and selection.

#![allow(
    dead_code,
    reason = "category controls exist before every external owner mounts its side"
)]

mod fonts;
mod locale;
mod material;
mod navigation;
mod preset;
mod shortcuts;

pub mod copy;
pub mod panel;
pub mod syntax;
pub mod updates;

/// Window-owned toast delivery; settings never reserve layout for feedback.
#[derive(Clone)]
pub struct SettingsFeedback(
    pub std::rc::Rc<dyn Fn(String, octarium_ui_theme::design::FeedbackLevel)>,
);

fn observe_feedback<K: PartialEq + 'static>(
    read: impl Fn() -> (K, Vec<(String, octarium_ui_theme::design::FeedbackLevel)>) + 'static,
) {
    use nsh_core::prelude::*;
    let notify = use_context::<SettingsFeedback>();
    let last = std::cell::RefCell::new(
        None::<(K, Vec<(String, octarium_ui_theme::design::FeedbackLevel)>)>,
    );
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
