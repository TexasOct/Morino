//! Searchable platform catalog plus explicit custom-family fallback.
use nsh_base::{SelectItem, SelectValue};
use nsh_core::{
    element::{Composition, SubmitBehavior, input},
    prelude::*,
};
use octarium_domain::settings::fonts::{
    FontPreferences, FontTarget, MAX_TERMINAL_FONT_SIZE, MIN_TERMINAL_FONT_SIZE, terminal_font_size,
};
use octarium_ui_theme::style::{self, ColorRole, ModernStyled, dimension, space, weight};

use super::{
    copy::{Copy, MessageId as T},
    panel::SettingsPanel,
};

#[cfg(test)]
pub(super) fn category(panel: SettingsPanel) -> impl IntoElement {
    let copy = panel.copy;
    view()
        .flex_col()
        .child(
            text(move || copy.text(T::SettingsFontsHint))
                .modern_type(style::typography::SETTINGS_INTRO)
                .text_color(style::color(ColorRole::Muted))
                .mb(px(dimension::SETTINGS_PARAGRAPH_GAP)),
        )
        .child(row(panel.clone(), FontTarget::Unified))
        .child(row(panel.clone(), FontTarget::Ui))
        .child(row(panel.clone(), FontTarget::File))
        .child(row(panel.clone(), FontTarget::Terminal))
        .child(
            text(move || copy.text(T::SettingsFontEntryHint))
                .modern_secondary()
                .mt(px(space::LG)),
        )
}

