//! Consolidated mobile Agent / Model / Thinking / Mode sheet triggered from
//! the composer toolbar's unified model control.
use nsh_core::{element::input, prelude::*};
use octarium_api::snapshots::SettingControl;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    brand::AgentMark,
    style::{
        self, ColorRole, ModernStyled, SurfaceRole, dimension, motion, shape, space, typography,
        weight,
    },
};

use super::{
    super::{Translations, tr},
    MenuScope, Slot, choice_mark, model_trigger_display, submission,
};
use crate::{composer::state::Composer, controller::AgentTarget};

#[derive(Clone, PartialEq, Eq)]
enum ChoiceSlot {
    Agent,
    Model,
    OptionGroup(Option<String>),
}

#[derive(Clone, PartialEq, Eq)]
enum SheetPage {
    Overview,
    ChoiceList(ChoiceSlot),
}

#[derive(Clone, PartialEq, Eq)]
struct MobileSettings {
    target: AgentTarget,
    agent: Option<SettingControl>,
    model: Option<SettingControl>,
    thinking: Option<SettingControl>,
    options: Option<SettingControl>,
}

fn selected_agent_mark(agent: Option<&SettingControl>) -> Option<&'static AgentMark> {
    agent.and_then(|control| {
        control
            .choices
            .iter()
            .filter(|choice| choice.selected)
            .find_map(choice_mark)
    })
}

fn options_summary(options: &SettingControl, copy: Translations) -> String {
    if !options.value.is_empty() {
        return options.value.clone();
    }
    let mut selected = options.choices.iter().filter(|choice| choice.selected);
    match (selected.next(), selected.next()) {
        (Some(choice), None) => choice.label.clone(),
        _ => tr(copy, MessageId::SettingsTitle, &[]),
    }
}

fn trigger_label(data: &MobileSettings, copy: Translations) -> (bool, String) {
    if data.model.as_ref().is_some_and(|c| c.loading) {
        return (true, tr(copy, MessageId::ComposerLoadingChoices, &[]));
    }
    if let Some(model) = &data.model
        && !model.value.trim().is_empty()
    {
        return (false, model_trigger_display(&model.value));
    }
    if let Some(agent) = &data.agent
        && !agent.value.trim().is_empty()
    {
        return (false, agent.value.clone());
    }
    if let Some(thinking) = &data.thinking
        && !thinking.value.trim().is_empty()
    {
        return (false, thinking.value.clone());
    }
    if let Some(options) = &data.options {
        return (false, options_summary(options, copy));
    }
    (false, tr(copy, MessageId::ComposerAgentSettings, &[]))
}

fn thinking_is_active(thinking: Option<&SettingControl>) -> bool {
    thinking.is_some_and(|control| {
        let val = control.value.trim().to_ascii_lowercase();
        !val.is_empty() && val != "off" && val != "none"
    })
}

fn matches_choice_query(query: &str, choice: &octarium_api::snapshots::SettingChoice) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty()
        || [&choice.id, &choice.label]
            .into_iter()
            .any(|value| value.to_lowercase().contains(&query))
        || choice
            .description
            .as_ref()
            .is_some_and(|value| value.to_lowercase().contains(&query))
        || choice
            .group
            .as_ref()
            .is_some_and(|value| value.to_lowercase().contains(&query))
}

fn count_pill(count: usize) -> impl IntoElement {
    view()
        .flex_none()
        .px(px(6.0))
        .py(px(1.0))
        .rounded_full()
        .bg(style::wash_surface())
        .border(px(dimension::BORDER))
        .border_color(style::line_border())
        .child(
            text(count.to_string())
                .modern_type(typography::TOOL_META)
                .text_color(style::color(ColorRole::Muted)),
        )
}

