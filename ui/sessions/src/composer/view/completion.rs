//! Completion panel for `/` slash commands and `@` workspace file mentions.
//! The query scope, menu rows and insertion state live in
//! [`crate::composer::completion`]; this module only renders them.

use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, space, typography};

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
                octarium_ui_kit::design::FeedbackLevel::Warning,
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
            octarium_ui_kit::menu::overlay_card().w_full().child(
                octarium_ui_kit::style::quiet_scroll()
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
                                            format!(
                                                "{} {}",
                                                intent.preview_label(),
                                                intent.description
                                            )
                                        })
                                        .on_press(move || accept.accept_completion(&intent.get()))
                                        .bg(move || {
                                            if selected.completion_selected(&intent.get()) {
                                                style::tile_surface()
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

/// Shared `@` file-mention completion panel for the pre-session Draft Composer.
pub(crate) fn draft_panel(
    rows: Rc<dyn Fn() -> Vec<Intent>>,
    selected_intent: Rc<dyn Fn() -> Option<Intent>>,
    is_selected: Rc<dyn Fn(&Intent) -> bool>,
    accept: Rc<dyn Fn(&Intent)>,
    disabled: Rc<dyn Fn() -> bool>,
) -> impl IntoElement {
    let visible = rows.clone();
    let selection = computed(move || selected_intent());
    view()
        .flex_col()
        .gap(px(space::XS))
        .flex_none()
        .min_w_0()
        .w_full()
        .style_when(move || visible().is_empty(), |s| s.hidden())
        .mb(px(dimension::COMPLETION_BOTTOM))
        .child(preview(selection))
        .child(
            octarium_ui_kit::menu::overlay_card().w_full().child(
                octarium_ui_kit::style::quiet_scroll()
                    .w_full()
                    .max_h(px(dimension::COMPLETION_MAX_HEIGHT))
                    .child(
                        view()
                            .flex_col()
                            .items_start()
                            .w_full()
                            .min_w_0()
                            .p(px(space::XS))
                            .child(each(
                                move || {
                                    rows()
                                        .into_iter()
                                        .enumerate()
                                        .collect::<Vec<_>>()
                                },
                                |(index, intent)| (*index, intent.command.clone()),
                                move |item, _| {
                                    let intent = computed(move || item.get().1);
                                    let accept = accept.clone();
                                    let selected = is_selected.clone();
                                    let accessibility = is_selected.clone();
                                    let gate = disabled.clone();
                                    option(intent)
                                        .role(nsh_core::AccessibilityRole::Button)
                                        .accessibility_state(move || nsh_core::AccessibilityState {
                                            selected: accessibility(&intent.get()),
                                            ..nsh_core::AccessibilityState::default()
                                        })
                                        .disabled(move || gate())
                                        .label(move || {
                                            let intent = intent.get();
                                            format!(
                                                "{} {}",
                                                intent.preview_label(),
                                                intent.description
                                            )
                                        })
                                        .on_press(move || accept(&intent.get()))
                                        .bg(move || {
                                            if selected(&intent.get()) {
                                                style::tile_surface()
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
    octarium_ui_kit::menu::overlay_card()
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
                    .map(|row| row.preview_label())
                    .unwrap_or_default()
            })
            .modern_type(typography::COMPLETION)
            .font_weight(style::weight::MEDIUM)
            .text_color(style::color(ColorRole::Text))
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
            .style_when(
                move || {
                    selection
                        .get()
                        .is_none_or(|row| row.description.is_empty())
                },
                |s| s.hidden(),
            )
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
            text(move || intent.get().primary_label())
                .modern_type(typography::COMPLETION)
                .font_weight(style::weight::MEDIUM)
                .text_color(style::color(ColorRole::Text))
                .max_w(percentage(0.65))
                .flex_shrink(0.0)
                .text_left()
                .truncate(),
        )
        .child(
            text(move || {
                let row = intent.get();
                match (row.input_hint.as_deref(), row.description.is_empty()) {
                    (Some(hint), true) => hint.to_owned(),
                    (Some(hint), false) => format!("{hint} · {}", row.description),
                    (None, _) => row.description,
                }
            })
            .modern_type(typography::SECONDARY)
            .flex_1()
            .min_w_0()
            .text_left()
            .truncate()
            .style_when(
                move || {
                    let row = intent.get();
                    row.description.is_empty() && row.input_hint.is_none()
                },
                |s| s.hidden(),
            )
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

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::HashMap};

    use nsh_core::{
        ApproxTextEngine, Core, EventKind, EventPayload, MountItem, Points, Size, element::Root,
    };

    use super::*;
    use crate::composer::completion::Trigger;

    thread_local! {
        static ITEMS: RefCell<Option<Signal<Vec<Intent>>>> = const { RefCell::new(None) };
        static ACCEPTED: RefCell<Option<Intent>> = const { RefCell::new(None) };
    }

    #[component]
    fn Fixture() -> impl IntoElement {
        let items = signal(
            (0..30)
                .map(|index| Intent {
                    trigger: Trigger::Slash,
                    command: format!("command-{index}"),
                    description: format!("Description for command {index}"),
                    input_hint: None,
                    is_directory: false,
                    menu: 1,
                })
                .collect::<Vec<_>>(),
        );
        ITEMS.set(Some(items));
        view()
            .flex_col()
            .w_full()
            .child(view().label("advance menu").on_press(move || {
                items.update(|rows| {
                    for row in rows {
                        row.menu += 1;
                    }
                });
            }))
            .child(preview(computed(move || items.get().first().cloned())))
            .child(
                scroll()
                    .w_full()
                    .max_h(px(320.0))
                    .child(view().flex_col().w_full().child(each(
                        move || items.get().into_iter().enumerate().collect::<Vec<_>>(),
                        |(index, intent)| (*index, intent.command.clone()),
                        move |item, _| {
                            let intent = computed(move || item.get().1);
                            option(intent)
                                .label(move || format!("row {}", intent.get().command))
                                .on_press(move || ACCEPTED.set(Some(intent.get())))
                        },
                    ))),
            )
    }

    #[test]
    fn mounted_inline_options_are_left_aligned_dense_and_retain_current_menu_claims() {
        for (width, dark) in [(320.0, false), (320.0, true), (760.0, false), (760.0, true)] {
            let mut core = Core::new(ApproxTextEngine, Size::new(Points(width), Points(600.0)));
            core.set_components(nsh_base::registry());
            core.set_content_culling(false);
            core.set_environment(Environment {
                dark,
                ..Default::default()
            });
            core.set_appearance(if dark {
                nsh_core::platform::Appearance::Dark
            } else {
                nsh_core::platform::Appearance::Light
            });
            core.mount_root(&Root::new::<Fixture>(|| ()));
            let mut labels = HashMap::new();
            let mut texts = Vec::new();
            for item in core.commit().unwrap().items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        if let Some(label) = props.accessibility.label {
                            labels.insert(label.to_string(), id);
                        }
                    }
                    MountItem::Text { id, text, .. } => texts.push((id, text.text.clone())),
                    _ => {}
                }
            }
            let first = labels["row command-0"];
            let row = core.measure(first).unwrap();
            assert_eq!(row.frame.size.height.0, 32.0);
            let tenth = core.measure(labels["row command-9"]).unwrap();
            assert!((tenth.page.y.0 + 32.0 - row.page.y.0 - 320.0).abs() < 0.1);
            let command = texts
                .iter()
                .filter(|(_, text)| text == "/command-0")
                .map(|(id, _)| core.measure(*id).unwrap())
                .find(|bounds| bounds.page.y.0 >= row.page.y.0)
                .unwrap();
            let description = texts
                .iter()
                .filter(|(_, text)| text == "Description for command 0")
                .map(|(id, _)| core.measure(*id).unwrap())
                .find(|bounds| bounds.page.y.0 >= row.page.y.0)
                .unwrap();
            assert!(
                (command.page.x.0 - row.page.x.0 - dimension::COMPLETION_OPTION_INSET).abs() < 0.1
            );
            assert!(description.page.x.0 >= command.page.x.0 + command.frame.size.width.0);
            assert!(
                description.page.x.0 + description.frame.size.width.0
                    <= row.page.x.0 + row.frame.size.width.0 + 0.1
            );
            core.component_event(
                labels["advance menu"],
                EventKind::Press,
                &EventPayload::None,
            );
            if let Some(batch) = core.commit() {
                assert!(
                    !batch
                        .items
                        .iter()
                        .any(|item| matches!(item, MountItem::Remove { id } if *id == first))
                );
            }
            core.component_event(first, EventKind::Press, &EventPayload::None);
            core.commit();
            assert_eq!(
                ACCEPTED.take().unwrap().menu(),
                2,
                "retained rows must accept the current claim"
            );
            assert!(ITEMS.take().is_some());
        }
    }

    #[test]
    fn compact_menu_exposes_more_rows_and_respects_short_window_budget() {
        assert_eq!(menu_height(900.0), 320.0);
        assert!(menu_height(900.0) / dimension::COMPLETION_ROW_HEIGHT >= 10.0);
        assert_eq!(menu_height(400.0), 160.0);
        assert_eq!(menu_height(0.0), 72.0);
    }

    #[test]
    fn arrow_reveal_preserves_visible_rows_and_only_scrolls_overflow() {
        assert_eq!(reveal_offset(4.0, 44.0, 0.0, 320.0), None);
        assert_eq!(reveal_offset(268.0, 44.0, 0.0, 320.0), None);
        assert_eq!(reveal_offset(312.0, 44.0, 0.0, 320.0), Some(36.0));
        assert_eq!(reveal_offset(4.0, 44.0, 36.0, 320.0), Some(4.0));
        assert_eq!(reveal_offset(4.0, 44.0, 36.0, 0.0), None);
        assert_eq!(reveal_offset(f32::NAN, 44.0, 0.0, 320.0), None);
    }
}
