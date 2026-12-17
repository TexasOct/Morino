//! The shelf above the native editor and actions: control and permission rows
//! that size themselves, so nothing here is hidden behind a scroll area.
use nsh_core::prelude::*;
use octarium_ui_kit::style::{self, space};

use super::{Translations, permissions, selectors};
use crate::composer::state::Composer;

fn shelf_max_height(available_height: f32) -> f32 {
    if !available_height.is_finite() || available_height <= 0.0 {
        return 240.0;
    }
    let roomy = (available_height * 0.28).clamp(150.0, 240.0);
    let compact = (available_height * 0.34).min(150.0).max(72.0);
    if available_height >= 536.0 {
        roomy
    } else {
        compact.min(available_height * 0.45)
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
                octarium_domain::RuntimeState::Retrying | octarium_domain::RuntimeState::Starting
            )
        });
        let notices = if suppressed {
            Vec::new()
        } else {
            vec![(octarium_i18n::message::UiText::verbatim(feedback.get()), {
                use octarium_ui_kit::design::FeedbackLevel;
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
            })]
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
                    row.permissions.is_empty() && row.session_settings.connect.is_none()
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
                .max_h(move || px(shelf_max_height(available_height.get())))
                .child(
                    view()
                        .flex_col()
                        .w_full()
                        .min_w(px(0.0))
                        .gap(px(space::XS))
                        .px(px(space::XS))
                        .pb(px(space::XS))
                        .child(selectors::session_controls(state.clone(), copy))
                        .child(permissions::permissions(state, copy)),
                ),
        )
}
