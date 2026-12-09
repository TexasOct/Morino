use std::rc::Rc;

use nsh_core::prelude::*;

use crate::nsh::{ui::notifications::Notifications, window::ViewState};

pub(super) fn install(state: &ViewState) -> Notifications {
    let notifications = Notifications::new();
    provide_context(notifications);
    provide_context(octarium_ui_browser::view::BrowserFeedback(Rc::new(
        move |message, level| notifications.publish_at(message, level),
    )));
    provide_context(octarium_ui_sessions::composer::view::ComposerFeedback(
        Rc::new(move |message, level| notifications.publish_at(message, level)),
    ));
    provide_context(octarium_ui_files::view::FilesFeedback(Rc::new(
        move |message, level| notifications.publish_at(message, level),
    )));
    provide_context(octarium_ui_git::view::GitFeedback(Rc::new(
        move |message, level| notifications.publish_at(message, level),
    )));
    provide_context(octarium_ui_settings::view::SettingsFeedback(Rc::new(
        move |message, level| {
            notifications.publish_at(octarium_i18n::message::UiText::verbatim(message), level)
        },
    )));
    provide_context(octarium_ui_sessions::subagents::view::SubagentsFeedback(
        Rc::new(move |message, level| {
            notifications.publish_at(octarium_i18n::message::UiText::verbatim(message), level)
        }),
    ));
    provide_context(octarium_ui_terminal::view::TerminalFeedback(Rc::new(
        move |message, level| {
            notifications.publish_at(octarium_i18n::message::UiText::verbatim(message), level)
        },
    )));
    let errors = state.model;
    notifications.observe_error(move || errors.with(|m| m.error.clone()));
    let layout_preferences_error = state.layout_preferences_error;
    notifications.observe_error(move || layout_preferences_error.get());
    // Retained browser failures belong to the one window-level notification
    // owner, not to a file pane that may remount or exist in multiple leaves.
    let stores = state.stores.clone();
    let error_stores = stores.clone();
    notifications.observe_error(move || {
        octarium_ui_files::store::with_store(&error_stores, |store| store.view.error.clone())
            .flatten()
    });
    notifications.observe_error(move || {
        octarium_ui_files::store::with_store(&stores, |store| store.view.preferences_error.clone())
            .flatten()
    });
    notifications
}
