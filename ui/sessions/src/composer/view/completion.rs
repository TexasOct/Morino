//! Slash-completion panel. The query scope, menu rows and insertion state are
//! [`crate::composer::completion`]; this module only renders them.

use nsh_core::prelude::*;
use octarium_ui_theme::style::{self, ColorRole, ModernStyled, dimension, space, typography};

use crate::composer::{completion::Intent, state::Composer};

/// A bounded suggestion list beside (not replacing) the retained native editor.
pub(super) fn panel(state: Composer, available_height: Signal<f32>) -> impl IntoElement {
    let rows = state.clone();
    let warning_state = state.clone();
    let warning = computed(move || warning_state.completion_warning());
    let current = state.current();
    super::observe_feedback(move || {
        (
            current.get().map(|row| row.key.clone()),
            vec![(
                octarium_i18n::message::UiText::verbatim(warning.get()),
                octarium_ui_theme::design::FeedbackLevel::Warning,
            )],
        )
    });
    let visible = state.clone();
    let selection_state = state.clone();
    let selection = computed(move || selection_state.completion_selected_intent());
    let viewport = element_ref();
    let content = element_ref();
    view()
        .flex_col()
        .gap(px(space::XS))
        .flex_none()
        .min_w_0()
        .w_full()
        .style_when(move || visible.completion_rows().is_empty(), |s| s.hidden())
        .mb(px(dimension::COMPLETION_BOTTOM))
        .child(preview(selection))
        .child(
            octarium_ui_component::menu::overlay_card().w_full().child(
                octarium_ui_theme::style::quiet_scroll()
                    .element_ref(&viewport)
                    .w_full()
                    .max_h(move || px(menu_height(available_height.get())))
                    .child(
                        view()
                            .element_ref(&content)
                            .flex_col()
                            .items_start()
                            .w_full()
                            .min_w_0()
                            .p(px(space::XS))
                            .child(each(
                                move || {
                                    rows.completion_rows()
                                        .into_iter()
                                        .enumerate()
                                        .collect::<Vec<_>>()
                                },
                                |(index, intent)| (*index, intent.command.clone()),
                                move |item, _| {
                                    // Menu claims change on each arrow. Keep the row owner,
                                    // but read its CURRENT claim for every action/reveal.
                                    let intent = computed(move || item.get().1);
                                    let accept = state.clone();
                                    let selected = state.clone();
                                    let gate = state.clone();
                                    let accessibility = state.clone();
                                    let row = element_ref();
                                    reveal_selected(state.clone(), intent, viewport, content, row);
                                    option(intent)
                                        .role(nsh_core::AccessibilityRole::Button)
                                        .element_ref(&row)
                                        .accessibility_state(move || nsh_core::AccessibilityState {
                                            selected: accessibility
                                                .completion_selected(&intent.get()),
                                            ..nsh_core::AccessibilityState::default()
                                        })
                                        .disabled(move || gate.completion_accept_disabled())
                                        .label(move || {
                                            let intent = intent.get();
                                            format!("/{} {}", intent.command, intent.description)
                                        })
                                        .on_press(move || accept.accept_completion(&intent.get()))
                                        .bg(move || {
                                            if selected.completion_selected(&intent.get()) {
                                                style::color(ColorRole::Hover).into()
                                            } else {
                                                AdaptiveColor::TRANSPARENT
                                            }
                                        })
                                },
                            )),
                    ),
            ),
        )
}

fn preview(selection: Memo<Option<Intent>>) -> View {
    octarium_ui_component::menu::overlay_card()
        .flex_col()
        .items_start()
        .w_full()
        .px(px(dimension::COMPLETION_OPTION_INSET))
        .py(px(space::SM))
        .gap(px(space::XS))
        .style_when(move || selection.get().is_none(), |s| s.hidden())
        .child(
            text(move || {
                selection
                    .get()
                    .map(|row| format!("/{}", row.command))
                    .unwrap_or_default()
            })
            .modern_type(typography::COMPLETION)
            .text_left()
            .w_full()
            .truncate(),
        )
        .child(
            text(move || {
                selection
                    .get()
                    .map(|row| row.description)
                    .unwrap_or_default()
            })
            .modern_type(typography::SECONDARY)
            .text_left()
            .w_full()
            .truncate()
            .text_color(style::color(ColorRole::Muted)),
        )
}