pub(super) fn trigger_and_sheet(state: Composer, copy: Translations) -> impl IntoElement {
    let open = signal(false);
    let page = signal(SheetPage::Overview);
    let choice_query = signal(String::new());
    let preview_index = signal(None::<usize>);

    let data_state = state.clone();
    let settings = computed(move || {
        data_state.current().get().and_then(|row| {
            let s = &row.session_settings;
            let target = s.target.clone()?;
            if s.agent.is_none() && s.model.is_none() && s.thinking.is_none() && s.options.is_none()
            {
                return None;
            }
            Some(MobileSettings {
                target,
                agent: s.agent.clone(),
                model: s.model.clone(),
                thinking: s.thinking.clone(),
                options: s.options.clone(),
            })
        })
    });

    let reset = move || {
        page.set(SheetPage::Overview);
        choice_query.set(String::new());
        preview_index.set(None);
    };

    effect(move || {
        if open.get() {
            on_back_press(move || {
                if page.get_untracked() != SheetPage::Overview {
                    page.set(SheetPage::Overview);
                    choice_query.set(String::new());
                    true
                } else {
                    open.set(false);
                    reset();
                    true
                }
            });
        }
    });

    let trigger = dynamic(move || {
        let Some(current) = settings.get() else {
            return view().flex_1().min_w(px(0.0)).into_element();
        };
        let mark = selected_agent_mark(current.agent.as_ref());
        let (is_loading, display) = trigger_label(&current, copy);
        let has_thinking = thinking_is_active(current.thinking.as_ref());
        let sheet_title = tr(copy, MessageId::ComposerAgentSettings, &[]);
        let a11y_label = if display == sheet_title {
            sheet_title
        } else {
            format!("{sheet_title}: {display}")
        };
        let mut button = style::press_feedback(
            nsh_base::button()
                .test_id("mobile-agent-settings-trigger")
                .flex_row()
                .items_center()
                .justify_start()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .max_w(percentage(1.0))
                .h(px(style::mobile_touch_target()))
                .px(px(space::XS))
                .gap(px(5.0))
                .rounded(px(style::shape::MOBILE_COMPOSER_CONTROL))
                .border_curve(style::mobile_border_curve())
                .bg(AdaptiveColor::TRANSPARENT)
                .hover(|s| s.bg(style::wash_surface()))
                .active(|s| s.bg(style::tile_surface()))
                .focus_visible(|s| {
                    s.outline(px(dimension::FOCUS_RING))
                        .outline_color(style::color(ColorRole::Focus))
                })
                .accessibility_label(Some(a11y_label.into()))
                .on_press(move || {
                    reset();
                    open.set(true);
                }),
            motion::PRESS_SCALE,
        );
        if let Some(mark) = mark {
            button = button.child(
                octarium_ui_kit::brand::composer_mark(mark)
                    .flex_none()
                    .text_color(style::color(ColorRole::Body))
                    .accessibility_elements_hidden(true),
            );
        }
        button = button.child(
            text(display)
                .min_w(px(0.0))
                .flex_shrink(1.0)
                .number_of_lines(1u32)
                .truncate()
                .modern_type(typography::COMPOSER_PICKER)
                .font_weight(style::weight::SELECTED_ROW)
                .text_color(style::color(ColorRole::Text)),
        );
        if has_thinking && !is_loading {
            button = button.child(
                style::icon("brain")
                    .w(px(12.0))
                    .h(px(12.0))
                    .flex_none()
                    .text_color(style::color(ColorRole::Accent))
                    .accessibility_elements_hidden(true),
            );
        }
        if !is_loading {
            button = button.child(
                style::icon("chevron-down")
                    .w(px(dimension::COMPACT_ICON))
                    .h(px(dimension::COMPACT_ICON))
                    .flex_none()
                    .text_color(style::color(ColorRole::Quiet))
                    .accessibility_elements_hidden(true),
            );
        }
        button.into_element()
    });

    let sheet_state = state;
    let sheet = nsh_base::sheet()
        .open(move || Some(open.get()))
        .side(Placement::Bottom)
        .close_on_escape(true)
        .close_on_backdrop_press(true)
        .close_on_swipe(true)
        .grabber(true)
        .grabber_style(|s| {
            s.w_full()
                .pt(px(space::SM))
                .pb(px(space::XS))
                .items_center()
                .justify_center()
        })
        .grabber_content(
            view()
                .w(px(dimension::MOBILE_SHEET_HANDLE_WIDTH))
                .h(px(dimension::MOBILE_SHEET_HANDLE_HEIGHT))
                .rounded_full()
                .bg(style::line_border())
                .accessibility_elements_hidden(true),
        )
        .backdrop_style(|s| s.bg(style::modal_scrim()))
        .popup_style(move |s| {
            let kb = keyboard_height().0;
            let vh = octarium_ui_kit::viewport::size().height.0;
            let avail = (vh - kb).max(260.0);
            let height = (avail * dimension::MOBILE_SHEET_HEIGHT_RATIO)
                .min(dimension::MOBILE_SHEET_MAX_HEIGHT)
                .max(260.0_f32.min(avail));
            s.flex_col()
                .w_full()
                .h(px(height))
                .max_h(percentage(if kb > 0.0 { 0.92 } else { 0.85 }))
                .rounded_t(px(style::shape::MOBILE_SHEET))
                .rounded_b(px(0.0))
                .border_curve(style::mobile_border_curve())
                .bg(style::surface_fill(SurfaceRole::Modal))
                .border_t(px(dimension::BORDER))
                .border_color(style::surface_edge(SurfaceRole::Modal))
                .shadow(style::popover_shadows_for(dark()))
                .overflow_hidden()
        })
        .accessibility_label(move || Some(tr(copy, MessageId::ComposerAgentSettings, &[]).into()))
        .on_open_change(move |event: &nsh_base::SheetEvent| {
            if let nsh_base::SheetEvent::OpenChange(next, _) = event {
                open.set(*next);
                if !*next {
                    reset();
                }
            }
        })
        .child(dynamic(move || {
            let state = sheet_state.clone();
            let header = view()
                .flex_row()
                .flex_none()
                .items_center()
                .justify_between()
                .px(px(space::SM))
                .py(px(space::XS))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(space::XS))
                        .child(when(
                            move || page.get() != SheetPage::Overview,
                            move || {
                                let target_size = style::mobile_touch_target();
                                style::press_feedback(
                                    nsh_base::button()
                                        .test_id("mobile-agent-settings-back")
                                        .flex_none()
                                        .w(px(target_size))
                                        .h(px(target_size))
                                        .items_center()
                                        .justify_center()
                                        .rounded_full()
                                        .bg(style::wash_surface())
                                        .text_color(style::color(ColorRole::Muted))
                                        .hover(|s| {
                                            s.bg(style::tile_surface())
                                                .text_color(style::color(ColorRole::Text))
                                        })
                                        .active(|s| s.bg(style::line_border()))
                                        .focus_visible(|s| {
                                            s.outline(px(dimension::FOCUS_RING))
                                                .outline_color(style::color(ColorRole::Focus))
                                        })
                                        .accessibility_label(move || {
                                            Some(tr(copy, MessageId::NavigatorHostBack, &[]).into())
                                        })
                                        .on_press(move || {
                                            page.set(SheetPage::Overview);
                                            choice_query.set(String::new());
                                        })
                                        .child(
                                            style::icon("chevron-left")
                                                .size(px(dimension::ICON))
                                                .accessibility_elements_hidden(true),
                                        ),
                                    motion::ICON_PRESS_SCALE,
                                )
                            },
                        ))
                        .child(
                            text(move || match page.get() {
                                SheetPage::Overview => {
                                    tr(copy, MessageId::ComposerAgentSettings, &[])
                                }
                                SheetPage::ChoiceList(ChoiceSlot::Agent) => {
                                    tr(copy, MessageId::WorkspaceDraftAgent, &[])
                                }
                                SheetPage::ChoiceList(ChoiceSlot::Model) => {
                                    tr(copy, MessageId::WorkspaceDraftModel, &[])
                                }
                                SheetPage::ChoiceList(ChoiceSlot::OptionGroup(group)) => {
                                    group.unwrap_or_else(|| tr(copy, MessageId::SettingsTitle, &[]))
                                }
                            })
                            .px(px(space::SM))
                            .modern_type(typography::HEADING)
                            .font_weight(weight::STRONG)
                            .text_color(style::color(ColorRole::Text))
                            .truncate(),
                        ),
                )
                .child(style::press_feedback(
                    nsh_base::button()
                        .test_id("mobile-agent-settings-close")
                        .flex_none()
                        .w(px(style::mobile_touch_target()))
                        .h(px(style::mobile_touch_target()))
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(style::wash_surface())
                        .text_color(style::color(ColorRole::Muted))
                        .hover(|s| {
                            s.bg(style::tile_surface())
                                .text_color(style::color(ColorRole::Text))
                        })
                        .active(|s| s.bg(style::line_border()))
                        .focus_visible(|s| {
                            s.outline(px(dimension::FOCUS_RING))
                                .outline_color(style::color(ColorRole::Focus))
                        })
                        .accessibility_label(move || {
                            Some(tr(copy, MessageId::SessionListClose, &[]).into())
                        })
                        .on_press(move || {
                            open.set(false);
                            reset();
                        })
                        .child(
                            style::icon("close")
                                .size(px(dimension::ICON))
                                .accessibility_elements_hidden(true),
                        ),
                    motion::ICON_PRESS_SCALE,
                ));

            let body = view()
                .flex_1()
                .min_h(px(0.0))
                .flex_col()
                .child(when(move || page.get() == SheetPage::Overview, {
                    let state = state.clone();
                    move || {
                        overview_body(
                            state.clone(),
                            settings,
                            page,
                            choice_query,
                            preview_index,
                            copy,
                        )
                    }
                }))
                .child(when(
                    move || page.get() != SheetPage::Overview,
                    move || choice_list_body(state.clone(), settings, choice_query, page, copy),
                ));

            view()
                .test_id("mobile-agent-settings-sheet")
                .flex_col()
                .flex_1()
                .w_full()
                .min_h(px(0.0))
                .pb(move || {
                    if keyboard_height().0 > 0.0 {
                        px(space::SM)
                    } else {
                        px(safe_area().bottom.0.max(space::LG))
                    }
                })
                .child(when(|| true, octarium_ui_kit::occlusion::modal))
                .child(header)
                .child(style::divider())
                .child(body)
        }));

    view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .child(trigger)
        .child(sheet)
}