pub(super) fn row(panel: SettingsPanel, target: FontTarget) -> impl IntoElement {
    let feedback = panel.feedback;
    let copy = panel.copy;
    let composing = panel.composing;
    let interaction_blocked = panel.interaction_blocked();
    let search_composing = panel.search_composing;
    let picker_open = panel.font_picker_open;
    let expanded = signal(false);
    let import_picker_open = panel.syntax_picker_open;
    // Selection is permitted inside the popup; other page actions remain pinned.
    let blocked =
        computed(move || composing.get() || search_composing.get() || import_picker_open.get());
    let draft = signal(String::new());
    let custom = signal(false);
    let choose = panel.clone();
    let inventory = panel.font_catalog;
    let apply = panel.clone();
    let family = panel.font_family(target);
    let title = title(target);
    let stepper = font_size_stepper(panel.clone(), target);
    let controls_width =
        dimension::SETTINGS_FONT_SELECT + dimension::SETTINGS_FONT_STEPPER + space::SM;
    let resolved_size = panel.resolved_font_size(target);
    let reset = panel.clone();
    let inherit = if target == FontTarget::Unified {
        T::SettingsFontSystem
    } else {
        T::SettingsFontInherit
    };
    view()
        .flex_col()
        .modern_type(style::typography::SETTINGS_ROW)
        .py(px(dimension::SETTINGS_FONT_ROW_INSET_Y))
        // Wrap against the space the form gives this row, not window(): GPUI
        // Fast can report the hidden runner instead of the visible window.
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_start()
                .gap(px(dimension::SETTINGS_SECTION_GAP))
                .child(
                    view()
                        .flex_col()
                        .w(px(dimension::SETTINGS_LABEL_MIN))
                        .flex_grow(1.0)
                        .min_w(px(0.0))
                        .max_w(percentage(1.0))
                        .child(
                            text(move || copy.text(title))
                                .modern_type(style::typography::SETTINGS_TITLE)
                                .font_weight(weight::EMPHASIS),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_start()
                        .gap(px(space::SM))
                        .w(px(controls_width))
                        .max_w(percentage(1.0))
                        .min_w(px(0.0))
                        .child(
                            view()
                                .flex_col()
                                .w(px(dimension::SETTINGS_FONT_SELECT))
                                .flex_grow(1.0)
                                .max_w(percentage(1.0))
                                .min_w(px(0.0))
                                .gap(px(space::SM))
                                .child(
                                    style::settings_select()
                                        .w_full()
                                        .items(move || {
                                            let mut items = vec![
                                                SelectItem::new("inherit", copy.text(inherit)),
                                                SelectItem::new(
                                                    "custom",
                                                    copy.text(T::SettingsFontEntry),
                                                ),
                                            ];
                                            inventory.with(|inventory| {
                                                items.extend(inventory.iter().flatten().map(
                                                    |name| {
                                                        SelectItem::new(
                                                            format!("family:{name}"),
                                                            SharedString::from(
                                                                std::sync::Arc::<str>::from(
                                                                    name.as_str(),
                                                                ),
                                                            ),
                                                        )
                                                    },
                                                ));
                                            });
                                            items
                                        })
                                        .value(move || {
                                            SelectValue::Controlled(
                                                feedback
                                                    .get()
                                                    .preferences
                                                    .fonts
                                                    .get(target)
                                                    .map(|name| {
                                                        SharedString::from(format!("family:{name}"))
                                                    })
                                                    .or_else(|| {
                                                        Some(SharedString::from("inherit"))
                                                    }),
                                            )
                                        })
                                        .searchable(true)
                                        .on_open_change(move |event: &nsh_base::SelectEvent| {
                                            if let nsh_base::SelectEvent::OpenChange(open, _) =
                                                event
                                            {
                                                expanded.set(*open);
                                                picker_open.set(*open);
                                            }
                                        })
                                        .search_placeholder(move || {
                                            SharedString::from(copy.text(T::SettingsFontSearch))
                                        })
                                        .search_accessibility_label(move || {
                                            Some(copy.text(T::SettingsFontSearch).into())
                                        })
                                        .search_test_id(format!("font-search-{target:?}"))
                                        .accessibility_label(move || {
                                            Some(
                                                format!(
                                                    "{}: {}",
                                                    copy.text(title),
                                                    copy.text(T::SettingsFontSearch)
                                                )
                                                .into(),
                                            )
                                        })
                                        .disabled(move || blocked.get())
                                        .search_style(|s| {
                                            s.modern_search_field()
                                                .bg(style::color(ColorRole::Inset))
                                                .border_color(style::color(ColorRole::InputBorder))
                                        })
                                        .search_class("focus:!border-[var(--ring)]")
                                        .empty(
                                            text(move || copy.text(T::SettingsSearchEmpty))
                                                .p(px(space::SM)),
                                        )
                                        .on_change(move |value: &Option<SharedString>| {
                                            if blocked.get() {
                                                return;
                                            }
                                            match value.as_ref().map(AsRef::as_ref) {
                                                Some("custom") => custom.set(true),
                                                Some("inherit") => {
                                                    choose.choose_font(target, None);
                                                    custom.set(false);
                                                }
                                                Some(value) => {
                                                    if let Some(name) =
                                                        value.strip_prefix("family:")
                                                        && inventory.with(|v| {
                                                            v.as_ref().is_ok_and(|names| {
                                                                names.iter().any(|n| n == name)
                                                            })
                                                        })
                                                    {
                                                        choose.choose_font(
                                                            target,
                                                            Some(name.to_owned()),
                                                        );
                                                        custom.set(false);
                                                    }
                                                }
                                                None => {}
                                            }
                                        })
                                        .trigger(
                                            octarium_ui_component::input::select_trigger(
                                                "case-sensitive",
                                                move || {
                                                    feedback
                                                        .get()
                                                        .preferences
                                                        .fonts
                                                        .get(target)
                                                        .map_or_else(
                                                            || copy.text(inherit),
                                                            str::to_owned,
                                                        )
                                                },
                                                move || expanded.get(),
                                            )
                                            .disabled_style(|s| s.opacity(1.0)),
                                        ),
                                )
                                .child(
                                    input()
                                        .style_when(move || !custom.get(), |s| s.hidden())
                                        .label(move || copy.text(title))
                                        .placeholder(move || copy.text(T::SettingsFontEntry))
                                        .value(move || draft.get())
                                        .disabled_style(|s| s.opacity(1.0))
                                        .disabled(move || {
                                            search_composing.get()
                                                || picker_open.get()
                                                || import_picker_open.get()
                                        })
                                        .on_change(move |value: &str| {
                                            if !search_composing.get()
                                                && !picker_open.get()
                                                && !import_picker_open.get()
                                            {
                                                draft.set(value.to_owned());
                                            }
                                        })
                                        .on_composition_change(move |event: &Composition| {
                                            composing.set(event.composing)
                                        })
                                        .w_full()
                                        .modern_value_field()
                                        .focus(|s| s.border_color(style::color(ColorRole::Accent))),
                                ),
                        )
                        .child(stepper),
                ),
        )
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .justify_end()
                .gap(px(space::SM))
                .mt(px(space::SM))
                .style_when(move || !custom.get(), |s| s.hidden())
                .child(
                    octarium_ui_component::button::labeled_button(
                        octarium_ui_component::button::ButtonTone::Secondary,
                        octarium_ui_component::button::ButtonSize::Default,
                        "check",
                    )
                    .accessibility_label(move || Some(copy.text(T::SessionSettingsApply).into()))
                    .disabled_style(move |s| {
                        s.opacity(move || {
                            style::availability_opacity(draft.get().trim().is_empty(), 1.0)
                        })
                    })
                    .disabled(move || interaction_blocked.get() || draft.get().trim().is_empty())
                    .on_press(move || {
                        if !interaction_blocked.get() {
                            apply.choose_font(target, Some(draft.get()));
                            custom.set(false);
                        }
                    })
                    .child(text(move || copy.text(T::SessionSettingsApply))),
                )
                .child(
                    octarium_ui_component::button::labeled_button(
                        octarium_ui_component::button::ButtonTone::Secondary,
                        octarium_ui_component::button::ButtonSize::Default,
                        "close",
                    )
                    .accessibility_label(move || Some(copy.text(T::SessionCancel).into()))
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || interaction_blocked.get())
                    .on_press(move || {
                        if !interaction_blocked.get() {
                            custom.set(false);
                        }
                    })
                    .child(text(move || copy.text(T::SessionCancel))),
                ),
        )
        .child(
            view()
                .flex_col()
                .w_full()
                .min_w(px(0.0))
                .gap(px(3.0))
                .mt(px(space::SM))
                .pl(px(12.0))
                .border_l(px(2.0))
                .border_l_color(style::color(ColorRole::SoftBorder))
                .child(
                    text(move || copy.text(T::SettingsFontSample))
                        .max_w(percentage(1.0))
                        .min_w(px(0.0))
                        .font_family(move || family.get())
                        .text_size(move || {
                            px(resolved_size
                                .get()
                                .map_or(style::typography::SETTINGS_ROW.size, f32::from))
                        })
                        .line_height(move || {
                            px(resolved_size
                                .get()
                                .map_or(style::typography::SETTINGS_ROW.line_height, |size| {
                                    f32::from(size) * 1.5
                                }))
                        })
                        .text_color(style::color(ColorRole::Body)),
                )
                .child(
                    text(move || resolution(copy, &feedback.get().preferences.fonts, target))
                        .max_w(percentage(1.0))
                        .min_w(px(0.0))
                        .modern_type(style::typography::SETTINGS_NOTE)
                        .text_size(px(11.0))
                        .text_color(style::color(ColorRole::Quiet)),
                ),
        )
        .child(when(
            move || feedback.with(|f| f.preferences.fonts.size_override(target).is_some()),
            move || {
                let reset = reset.clone();
                view().flex_row().justify_end().child(
                    octarium_ui_component::button::labeled_button(
                        octarium_ui_component::button::ButtonTone::Secondary,
                        octarium_ui_component::button::ButtonSize::Default,
                        "rotate-ccw",
                    )
                    .accessibility_label(move || {
                        Some(
                            format!(
                                "{} — {}",
                                copy.text(title),
                                copy.text(T::SettingsFontSizeReset)
                            )
                            .into(),
                        )
                    })
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || interaction_blocked.get())
                    .on_press(move || {
                        if !interaction_blocked.get() {
                            reset.choose_font_size(target, None);
                        }
                    })
                    .child(text(move || copy.text(T::SettingsFontSizeReset))),
                )
            },
        ))
        .when(target == FontTarget::Terminal, |s| {
            s.child(
                text(move || copy.text(T::SettingsTerminalHint))
                    .modern_secondary()
                    .mt(px(space::XS)),
            )
        })
}
fn parse_font_size(text: &str) -> Option<u8> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .map(|value| terminal_font_size(value, 13.0).round() as u8)
}

