//! Sidebar trailing resize grip and accessible width adjustment.

use nsh_base::{HandleEdge, resize_handle};
use nsh_core::{AccessibilityActionDef, AccessibilityValue, prelude::*};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::style::{self, ColorRole, dimension};

use super::tr;
use crate::nsh::{app::Locale, shell::ShellState};

pub(super) fn resize_edge_grip(
    state: ShellState,
    floating: Memo<bool>,
    visible: Memo<bool>,
    width: Memo<f32>,
    copy: Locale,
) -> impl IntoElement {
    let drag_origin = signal(None::<f32>);
    let user_width = state.nav_user_width;
    let window_width = state.width;
    let disabled = computed(move || floating.get() || !visible.get() || state.blocked());
    let clamp = move |w: f32| {
        let max_w = (window_width.get_untracked() - dimension::WORKSPACE_MIN)
            .clamp(dimension::NAVIGATION_MIN, dimension::NAVIGATION_MAX);
        w.clamp(dimension::NAVIGATION_MIN, max_w)
    };

    style::resize_target()
        .focus_visible(|s| s.bg(style::tint(ColorRole::Focus, 0.15)))
        .disabled_style(|s| s.opacity(1.0))
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .right(px(0.0))
        .z_index(4)
        .w(px(dimension::DRAWER_RESIZE_TARGET))
        .style_when(move || floating.get() || !visible.get(), |s| s.hidden())
        .disabled(move || disabled.get())
        .optional_label(move || Some(tr(copy, MessageId::ShellResizeNavigation).into()))
        .accessibility_value(move || {
            let max_w = (window_width.get() - dimension::WORKSPACE_MIN)
                .clamp(dimension::NAVIGATION_MIN, dimension::NAVIGATION_MAX);
            Some(AccessibilityValue {
                min: Some(dimension::NAVIGATION_MIN),
                max: Some(max_w),
                now: Some(width.get()),
                ..Default::default()
            })
        })
        .accessibility_actions(vec![
            AccessibilityActionDef {
                name: "increment".into(),
                label: None,
            },
            AccessibilityActionDef {
                name: "decrement".into(),
                label: None,
            },
        ])
        .on_accessibility_action(move |action: &str| {
            if disabled.get_untracked() {
                return;
            }
            let delta = match action {
                "increment" => dimension::RESIZE_STEP,
                "decrement" => -dimension::RESIZE_STEP,
                _ => return,
            };
            user_width.set(Some(clamp(width.get_untracked() + delta)));
        })
        .child(
            view()
                .w_full()
                .h_full()
                .accessibility_elements_hidden(true)
                .child(
                    resize_handle()
                        .edge(HandleEdge::Trailing)
                        .w(px(dimension::DRAWER_RESIZE_TARGET))
                        .disabled(move || disabled.get())
                        .on_drag_start(move || {
                            if !disabled.get_untracked() {
                                drag_origin.set(Some(width.get_untracked()));
                            }
                        })
                        .on_drag_move(move |offset: &Points| {
                            if !disabled.get_untracked()
                                && let Some(origin) = drag_origin.get_untracked()
                                && offset.0.is_finite()
                            {
                                user_width.set(Some(clamp(origin + offset.0)));
                            }
                        })
                        .on_drag_end(move |offset: &Points| {
                            let allowed = !disabled.get_untracked();
                            if allowed
                                && let Some(origin) = drag_origin.get_untracked()
                                && offset.0.is_finite()
                            {
                                user_width.set(Some(clamp(origin + offset.0)));
                            }
                            drag_origin.set(None);
                        }),
                ),
        )
}