fn card_shell() -> View {
    view()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .rounded(px(shape::MOBILE_CARD))
        .border_curve(style::mobile_border_curve())
        .bg(style::surface_fill(SurfaceRole::Card))
        .border(px(dimension::BORDER))
        .border_color(style::surface_edge(SurfaceRole::Card))
        .overflow_hidden()
}

fn overview_body(
    state: Composer,
    settings: Memo<Option<MobileSettings>>,
    page: Signal<SheetPage>,
    choice_query: Signal<String>,
    preview_index: Signal<Option<usize>>,
    copy: Translations,
) -> impl IntoElement {
    let thinking_state = state.clone();
    let options_state = state;
    scroll().flex_1().min_h(px(0.0)).w_full().child(
        view()
            .flex_col()
            .w_full()
            .min_w(px(0.0))
            .px(px(space::LG))
            .py(px(space::MD))
            .gap(px(space::MD))
            .child(dynamic(move || {
                let Some(data) = settings.get() else {
                    return view().into_element();
                };
                let mut col = view().flex_col().w_full().min_w(px(0.0)).gap(px(space::MD));
                if let Some(agent) = data.agent.clone() {
                    col = col.child(agent_card(agent, page, choice_query, copy));
                }
                if let Some(model) = data.model.clone() {
                    let mark = selected_agent_mark(data.agent.as_ref());
                    col = col.child(model_card(mark, model, page, choice_query, copy));
                }
                if let Some(mut thinking) = data.thinking.clone() {
                    if data.model.as_ref().is_some_and(|m| m.loading) {
                        thinking.loading = true;
                    }
                    col = col.child(thinking_card(
                        thinking_state.clone(),
                        data.target.clone(),
                        thinking,
                        preview_index,
                        copy,
                    ));
                }
                if let Some(options) = data.options.clone() {
                    col = col.child(options_card(
                        options_state.clone(),
                        data.target,
                        options,
                        page,
                        choice_query,
                        copy,
                    ));
                }
                col.into_element()
            })),
    )
}