/// Compact single-line options, like the reference's command + inline help.
/// Full strings remain available in the selected preview and accessibility.
fn option(intent: Memo<Intent>) -> View {
    style::row()
        .flex_row()
        .items_center()
        .justify_start()
        .flex_none()
        .h(px(dimension::COMPLETION_ROW_HEIGHT))
        .min_h(px(dimension::COMPLETION_ROW_HEIGHT))
        .px(px(dimension::COMPLETION_OPTION_INSET))
        .py(px(0.0))
        .gap(px(dimension::COMPLETION_OPTION_GAP))
        .rounded(px(style::shape::COMPLETION_OPTION))
        .child(
            text(move || format!("/{}", intent.get().command))
                .modern_type(typography::COMPLETION)
                .max_w(percentage(0.65))
                .flex_shrink(0.0)
                .text_left()
                .truncate(),
        )
        .child(
            text(move || intent.get().description)
                .modern_type(typography::SECONDARY)
                .flex_1()
                .min_w_0()
                .text_left()
                .truncate()
                .style_when(move || intent.get().description.is_empty(), |s| s.hidden())
                .text_color(style::color(ColorRole::Muted)),
        )
}

fn menu_height(available_height: f32) -> f32 {
    (available_height * 0.4).clamp(
        dimension::COMPLETION_ROW_HEIGHT * 2.0 + space::XS * 2.0,
        dimension::COMPLETION_MAX_HEIGHT,
    )
}

/// Scroll only enough to expose the selected row, never jump an already
/// visible selection to the top. All coordinates come from one layout commit.
fn reveal_offset(row_y: f32, row_height: f32, scroll_y: f32, viewport: f32) -> Option<f32> {
    if ![row_y, row_height, scroll_y, viewport]
        .into_iter()
        .all(f32::is_finite)
        || viewport <= 0.0
    {
        return None;
    }
    if row_y < scroll_y {
        Some(row_y.max(0.0))
    } else if row_y + row_height > scroll_y + viewport {
        Some((row_y + row_height - viewport).max(0.0))
    } else {
        None
    }
}

#[cfg(test)]
mod tests;

/// Measure real row/content geometry, then reject late work for any other claim.
/// Already visible selections keep the current scroll offset.
fn reveal_selected(
    state: Composer,
    intent: Memo<Intent>,
    viewport: ElementRef,
    content: ElementRef,
    row: ElementRef,
) {
    effect(move || {
        let intent = intent.get();
        if !state.completion_selected(&intent) {
            return;
        }
        let Some(policy) = state.completion_reveal_policy(&intent) else {
            return;
        };
        if policy.menu != intent.menu() {
            return;
        }
        let state = state.clone();
        let intent = intent.clone();
        // Both requests observe the layout of the same outgoing commit.
        let row_measurement = row.measure();
        let content_measurement = content.measure();
        let viewport_measurement = viewport.measure();
        spawn(async move {
            let (Some(row_bounds), Some(content_bounds), Some(viewport_bounds)) = (
                row_measurement.await,
                content_measurement.await,
                viewport_measurement.await,
            ) else {
                return;
            };
            if state.completion_reveal_policy(&intent).as_ref() != Some(&policy)
                || !state.completion_selected(&intent)
            {
                return;
            }
            if let Some(y) = reveal_offset(
                row_bounds.page.y.0 - content_bounds.page.y.0,
                row_bounds.frame.size.height.0,
                viewport_bounds.page.y.0 - content_bounds.page.y.0,
                viewport_bounds.frame.size.height.0,
            ) {
                viewport.scroll_to(point(px(0.0), px(y)), false);
            }
        });
    });
}
