//! The shelf above the native editor and actions: control and permission rows
//! that size themselves, so nothing here is hidden behind a scroll area.
use morino_ui_kit::{
    design::breakpoint::MOBILE_TYPING_KEYBOARD,
    style::{self, space},
};
use nsh_core::prelude::*;

use super::{Translations, permissions, selectors};
use crate::{
    composer::state::Composer,
    style::dimension::{MOBILE_SHELF_MAX, MOBILE_SHELF_TYPING_MAX},
};

fn shelf_max_height(available_height: f32) -> f32 {
    if !available_height.is_finite() || available_height <= 0.0 {
        return 240.0;
    }
    // Match the Phase B composer shelf: keep a full question card (header,
    // options and actions) visible while still bounding temporary information.
    let roomy = (available_height * 0.42).clamp(240.0, 340.0);
    let compact = (available_height * 0.42).clamp(110.0, 220.0);
    if available_height >= 536.0 {
        roomy
    } else {
        compact.min(available_height * 0.55)
    }
}

pub(super) fn controls(
    state: Composer,
    available_height: Signal<f32>,
    copy: Translations,
) -> impl IntoElement {
    let current = state.current();
    let feedback = selectors::settings_feedback(state.clone());
    super::observe_feedback(move || {
        let suppressed = current.get().is_some_and(|row| {
            matches!(
                row.state,
                morino_domain::RuntimeState::Retrying | morino_domain::RuntimeState::Starting
            )
        });
        let notices = if suppressed {
            Vec::new()
        } else {
            vec![(
                morino_plugin_sdk::i18n::message::UiText::verbatim(feedback.get()),
                {
                    use morino_ui_kit::design::FeedbackLevel;
                    current.get().map_or(FeedbackLevel::Info, |row| {
                        if row
                            .session_settings
                            .connect
                            .as_ref()
                            .is_some_and(|c| c.error.is_some())
                            || [&row.session_settings.model, &row.session_settings.thinking]
                                .into_iter()
                                .flatten()
                                .any(|c| c.error.is_some())
                        {
                            FeedbackLevel::Error
                        } else {
                            FeedbackLevel::Info
                        }
                    })
                },
            )]
        };
        (current.get().map(|row| row.key.clone()), notices)
    });
    view()
        .flex_col()
        .flex_none()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .w_full()
        .style_when(
            move || {
                current.get().is_none_or(|row| {
                    row.extension.is_none()
                        && row.permissions.is_empty()
                        && row.session_settings.connect.is_none()
                })
            },
            |s| s.hidden(),
        )
        .child(
            style::quiet_scroll()
                .flex_none()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .max_h(move || {
                    let available = available_height.get();
                    if style::is_mobile_layout() {
                        if keyboard_height().0 > MOBILE_TYPING_KEYBOARD {
                            px(MOBILE_SHELF_TYPING_MAX)
                        } else if available.is_finite() && available > 0.0 {
                            px((available * 0.42).min(MOBILE_SHELF_MAX))
                        } else {
                            px(MOBILE_SHELF_MAX)
                        }
                    } else {
                        px(shelf_max_height(available))
                    }
                })
                .child(
                    view()
                        .flex_col()
                        .w_full()
                        .min_w(px(0.0))
                        .gap(px(space::XS))
                        .px(px(space::XS))
                        .pb(px(space::XS))
                        .child(super::extension::question(state.clone(), copy))
                        .child(selectors::session_controls(state.clone(), copy))
                        .child(permissions::permissions(state, copy)),
                ),
        )
}