fn agent_card(
    control: SettingControl,
    page: Signal<SheetPage>,
    choice_query: Signal<String>,
    copy: Translations,
) -> impl IntoElement {
    let mark = selected_agent_mark(Some(&control));
    let current_value = control.value;
    let count = control.choices.len();
    let mut right = view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .justify_end()
        .gap(px(6.0));
    if let Some(mark) = mark {
        right = right.child(
            octarium_ui_kit::brand::composer_mark(mark)
                .flex_none()
                .text_color(style::color(ColorRole::Body))
                .accessibility_elements_hidden(true),
        );
    }
    right = right.child(
        text(current_value)
            .min_w(px(0.0))
            .flex_shrink(1.0)
            .truncate()
            .modern_type(typography::UI)
            .text_color(style::color(ColorRole::Muted)),
    );
    if count > 4 {
        right = right.child(count_pill(count));
    }
    right = right.child(
        style::icon("chevron-right")
            .size(px(dimension::FILE_TREE_ICON))
            .flex_none()
            .text_color(style::color(ColorRole::Quiet))
            .accessibility_elements_hidden(true),
    );
    style::press_feedback(
        nsh_base::button()
            .test_id("mobile-sheet-agent-row")
            .flex_row()
            .items_center()
            .w_full()
            .min_w(px(0.0))
            .min_h(px(48.0))
            .px(px(space::MD))
            .py(px(space::SM))
            .gap(px(space::SM))
            .rounded(px(shape::MOBILE_CARD))
            .border_curve(style::mobile_border_curve())
            .bg(style::surface_fill(SurfaceRole::Card))
            .border(px(dimension::BORDER))
            .border_color(style::surface_edge(SurfaceRole::Card))
            .hover(|s| s.bg(style::wash_surface()))
            .active(|s| s.bg(style::tile_surface()))
            .focus_visible(|s| {
                s.outline(px(dimension::FOCUS_RING))
                    .outline_color(style::color(ColorRole::Focus))
            })
            .accessibility_label(move || Some(tr(copy, MessageId::WorkspaceDraftAgent, &[]).into()))
            .on_press(move || {
                choice_query.set(String::new());
                page.set(SheetPage::ChoiceList(ChoiceSlot::Agent));
            })
            .child(
                style::icon("layers")
                    .size(px(dimension::ICON))
                    .flex_none()
                    .text_color(style::color(ColorRole::Muted))
                    .accessibility_elements_hidden(true),
            )
            .child(
                text(move || tr(copy, MessageId::WorkspaceDraftAgent, &[]))
                    .flex_none()
                    .modern_type(typography::UI)
                    .font_weight(weight::MEDIUM)
                    .text_color(style::color(ColorRole::Text)),
            )
            .child(right),
        motion::ROW_PRESS_SCALE,
    )
}

fn model_card(
    mark: Option<&'static AgentMark>,
    control: SettingControl,
    page: Signal<SheetPage>,
    choice_query: Signal<String>,
    copy: Translations,
) -> impl IntoElement {
    let label = if control.loading {
        tr(copy, MessageId::ComposerLoadingChoices, &[])
    } else {
        control.value
    };
    let count = control.choices.len();
    let mut right = view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .justify_end()
        .gap(px(6.0));
    if let Some(mark) = mark {
        right = right.child(
            octarium_ui_kit::brand::composer_mark(mark)
                .flex_none()
                .text_color(style::color(ColorRole::Body))
                .accessibility_elements_hidden(true),
        );
    }
    right = right.child(
        text(label)
            .min_w(px(0.0))
            .flex_shrink(1.0)
            .truncate()
            .modern_type(typography::UI)
            .text_color(style::color(ColorRole::Muted)),
    );
    if count > 4 {
        right = right.child(count_pill(count));
    }
    right = right.child(
        style::icon("chevron-right")
            .size(px(dimension::FILE_TREE_ICON))
            .flex_none()
            .text_color(style::color(ColorRole::Quiet))
            .accessibility_elements_hidden(true),
    );
    style::press_feedback(
        nsh_base::button()
            .test_id("mobile-sheet-model-row")
            .flex_row()
            .items_center()
            .w_full()
            .min_w(px(0.0))
            .min_h(px(48.0))
            .px(px(space::MD))
            .py(px(space::SM))
            .gap(px(space::SM))
            .rounded(px(shape::MOBILE_CARD))
            .border_curve(style::mobile_border_curve())
            .bg(style::surface_fill(SurfaceRole::Card))
            .border(px(dimension::BORDER))
            .border_color(style::surface_edge(SurfaceRole::Card))
            .hover(|s| s.bg(style::wash_surface()))
            .active(|s| s.bg(style::tile_surface()))
            .focus_visible(|s| {
                s.outline(px(dimension::FOCUS_RING))
                    .outline_color(style::color(ColorRole::Focus))
            })
            .accessibility_label(move || Some(tr(copy, MessageId::WorkspaceDraftModel, &[]).into()))
            .on_press(move || {
                choice_query.set(String::new());
                page.set(SheetPage::ChoiceList(ChoiceSlot::Model));
            })
            .child(
                text(move || tr(copy, MessageId::WorkspaceDraftModel, &[]))
                    .flex_none()
                    .modern_type(typography::UI)
                    .font_weight(weight::MEDIUM)
                    .text_color(style::color(ColorRole::Text)),
            )
            .child(right),
        motion::ROW_PRESS_SCALE,
    )
}

