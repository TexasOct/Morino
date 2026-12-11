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

use nsh_core::prelude::{AnyElement, IntoElement};
use octarium_i18n::message::MessageId;
use octarium_ui_window::{PageDescriptor, PageId, Surface, plugin::PageContribution};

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

/// Settings content mounted in the shell's retained window destination.
pub struct SettingsPage(pub panel::SettingsPanel);

impl SettingsPage {
    /// Descriptor of the Settings window page.
    pub const DESCRIPTOR: PageDescriptor = PageDescriptor {
        id: PageId("octarium.settings/preferences"),
        title: MessageId::SettingsTitle,
        icon: "settings",
    };

    /// Build the page element under the host's current NSH owner.
    fn mount(self) -> AnyElement {
        self.0.page().into_element()
    }
}

/// The Settings page as a plugin contribution, for the window kernel's page
/// list. This is the crate's single page entry.
pub fn page(panel: panel::SettingsPanel) -> PageContribution {
    PageContribution::new(Surface::Window, SettingsPage::DESCRIPTOR, move || {
        SettingsPage(panel.clone()).mount()
    })
}
