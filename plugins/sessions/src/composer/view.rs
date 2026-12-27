//! The composer's NSH views: the retained editor panel, its bounded shelf
//! (Agent/connection and permission choices), Model/Thinking in the toolbar,
//! queue receipts, the existing-attachment tray and slash-completion menu.
//!
//! Agent, Model and Thinking use the same retained session settings controls.
use std::{cell::RefCell, rc::Rc};

use morino_domain::settings::shortcuts::ShortcutPreferences;
use morino_plugin_sdk::i18n::{
    I18n,
    message::{UiText, UiValue},
};
use morino_ui_kit::design::FeedbackLevel;

mod attachments;
mod completion;
mod context_meter;
mod controls;
mod draft_panel;
mod extension;
mod layout;
mod panel;
mod permissions;
#[cfg(test)]
mod probes;
mod queue;
mod selectors;

mod source_editor;

pub use attachments::{
    attachment_paste_sources, composer_attachment_tile, composer_attachment_tray,
};
pub(crate) use completion::draft_completion_panel;
pub use draft_panel::{DraftAttachment, DraftComposerPanel, draft_panel, draft_panel_with_ref};
pub(crate) use layout::ComposerDensityHost;
pub use layout::{
    ComposerDensity, composer_column, composer_picker_group, composer_surface,
    composer_textarea_height, composer_toolbar,
};
pub use panel::panel;
pub use selectors::{
    ComposerPickerKind, ComposerPickerOption, PickerAction, PickerSearch, composer_picker,
    composer_pill_picker, draft_target_picker, settings_picker,
};
pub use source_editor::{SourceEditor, SourceEditorEvent, source_editor};

/// Window-owned transient feedback sink; session state keeps the original result.
#[derive(Clone)]
pub struct ComposerFeedback(pub Rc<dyn Fn(UiText, FeedbackLevel)>);

/// Optional ref attached to the composer card surface for send-flight origin measurement.
#[derive(Clone)]
pub struct ComposerCardRef(pub nsh_core::prelude::ElementRef);

/// Observe authored feedback without reserving any space in the composer.
fn observe_feedback<K: PartialEq + 'static>(
    read: impl Fn() -> (K, Vec<(UiText, FeedbackLevel)>) + 'static,
) {
    use nsh_core::prelude::*;
    let notify = use_context::<ComposerFeedback>();
    let last = RefCell::new(None);
    effect(move || {
        let next = read();
        if last.borrow().as_ref() == Some(&next) {
            return;
        }
        if let Some(notify) = &notify {
            for (message, level) in &next.1 {
                if !message.is_empty()
                    && !last.borrow().as_ref().is_some_and(
                        |previous: &(K, Vec<(UiText, FeedbackLevel)>)| {
                            previous.0 == next.0 && previous.1.contains(&(message.clone(), *level))
                        },
                    )
                {
                    (notify.0)(message.clone(), *level);
                }
            }
        }
        *last.borrow_mut() = Some(next);
    });
}

/// Optional window-owned focus capability for this exact retained composer.
#[derive(Clone)]
pub struct ComposerFocus {
    pub ready: nsh_core::prelude::Memo<bool>,
}

#[derive(Clone, Copy)]
pub struct ComposerPaneActive(pub nsh_core::prelude::Memo<bool>);

/// The selected family for native text entry, shared across retained hosts.
#[derive(Clone, Copy)]
pub struct ComposerFont(pub nsh_core::prelude::Memo<Option<String>>);

/// Live client keymap shared by the two retained composer surfaces.
#[derive(Clone, Copy)]
pub struct ComposerShortcuts(pub nsh_core::prelude::Memo<ShortcutPreferences>);

impl ComposerShortcuts {
    pub fn hint(self) -> Option<String> {
        use morino_domain::settings::shortcuts::{Platform, Shortcut};
        self.0
            .get()
            .hint(Shortcut::ComposerSend, Platform::current())
    }
}

/// App-owned presentation handles for the retained editor. Grouping them does
/// not create a new focus owner or change the native editor's lifetime.
#[derive(Clone)]
pub struct ComposerOptions {
    pub ui_font_family: nsh_core::prelude::Memo<Option<String>>,
    pub focus: Option<ComposerFocus>,
}

/// The app's existing locale signal; presentation never creates a second locale owner.
type Translations = nsh_core::prelude::ReadSignal<Rc<RefCell<I18n>>>;

fn tr(
    copy: Translations,
    id: impl Into<morino_plugin_sdk::i18n::message::MessageRef>,
    args: &[(&'static str, UiValue)],
) -> String {
    let id = id.into();
    copy.with(|i18n| i18n.borrow_mut().tr_ref(id, args))
}