fn thinking_card(
    state: Composer,
    target: AgentTarget,
    control: SettingControl,
    preview_index: Signal<Option<usize>>,
    copy: Translations,
) -> impl IntoElement {
    let choices = control.choices.clone();
    let selected_index = choices.iter().position(|c| c.selected).unwrap_or(0);
    let fallback_label = control.value.clone();
    let labels: Vec<String> = choices.iter().map(|c| c.label.clone()).collect();
    let header_labels = labels.clone();
    let active_idx = move || preview_index.get().unwrap_or(selected_index);
    let active_value_label = move || {
        preview_index
            .get()
            .and_then(|idx| header_labels.get(idx).cloned())
            .unwrap_or_else(|| fallback_label.clone())
    };
    let mut card = card_shell()
        .test_id("mobile-sheet-thinking-card")
        .p(px(space::MD))
        .gap(px(space::SM))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::SM))
                .child(
                    style::icon("brain")
                        .size(px(dimension::ICON))
                        .flex_none()
                        .text_color(style::color(ColorRole::Accent))
                        .accessibility_elements_hidden(true),
                )
                .child(
                    text(move || tr(copy, MessageId::WorkspaceDraftThinking, &[]))
                        .modern_type(typography::UI)
                        .font_weight(weight::MEDIUM)
                        .text_color(style::color(ColorRole::Text)),
                )
                .child(view().flex_1().min_w(px(0.0)))
                .child(
                    view()
                        .test_id("mobile-sheet-thinking-badge")
                        .flex_none()
                        .px(px(space::SM + 2.0))
                        .py(px(space::XXS))
                        .rounded_full()
                        .bg(style::selection_surface())
                        .border(px(dimension::BORDER))
                        .border_color(style::selection_border())
                        .child(
                            text(active_value_label)
                                .modern_type(typography::SECONDARY)
                                .font_weight(weight::STRONG)
                                .text_color(style::color(ColorRole::Accent)),
                        ),
                ),
        );

    if choices.len() >= 2 {
        let scope = MenuScope {
            target,
            control: control.clone(),
            slot: Slot::Thinking,
        };
        let count = choices.len();
        let all_disabled = control.loading || choices.iter().all(|c| !c.enabled);
        let max_idx = (count - 1) as f64;
        let first_label = labels.first().cloned().unwrap_or_default();
        let last_label = labels.last().cloned().unwrap_or_default();
        let commit_state = state.clone();
        let commit_choices = choices.clone();
        let slider_scope = scope.clone();

        let mut ticks_inner = view().relative().w_full().h_full();
        for idx in 0..count {
            let frac = idx as f32 / (count - 1) as f32;
            ticks_inner = ticks_inner.child(
                view()
                    .absolute()
                    .top(relative(0.5))
                    .left(relative(frac))
                    .translate_x(relative(-0.5))
                    .translate_y(relative(-0.5))
                    .w(px(2.5))
                    .h(px(14.0))
                    .rounded_full()
                    .bg(move || {
                        if idx <= active_idx() {
                            style::tint(ColorRole::Accent, 0.85)
                        } else {
                            style::tint(ColorRole::Muted, 0.45)
                        }
                    }),
            );
        }
        let ticks_overlay = view()
            .test_id("mobile-sheet-thinking-ticks")
            .absolute()
            .inset(px(0.0))
            .px(px(12.0))
            .pointer_events(PointerEvents::None)
            .accessibility_elements_hidden(true)
            .child(ticks_inner);

        let slider = nsh_base::slider()
            .test_id("mobile-sheet-thinking-slider")
            .min(0.0)
            .max(max_idx)
            .step(1.0)
            .value(move || {
                let idx = active_idx();
                Some(nsh_base::SliderValue::Single(idx as f64))
            })
            .disabled(all_disabled)
            .accessibility_label(move || {
                Some(tr(copy, MessageId::WorkspaceDraftThinking, &[]).into())
            })
            .track_style(|s| {
                s.w_full()
                    .h(px(dimension::MOBILE_TOUCH))
                    .px(px(12.0))
                    .justify_center()
            })
            .indicator_style(|s| {
                s.w_full()
                    .h(px(6.0))
                    .rounded_full()
                    .bg(style::wash_surface())
                    .border(px(dimension::BORDER))
                    .border_color(style::line_border())
            })
            .range_style(|s| {
                s.h_full()
                    .rounded_full()
                    .bg(style::color(ColorRole::Accent))
            })
            .thumb_class(move || {
                Some(SharedString::from(if reduce_motion() {
                    ""
                } else {
                    "active:scale-110 data-dragging:scale-110"
                }))
            })
            .thumb_style(|s| {
                s.w(px(24.0))
                    .h(px(24.0))
                    .rounded_full()
                    .bg(style::color(ColorRole::ControlThumb))
                    .border(px(1.5))
                    .border_color(style::color(ColorRole::Accent))
                    .shadow(style::popover_shadows())
                    .style_when(
                        || !reduce_motion(),
                        |s| {
                            s.transition_transform()
                                .duration(motion::FEEDBACK_MS)
                                .ease_bezier(0.22, 1.0, 0.36, 1.0)
                        },
                    )
            })
            .render_thumb(|_: &nsh_base::SliderThumbContext| {
                view().size_full().items_center().justify_center().child(
                    view()
                        .size(px(6.0))
                        .rounded_full()
                        .bg(style::color(ColorRole::Accent)),
                )
            })
            .on_change(move |val: &nsh_base::SliderValue| {
                let idx = val.start().round().max(0.0) as usize;
                preview_index.set(Some(idx));
            })
            .on_change_end(move |val: &nsh_base::SliderValue| {
                preview_index.set(None);
                let idx = val.start().round().max(0.0) as usize;
                if let Some(choice) = commit_choices.get(idx)
                    && choice.enabled
                    && !choice.selected
                {
                    let command = submission(&slider_scope, choice);
                    if !commit_state.session_settings_disabled(&command) {
                        commit_state.session_settings(command);
                    }
                }
            });

        let stops = if count <= 5 {
            let mut row = view()
                .test_id("mobile-sheet-thinking-stops")
                .flex_row()
                .items_center()
                .w_full()
                .gap(px(space::XXS));
            for (idx, choice) in choices.iter().enumerate() {
                let command = submission(&scope, choice);
                let enabled_command = command.clone();
                let enabled_state = state.clone();
                let press_state = state.clone();
                let advertised = choice.enabled;
                let is_selected = choice.selected;
                let choice_enabled = move || {
                    advertised && !enabled_state.session_settings_disabled(&enabled_command)
                };
                let mut button = nsh_base::button()
                    .test_id("mobile-sheet-thinking-stop")
                    .flex_row()
                    .items_center()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(28.0))
                    .px(px(space::XXS))
                    .rounded(px(shape::CONTROL))
                    .disabled(move || all_disabled || !choice_enabled())
                    .disabled_style(move |s| {
                        s.opacity(move || style::availability_opacity(!advertised, 1.0))
                    })
                    .on_press(move || {
                        preview_index.set(None);
                        if !is_selected && !press_state.session_settings_disabled(&command) {
                            press_state.session_settings(command.clone());
                        }
                    });
                button = if idx == 0 {
                    button.justify_start()
                } else if idx + 1 == count {
                    button.justify_end()
                } else {
                    button.justify_center()
                };
                button = button.child(
                    text(choice.label.clone())
                        .modern_type(typography::SECONDARY)
                        .font_weight(weight::REGULAR)
                        .style_when(
                            move || active_idx() == idx,
                            |s| s.font_weight(weight::STRONG),
                        )
                        .text_color(move || {
                            style::color(if active_idx() == idx {
                                ColorRole::Accent
                            } else {
                                ColorRole::Muted
                            })
                        })
                        .truncate(),
                );
                row = row.child(style::press_feedback(button, motion::ROW_PRESS_SCALE));
            }
            row
        } else {
            view()
                .test_id("mobile-sheet-thinking-stops")
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(first_label)
                        .modern_type(typography::SECONDARY)
                        .text_color(style::color(ColorRole::Muted)),
                )
                .child(
                    text(last_label)
                        .modern_type(typography::SECONDARY)
                        .text_color(style::color(ColorRole::Muted)),
                )
        };

        card = card
            .child(
                view()
                    .relative()
                    .w_full()
                    .h(px(dimension::MOBILE_TOUCH))
                    .child(ticks_overlay)
                    .child(slider),
            )
            .child(stops);
    } else if let Some(only) = choices.first() {
        card = card.child(
            text(only.label.clone())
                .modern_type(typography::SECONDARY)
                .text_color(style::color(ColorRole::Muted)),
        );
    }
    card
}