fn font_size_stepper(panel: SettingsPanel, target: FontTarget) -> impl IntoElement {
    let copy = panel.copy;
    let resolved = panel.resolved_font_size(target);
    let default = match target {
        FontTarget::Unified | FontTarget::Ui => style::typography::UI.size,
        FontTarget::File | FontTarget::Terminal => style::typography::CODE.size,
    } as u8;
    let size = move || resolved.get().unwrap_or(default);
    let prefix = match target {
        FontTarget::Unified => "unified",
        FontTarget::Ui => "ui",
        FontTarget::File => "file",
        FontTarget::Terminal => "terminal",
    };
    let label = move |generic, terminal| {
        if target == FontTarget::Terminal {
            copy.text(terminal)
        } else {
            copy.format(generic, &[("target", copy.text(title(target)))])
        }
    };
    let blocked = panel.interaction_blocked();
    let draft = signal(None::<String>);
    let composing = signal(false);
    let update = {
        let panel = panel.clone();
        move |size| {
            draft.set(None);
            if !blocked.get() {
                panel.choose_font_size(target, Some(size));
            }
        }
    };
    let commit = {
        let update = update.clone();
        move || {
            if !composing.get()
                && let Some(text) = draft.get()
            {
                if let Some(size) = parse_font_size(&text) {
                    update(size);
                } else {
                    draft.set(None);
                }
            }
        }
    };
    let button = |increase: bool, suffix, icon, generic, terminal| {
        let limit = if increase {
            MAX_TERMINAL_FONT_SIZE
        } else {
            MIN_TERMINAL_FONT_SIZE
        };
        let update = update.clone();
        octarium_ui_component::button::icon_button(
            octarium_ui_component::button::ButtonTone::Ghost,
            octarium_ui_component::button::ButtonSize::Default,
            icon,
        )
        .test_id(&format!("{prefix}-font-size-{suffix}"))
        .accessibility_label(move || Some(label(generic, terminal).into()))
        .disabled_style(move |s| {
            s.opacity(move || style::availability_opacity(size() == limit, 1.0))
        })
        .disabled(move || blocked.get() || composing.get() || size() == limit)
        .on_press(move || {
            let size = size();
            if !composing.get() && size != limit {
                update(if increase { size + 1 } else { size - 1 });
            }
        })
    };
    view()
        .test_id(&format!("{prefix}-font-size-stepper"))
        .w(px(dimension::SETTINGS_FONT_STEPPER))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .modern_value_field()
        .px(px(space::XS))
        .py(px(0.0))
        .bg(style::color(ColorRole::Pane))
        .border_color(style::color(ColorRole::SoftBorder))
        .child(button(
            false,
            "minus",
            "minus",
            T::SettingsFontSizeDecrease,
            T::SettingsTerminalFontSizeDecrease,
        ))
        .child(
            input()
                .test_id(&format!("{prefix}-font-size-input"))
                .label(move || label(T::SettingsFontSize, T::SettingsTerminalFontSize))
                .value(move || draft.get().unwrap_or_else(|| size().to_string()))
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get())
                .submit_behavior(SubmitBehavior::Submit)
                .on_change(move |value: &str| draft.set(Some(value.to_owned())))
                .on_composition_change(move |event: &Composition| composing.set(event.composing))
                .on_submit({
                    let commit = commit.clone();
                    move |_: &str| commit()
                })
                .on_blur(move || {
                    if composing.get() {
                        draft.set(None);
                        composing.set(false);
                    } else {
                        commit();
                    }
                })
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(style::typography::SETTINGS_ROW.size))
                .line_height(px(style::typography::SETTINGS_ROW.line_height))
                .text_center()
                .focus(|s| s.border_color(style::color(ColorRole::Accent))),
        )
        .child(button(
            true,
            "plus",
            "plus",
            T::SettingsFontSizeIncrease,
            T::SettingsTerminalFontSizeIncrease,
        ))
}

fn resolution(copy: Copy, fonts: &FontPreferences, target: FontTarget) -> String {
    let requested = match fonts.get(target) {
        Some(name) => copy.format(T::SettingsFontRequested, &[("name", name.into())]),
        None if target == FontTarget::Unified => copy.text(T::SettingsFontSystem),
        None => copy.text(T::SettingsFontInherit),
    };
    let resolved = fonts
        .resolve(target)
        .map_or_else(|| copy.text(T::SettingsFontSystem), |s| s.to_owned());
    copy.format(
        T::SettingsFontResolution,
        &[("setting", requested), ("value", resolved)],
    )
}
fn title(target: FontTarget) -> T {
    match target {
        FontTarget::Unified => T::SettingsFontUnified,
        FontTarget::Ui => T::SettingsFontUi,
        FontTarget::Terminal => T::SettingsFontTerminal,
        FontTarget::File => T::SettingsFontFile,
    }
}
