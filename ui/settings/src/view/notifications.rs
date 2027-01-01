//! Notifications settings page over the shared `SettingsPanel` selection and
//! live OS notification status bridge (authorization is never persisted).

use std::rc::Rc;

use morino_ui_kit::{
    badge::{BadgeTone, chip},
    button::{ButtonSize, ButtonTone, labeled_button},
    control::switch,
    style::{self, ColorRole, ModernStyled, space},
};
use nsh_core::prelude::*;

use super::panel::SettingsPanel;
use crate::style::{
    dimension::SETTINGS_ROW_INSET_Y,
    typography::{SETTINGS_NOTE, SETTINGS_ROW},
};

/// Live OS notification permission / bundle status reported by the host adapter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotificationSystemStatus {
    Unsupported,
    NeedsBundle,
    #[default]
    NotDetermined,
    Denied,
    Authorized,
}

/// Host-supplied bridge for querying OS notification status and invoking OS prompts.
#[derive(Clone)]
pub struct NotificationSystemBridge {
    pub status: Signal<NotificationSystemStatus>,
    pub request_permission: Rc<dyn Fn()>,
    pub open_system_settings: Rc<dyn Fn()>,
}

pub(super) fn category(panel: SettingsPanel) -> impl IntoElement {
    let copy = panel.copy;
    let feedback = panel.feedback;
    let blocked = panel.interaction_blocked();
    let bridge_signal = panel.notification_bridge;
    let status_signal = computed(move || {
        bridge_signal.with(|b| {
            b.as_ref()
                .map_or(NotificationSystemStatus::Unsupported, |bridge| {
                    bridge.status.get()
                })
        })
    });
    let has_bridge = computed(move || bridge_signal.with(|b| b.is_some()));

    let p_system = panel.clone();
    let p_sound = panel.clone();
    let p_badge = panel.clone();
    let p_completion = panel.clone();

    let system_enabled = computed(move || feedback.get().preferences.notifications.system_enabled);
    let sound_enabled = computed(move || feedback.get().preferences.notifications.sound_enabled);
    let badge_enabled = computed(move || feedback.get().preferences.notifications.badge_enabled);
    let completion_enabled =
        computed(move || feedback.get().preferences.notifications.notify_on_completion);

    view()
        .flex_col()
        .py(px(SETTINGS_ROW_INSET_Y))
        .modern_type(SETTINGS_ROW)
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(space::SM))
                .pb(px(space::SM))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::SM))
                        .child(
                            text(move || {
                                copy.text(
                                    crate::i18n::SettingsMessage::SettingsNotificationsStatusLabel,
                                )
                            })
                            .modern_type(SETTINGS_ROW)
                            .text_color(style::color(ColorRole::Text)),
                        )
                        .child(
                            chip(BadgeTone::Neutral)
                                .test_id("settings-notifications-status")
                                .child(
                                    text(move || {
                                        let key = match status_signal.get() {
                                            NotificationSystemStatus::Authorized => {
                                                crate::i18n::SettingsMessage::SettingsNotificationsStatusAuthorized
                                            }
                                            NotificationSystemStatus::Denied => {
                                                crate::i18n::SettingsMessage::SettingsNotificationsStatusDenied
                                            }
                                            NotificationSystemStatus::NotDetermined => {
                                                crate::i18n::SettingsMessage::SettingsNotificationsStatusNotDetermined
                                            }
                                            NotificationSystemStatus::NeedsBundle => {
                                                crate::i18n::SettingsMessage::SettingsNotificationsStatusNeedsBundle
                                            }
                                            NotificationSystemStatus::Unsupported => {
                                                crate::i18n::SettingsMessage::SettingsNotificationsStatusUnsupported
                                            }
                                        };
                                        copy.text(key)
                                    })
                                    .modern_type(SETTINGS_NOTE)
                                    .text_color(style::color(ColorRole::Body)),
                                ),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::SM))
                        .child(when(
                            move || {
                                status_signal.get() == NotificationSystemStatus::NotDetermined
                                    && has_bridge.get()
                            },
                            move || {
                                labeled_button(
                                    ButtonTone::AccentSoft,
                                    ButtonSize::Compact,
                                    "bell",
                                )
                                .test_id("settings-notifications-request-permission")
                                .disabled_style(|s| s.opacity(1.0))
                                .disabled(move || blocked.get())
                                .on_press(move || {
                                    if !blocked.get() {
                                        bridge_signal.with_untracked(|b| {
                                            if let Some(bridge) = b {
                                                (bridge.request_permission)();
                                            }
                                        });
                                    }
                                })
                                .child(text(move || {
                                    copy.text(
                                        crate::i18n::SettingsMessage::SettingsNotificationsRequestPermission,
                                    )
                                }))
                            },
                        ))
                        .child(when(
                            move || {
                                status_signal.get() == NotificationSystemStatus::Denied
                                    && has_bridge.get()
                            },
                            move || {
                                labeled_button(
                                    ButtonTone::Secondary,
                                    ButtonSize::Compact,
                                    "external-link",
                                )
                                .test_id("settings-notifications-open-system")
                                .disabled_style(|s| s.opacity(1.0))
                                .disabled(move || blocked.get())
                                .on_press(move || {
                                    if !blocked.get() {
                                        bridge_signal.with_untracked(|b| {
                                            if let Some(bridge) = b {
                                                (bridge.open_system_settings)();
                                            }
                                        });
                                    }
                                })
                                .child(text(move || {
                                    copy.text(
                                        crate::i18n::SettingsMessage::SettingsNotificationsOpenSystemSettings,
                                    )
                                }))
                            },
                        )),
                ),
        )
        .child(crate::style::settings_hairline().mb(px(space::SM)))
        .child(
            switch(
                move || system_enabled.get(),
                move || blocked.get(),
                move || copy.text(crate::i18n::SettingsMessage::SettingsNotificationsSystem),
                move |next| {
                    if blocked.get() {
                        return;
                    }
                    let mut prefs = p_system.feedback.get_untracked().preferences.notifications;
                    prefs.system_enabled = next;
                    p_system.choose_notifications(prefs);
                    if next
                        && status_signal.get_untracked() == NotificationSystemStatus::NotDetermined
                    {
                        bridge_signal.with_untracked(|b| {
                            if let Some(bridge) = b {
                                (bridge.request_permission)();
                            }
                        });
                    }
                },
            )
            .test_id("settings-notifications-system")
            .disabled_style(|s| s.opacity(1.0))
            .child(crate::style::setting_label_stack(
                move || copy.text(crate::i18n::SettingsMessage::SettingsNotificationsSystem),
                Some(move || {
                    copy.text(crate::i18n::SettingsMessage::SettingsNotificationsSystemHint)
                }),
            )),
        )
        .child(crate::style::settings_hairline().my(px(space::SM)))
        .child(
            switch(
                move || sound_enabled.get(),
                move || blocked.get(),
                move || copy.text(crate::i18n::SettingsMessage::SettingsNotificationsSound),
                move |next| {
                    if blocked.get() {
                        return;
                    }
                    let mut prefs = p_sound.feedback.get_untracked().preferences.notifications;
                    prefs.sound_enabled = next;
                    p_sound.choose_notifications(prefs);
                },
            )
            .test_id("settings-notifications-sound")
            .disabled_style(|s| s.opacity(1.0))
            .child(crate::style::setting_label_stack(
                move || copy.text(crate::i18n::SettingsMessage::SettingsNotificationsSound),
                Some(move || {
                    copy.text(crate::i18n::SettingsMessage::SettingsNotificationsSoundHint)
                }),
            )),
        )
        .child(crate::style::settings_hairline().my(px(space::SM)))
        .child(
            switch(
                move || badge_enabled.get(),
                move || blocked.get(),
                move || copy.text(crate::i18n::SettingsMessage::SettingsNotificationsBadge),
                move |next| {
                    if blocked.get() {
                        return;
                    }
                    let mut prefs = p_badge.feedback.get_untracked().preferences.notifications;
                    prefs.badge_enabled = next;
                    p_badge.choose_notifications(prefs);
                },
            )
            .test_id("settings-notifications-badge")
            .disabled_style(|s| s.opacity(1.0))
            .child(crate::style::setting_label_stack(
                move || copy.text(crate::i18n::SettingsMessage::SettingsNotificationsBadge),
                Some(move || {
                    copy.text(crate::i18n::SettingsMessage::SettingsNotificationsBadgeHint)
                }),
            )),
        )
        .child(crate::style::settings_hairline().my(px(space::SM)))
        .child(
            switch(
                move || completion_enabled.get(),
                move || blocked.get(),
                move || copy.text(crate::i18n::SettingsMessage::SettingsNotificationsCompletion),
                move |next| {
                    if blocked.get() {
                        return;
                    }
                    let mut prefs =
                        p_completion.feedback.get_untracked().preferences.notifications;
                    prefs.notify_on_completion = next;
                    p_completion.choose_notifications(prefs);
                },
            )
            .test_id("settings-notifications-completion")
            .disabled_style(|s| s.opacity(1.0))
            .child(crate::style::setting_label_stack(
                move || copy.text(crate::i18n::SettingsMessage::SettingsNotificationsCompletion),
                Some(move || {
                    copy.text(crate::i18n::SettingsMessage::SettingsNotificationsCompletionHint)
                }),
            )),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_notification_status_is_not_determined() {
        assert_eq!(
            NotificationSystemStatus::default(),
            NotificationSystemStatus::NotDetermined
        );
    }
}