fn options_card(
    state: Composer,
    target: AgentTarget,
    control: SettingControl,
    page: Signal<SheetPage>,
    choice_query: Signal<String>,
    copy: Translations,
) -> impl IntoElement {
    let scope = MenuScope {
        target,
        control: control.clone(),
        slot: Slot::Options,
    };
    let total_choices = control.choices.len();
    let mut groups: Vec<(Option<String>, Vec<octarium_api::snapshots::SettingChoice>)> = Vec::new();
    for choice in control.choices.iter() {
        if let Some((_, rows)) = groups.iter_mut().find(|(group, _)| group == &choice.group) {
            rows.push(choice.clone());
        } else {
            groups.push((choice.group.clone(), vec![choice.clone()]));
        }
    }
    let use_drilldown = groups.len() > 1 || total_choices > 3;
    let mut card = card_shell().test_id("mobile-sheet-options-card");
    if use_drilldown {
        for (idx, (group_key, choices)) in groups.into_iter().enumerate() {
            if idx > 0 {
                card = card.child(style::divider());
            }
            let heading = group_key
                .clone()
                .unwrap_or_else(|| tr(copy, MessageId::SettingsTitle, &[]));
            let selected_label = choices
                .iter()
                .find(|c| c.selected)
                .map(|c| c.label.clone())
                .unwrap_or_default();
            let count = choices.len();
            let slot_group = group_key;
            let mut right = view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .justify_end()
                .gap(px(6.0))
                .child(
                    text(selected_label)
                        .min_w(px(0.0))
                        .flex_shrink(1.0)
                        .truncate()
                        .modern_type(typography::UI)
                        .text_color(style::color(ColorRole::Muted)),
                );
            if count > 4 {
                right = right.child(count_pill(count));
            }
            right = right.child(
                style::icon("chevron-right")
                    .size(px(dimension::FILE_TREE_ICON))
                    .flex_none()
                    .text_color(style::color(ColorRole::Quiet))
                    .accessibility_elements_hidden(true),
            );
            card = card.child(style::press_feedback(
                nsh_base::button()
                    .test_id("mobile-sheet-option-group-row")
                    .flex_row()
                    .items_center()
                    .w_full()
                    .min_w(px(0.0))
                    .min_h(px(48.0))
                    .px(px(space::MD))
                    .py(px(space::SM))
                    .gap(px(space::SM))
                    .hover(|s| s.bg(style::wash_surface()))
                    .active(|s| s.bg(style::tile_surface()))
                    .on_press(move || {
                        choice_query.set(String::new());
                        page.set(SheetPage::ChoiceList(ChoiceSlot::OptionGroup(
                            slot_group.clone(),
                        )));
                    })
                    .child(
                        text(heading)
                            .flex_none()
                            .modern_type(typography::UI)
                            .font_weight(weight::MEDIUM)
                            .text_color(style::color(ColorRole::Text)),
                    )
                    .child(right),
                motion::ROW_PRESS_SCALE,
            ));
        }
        return card;
    }

    card = card.p(px(space::MD)).gap(px(space::SM));
    for (group_label, choices) in groups {
        let heading = group_label.unwrap_or_else(|| tr(copy, MessageId::SettingsTitle, &[]));
        let mut section = view().flex_col().gap(px(space::XS)).child(
            text(heading)
                .modern_type(typography::PICKER_GROUP)
                .text_color(style::color(ColorRole::Muted))
                .px(px(space::XS)),
        );
        for choice in choices {
            let command = submission(&scope, &choice);
            let enabled_state = state.clone();
            let enabled_command = command.clone();
            let press_state = state.clone();
            let advertised = choice.enabled;
            let selected = choice.selected;
            let choice_enabled =
                move || advertised && !enabled_state.session_settings_disabled(&enabled_command);
            let mut content = view()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .items_start()
                .child(
                    text(choice.label.clone())
                        .modern_type(typography::UI)
                        .text_color(style::color(ColorRole::Text))
                        .truncate(),
                );
            if let Some(description) = &choice.description
                && !description.trim().is_empty()
            {
                content = content.child(
                    text(description.clone())
                        .modern_type(typography::PICKER_DETAIL)
                        .text_color(style::color(ColorRole::Muted))
                        .truncate(),
                );
            }
            let mut row = style::press_feedback(
                nsh_base::button()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .min_w(px(0.0))
                    .min_h(px(style::mobile_touch_target()))
                    .px(px(space::SM))
                    .py(px(space::XS))
                    .gap(px(space::SM))
                    .rounded(px(shape::MOBILE_ROW))
                    .border_curve(style::mobile_border_curve())
                    .bg(if selected {
                        style::selection_surface().into()
                    } else {
                        AdaptiveColor::TRANSPARENT
                    })
                    .hover(|s| s.bg(style::wash_surface()))
                    .active(|s| s.bg(style::tile_surface()))
                    .disabled(move || !choice_enabled())
                    .disabled_style(move |s| {
                        s.opacity(move || style::availability_opacity(!advertised, 1.0))
                    })
                    .on_press(move || {
                        if !press_state.session_settings_disabled(&command) {
                            press_state.session_settings(command.clone());
                        }
                    })
                    .child(content),
                motion::ROW_PRESS_SCALE,
            );
            if selected {
                row = row.child(
                    style::icon("check")
                        .size(px(dimension::FILE_TREE_ICON))
                        .flex_none()
                        .text_color(style::color(ColorRole::Accent))
                        .accessibility_elements_hidden(true),
                );
            }
            section = section.child(row);
        }
        card = card.child(section);
    }
    card
}

fn choice_list_body(
    state: Composer,
    settings: Memo<Option<MobileSettings>>,
    choice_query: Signal<String>,
    page: Signal<SheetPage>,
    copy: Translations,
) -> impl IntoElement {
    let show_search = computed(move || {
        let Some(data) = settings.get() else {
            return false;
        };
        match page.get() {
            SheetPage::Overview => false,
            SheetPage::ChoiceList(ChoiceSlot::Model) => true,
            SheetPage::ChoiceList(ChoiceSlot::Agent) => {
                data.agent.is_some_and(|c| c.choices.len() >= 6)
            }
            SheetPage::ChoiceList(ChoiceSlot::OptionGroup(group)) => {
                data.options.is_some_and(|c| {
                    c.choices
                        .iter()
                        .filter(|choice| choice.group == group)
                        .count()
                        >= 6
                })
            }
        }
    });
    let search_bar = when(
        move || show_search.get(),
        move || {
            view()
                .flex_none()
                .px(px(space::LG))
                .py(px(space::SM))
                .child(
                    input()
                        .test_id("mobile-sheet-model-search")
                        .w_full()
                        .min_w(px(0.0))
                        .h(px(style::mobile_touch_target()))
                        .px(px(space::MD + 2.0))
                        .modern_type(typography::UI)
                        .text_color(style::color(ColorRole::Text))
                        .placeholder_color(octarium_ui_kit::input::placeholder_quiet)
                        .placeholder(move || tr(copy, MessageId::SessionModelSearch, &[]))
                        .bg(style::surface_fill(SurfaceRole::DialogField))
                        .border(px(dimension::BORDER))
                        .border_color(style::surface_edge(SurfaceRole::DialogField))
                        .rounded(px(shape::MOBILE_INPUT))
                        .border_curve(style::mobile_border_curve())
                        .focus(|s| {
                            s.border_color(style::tint(
                                ColorRole::Focus,
                                style::surface::FIELD_FOCUS,
                            ))
                        })
                        .style_when(
                            || !reduce_motion(),
                            |s| {
                                s.transition_colors()
                                    .duration(motion::FEEDBACK_MS)
                                    .ease_out()
                            },
                        )
                        .value(move || choice_query.get())
                        .on_change(move |value: &str| choice_query.set(value.to_owned())),
                )
        },
    );

    let list = scroll()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .child(dynamic(move || {
            let Some(data) = settings.get() else {
                return view().into_element();
            };
            let current_page = page.get();
            let (slot, control, group_filter) = match current_page {
                SheetPage::Overview => return view().into_element(),
                SheetPage::ChoiceList(ChoiceSlot::Agent) => {
                    let Some(agent) = data.agent else {
                        return view().into_element();
                    };
                    (Slot::Agent, agent, None)
                }
                SheetPage::ChoiceList(ChoiceSlot::Model) => {
                    let Some(model) = data.model else {
                        return view().into_element();
                    };
                    (Slot::Model, model, None)
                }
                SheetPage::ChoiceList(ChoiceSlot::OptionGroup(group)) => {
                    let Some(options) = data.options else {
                        return view().into_element();
                    };
                    (Slot::Options, options, Some(group))
                }
            };
            let query = choice_query.get();
            let scope = MenuScope {
                target: data.target,
                control: control.clone(),
                slot,
            };
            let mut groups: Vec<(Option<String>, Vec<octarium_api::snapshots::SettingChoice>)> =
                Vec::new();
            for choice in control.choices.iter().filter(|choice| {
                group_filter
                    .as_ref()
                    .is_none_or(|filter| &choice.group == filter)
                    && matches_choice_query(&query, choice)
            }) {
                if let Some((_, rows)) = groups.iter_mut().find(|(group, _)| group == &choice.group)
                {
                    rows.push(choice.clone());
                } else {
                    groups.push((choice.group.clone(), vec![choice.clone()]));
                }
            }
            if groups.is_empty() {
                return view()
                    .px(px(space::LG))
                    .py(px(space::MD))
                    .child(
                        text(move || tr(copy, MessageId::SessionModelsNoMatch, &[]))
                            .modern_type(typography::PICKER_DETAIL)
                            .text_color(style::color(ColorRole::Muted)),
                    )
                    .into_element();
            }
            let show_group_headers = group_filter.is_none();
            let mut col = view()
                .flex_col()
                .w_full()
                .min_w(px(0.0))
                .px(px(space::LG))
                .py(px(space::SM))
                .gap(px(space::SM));
            for (group_label, choices) in groups {
                let mut section = view().flex_col().w_full().min_w(px(0.0));
                if show_group_headers && let Some(label) = group_label {
                    section = section.child(
                        text(label)
                            .modern_type(typography::PICKER_GROUP)
                            .text_color(style::color(ColorRole::Quiet))
                            .px(px(space::SM))
                            .pt(px(space::SM))
                            .pb(px(space::XS)),
                    );
                }
                for choice in choices {
                    let command = submission(&scope, &choice);
                    let enabled_state = state.clone();
                    let enabled_command = command.clone();
                    let press_state = state.clone();
                    let advertised = choice.enabled;
                    let selected = choice.selected;
                    let choice_enabled = move || {
                        advertised && !enabled_state.session_settings_disabled(&enabled_command)
                    };
                    let mark = (slot == Slot::Agent)
                        .then(|| choice_mark(&choice))
                        .flatten();
                    let mut content = view()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .items_start()
                        .child(
                            text(choice.label.clone())
                                .modern_type(typography::UI)
                                .text_color(style::color(ColorRole::Text))
                                .number_of_lines(2u32),
                        );
                    if let Some(description) = &choice.description
                        && !description.trim().is_empty()
                    {
                        content = content.child(
                            text(description.clone())
                                .modern_type(typography::PICKER_DETAIL)
                                .text_color(style::color(ColorRole::Muted))
                                .number_of_lines(2u32),
                        );
                    }
                    let mut row = style::press_feedback(
                        nsh_base::button()
                            .test_id(match slot {
                                Slot::Agent => "mobile-sheet-agent-option",
                                Slot::Model => "mobile-sheet-model-option",
                                Slot::Options => "mobile-sheet-option-choice",
                                Slot::Thinking => "mobile-sheet-thinking-option",
                            })
                            .flex_row()
                            .items_center()
                            .w_full()
                            .min_w(px(0.0))
                            .min_h(px(style::mobile_touch_target()))
                            .px(px(space::SM))
                            .py(px(space::XS))
                            .gap(px(space::SM))
                            .rounded(px(shape::MOBILE_ROW))
                            .border_curve(style::mobile_border_curve())
                            .bg(if selected {
                                style::selection_surface().into()
                            } else {
                                AdaptiveColor::TRANSPARENT
                            })
                            .hover(|s| s.bg(style::wash_surface()))
                            .active(|s| s.bg(style::tile_surface()))
                            .disabled(move || !choice_enabled())
                            .disabled_style(move |s| {
                                s.opacity(move || style::availability_opacity(!advertised, 1.0))
                            })
                            .on_press(move || {
                                if !press_state.session_settings_disabled(&command) {
                                    press_state.session_settings(command.clone());
                                    choice_query.set(String::new());
                                    page.set(SheetPage::Overview);
                                }
                            }),
                        motion::ROW_PRESS_SCALE,
                    );
                    if let Some(mark) = mark {
                        row = row.child(
                            octarium_ui_kit::brand::mark_icon(mark)
                                .w(px(dimension::MENU_ICON))
                                .h(px(dimension::MENU_ICON))
                                .flex_none()
                                .text_color(style::color(ColorRole::Body))
                                .accessibility_elements_hidden(true),
                        );
                    }
                    row = row.child(content);
                    if selected {
                        row = row.child(
                            style::icon("check")
                                .size(px(dimension::FILE_TREE_ICON))
                                .flex_none()
                                .text_color(style::color(ColorRole::Accent))
                                .accessibility_elements_hidden(true),
                        );
                    }
                    section = section.child(row);
                }
                col = col.child(section);
            }
            col.into_element()
        }));

    view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .child(search_bar)
        .child(list)
}
