//! Searchable platform catalog plus explicit custom-family fallback.
use std::sync::Arc;

use morino_domain::settings::fonts::{
    FontTarget, MAX_TERMINAL_FONT_SIZE, MIN_TERMINAL_FONT_SIZE, terminal_font_size,
};
use morino_i18n::message::MessageId;
use morino_ui_kit::{
    button::{ButtonSize, ButtonTone, icon_button, labeled_button},
    style::{
        self, ColorRole, ModernStyled, space,
        typography::{CODE, UI},
        weight,
    },
};
use nsh_base::{SelectEvent, SelectItem, SelectValue};
use nsh_core::{
    element::{Composition, SubmitBehavior, input},
    prelude::*,
};

use super::panel::SettingsPanel;
use crate::style::{
    dimension::{SETTINGS_FONT_SELECT, SETTINGS_FONT_STEPPER, SETTINGS_LABEL_MIN},
    typography::{SETTINGS_ROW, SETTINGS_TITLE},
};

#[cfg(test)]
pub(super) fn category(panel: SettingsPanel) -> impl IntoElement {
    view()
        .flex_col()
        .child(row(panel.clone(), FontTarget::Unified))
        .child(row(panel.clone(), FontTarget::Ui))
        .child(row(panel.clone(), FontTarget::File))
        .child(row(panel, FontTarget::Terminal))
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
    let title = title(target);
    let stepper = font_size_stepper(panel.clone(), target);
    let controls_width = SETTINGS_FONT_SELECT + SETTINGS_FONT_STEPPER + space::SM;
    let reset = panel.clone();
    let is_modified = computed(move || {
        feedback.with(|f| {
            f.preferences.fonts.get(target).is_some()
                || f.preferences.fonts.size_override(target).is_some()
        })
    });
    let inherit = if target == FontTarget::Unified {
        crate::i18n::SettingsMessage::SettingsFontSystem
    } else {
        crate::i18n::SettingsMessage::SettingsFontInherit
    };
    view()
        .flex_col()
        .modern_type(SETTINGS_ROW)
        .py(px(space::MD))
        // Wrap against the space the form gives this row, not window(): GPUI
        // Fast can report the hidden runner instead of the visible window.
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(space::SM))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .w(px(SETTINGS_LABEL_MIN))
                        .flex_grow(1.0)
                        .min_w(px(0.0))
                        .max_w(percentage(1.0))
                        .child(
                            text(move || copy.text(title))
                                .modern_type(SETTINGS_TITLE)
                                .font_weight(weight::EMPHASIS)
                                .text_color(style::color(ColorRole::Text))
                                .truncate(),
                        )
                        .child(
                            view()
                                .w(px(5.0))
                                .h(px(5.0))
                                .flex_none()
                                .rounded_full()
                                .bg(style::color(ColorRole::Accent))
                                .style_when(move || !is_modified.get(), |s| s.hidden())
                                .accessibility_elements_hidden(true),
                        ),
                )
                .child(
                    icon_button(ButtonTone::Ghost, ButtonSize::Dense, "undo-2")
                        .flex_none()
                        .rounded_full()
                        .style_when(move || !is_modified.get(), |s| s.hidden())
                        .accessibility_label(move || {
                            Some(
                                format!(
                                    "{} — {}",
                                    copy.text(title),
                                    copy.text(crate::i18n::SettingsMessage::SettingsFontSizeReset)
                                )
                                .into(),
                            )
                        })
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || interaction_blocked.get())
                        .on_press(move || {
                            if !interaction_blocked.get() {
                                style::animate_disclosure();
                                reset.choose_font_size(target, None);
                                reset.choose_font(target, None);
                            }
                        }),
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
                                .w(px(SETTINGS_FONT_SELECT))
                                .flex_grow(1.0)
                                .max_w(percentage(1.0))
                                .min_w(px(0.0))
                                .gap(px(space::SM))
                                .child(
                                    crate::style::settings_select()
                                        .w_full()
                                        .items(move || {
                                            let mut items = vec![
                                                SelectItem::new("inherit", copy.text(inherit)),
                                                SelectItem::new(
                                                    "custom",
                                                    copy.text(crate::i18n::SettingsMessage::SettingsFontEntry),
                                                ),
                                            ];
                                            inventory.with(|inventory| {
                                                items.extend(inventory.iter().flatten().map(
                                                    |name| {
                                                        SelectItem::new(
                                                            format!("family:{name}"),
                                                            SharedString::from(Arc::<str>::from(
                                                                name.as_str(),
                                                            )),
                                                        )
                                                        .group("installed")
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
                                        .on_open_change(move |event: &SelectEvent| {
                                            if let SelectEvent::OpenChange(open, _) = event {
                                                expanded.set(*open);
                                                picker_open.set(*open);
                                            }
                                        })
                                        .search_placeholder(move || {
                                            SharedString::from(
                                                copy.text(crate::i18n::SettingsMessage::SettingsFontSearch),
                                            )
                                        })
                                        .search_accessibility_label(move || {
                                            Some(copy.text(crate::i18n::SettingsMessage::SettingsFontSearch).into())
                                        })
                                        .search_test_id(format!("font-search-{target:?}"))
                                        .accessibility_label(move || {
                                            Some(
                                                format!(
                                                    "{}: {}",
                                                    copy.text(title),
                                                    copy.text(crate::i18n::SettingsMessage::SettingsFontSearch)
                                                )
                                                .into(),
                                            )
                                        })
                                        .disabled(move || blocked.get())
                                        .render_item(|entry: &nsh_base::SelectEntry| {
                                            let leading_icon = match entry.value.as_ref() {
                                                "inherit" => Some("case-sensitive"),
                                                "custom" => Some("pencil"),
                                                _ => None,
                                            };
                                            let mut row = view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(space::SM))
                                                .w_full();
                                            if let Some(icon_name) = leading_icon {
                                                row = row.child(
                                                    style::icon(icon_name)
                                                        .w(px(13.0))
                                                        .h(px(13.0))
                                                        .text_color(style::color(ColorRole::Muted))
                                                        .accessibility_elements_hidden(true),
                                                );
                                            }
                                            row.child(
                                                text(entry.title.clone())
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .truncate(),
                                            )
                                            .child(
                                                view()
                                                    .flex_none()
                                                    .app_class(Some(
                                                        "opacity-0 group-selected:opacity-100"
                                                            .into(),
                                                    ))
                                                    .child(
                                                        style::adaptive_icon(
                                                            "check",
                                                            style::dimension::MENU_ICON,
                                                            style::dimension::MOBILE_ICON_SM,
                                                        )
                                                        .text_color(style::color(ColorRole::Accent)),
                                                    ),
                                            )
                                        })
                                        .empty(
                                            text(move || copy.text(crate::i18n::SettingsMessage::SettingsSearchEmpty))
                                                .px(px(space::MD))
                                                .py(px(space::MD))
                                                .modern_type(style::typography::SECONDARY)
                                                .text_color(style::color(ColorRole::Muted))
                                                .text_center(),
                                        )
                                        .on_change(move |value: &Option<SharedString>| {
                                            if blocked.get() {
                                                return;
                                            }
                                            match value.as_ref().map(AsRef::as_ref) {
                                                Some("custom") => {
                                                    style::animate_disclosure();
                                                    custom.set(true);
                                                }
                                                Some("inherit") => {
                                                    style::animate_disclosure();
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
                                                        style::animate_disclosure();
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
                                        .trigger(crate::style::settings_select_trigger(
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
                                        )),
                                )
                                .child(
                                    input()
                                        .style_when(move || !custom.get(), |s| s.hidden())
                                        .label(move || copy.text(title))
                                        .placeholder(move || {
                                            copy.text(crate::i18n::SettingsMessage::SettingsFontEntry)
                                        })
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
                                        .focus(|s| s.bg(style::focus_surface())),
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
                    labeled_button(ButtonTone::Primary, ButtonSize::Default, "check")
                        .rounded_full()
                        .px(px(12.0))
                        .accessibility_label(move || {
                            Some(copy.text(crate::i18n::SettingsMessage::SessionSettingsApply).into())
                        })
                        .disabled_style(move |s| {
                            s.opacity(move || {
                                style::availability_opacity(draft.get().trim().is_empty(), 1.0)
                            })
                        })
                        .disabled(move || {
                            interaction_blocked.get() || draft.get().trim().is_empty()
                        })
                        .on_press(move || {
                            if !interaction_blocked.get() {
                                style::animate_disclosure();
                                apply.choose_font(target, Some(draft.get()));
                                custom.set(false);
                            }
                        })
                        .child(text(move || copy.text(crate::i18n::SettingsMessage::SessionSettingsApply))),
                )
                .child(
                    labeled_button(ButtonTone::Secondary, ButtonSize::Default, "close")
                        .rounded_full()
                        .px(px(12.0))
                        .accessibility_label(move || {
                            Some(copy.text(MessageId::CommonCancel).into())
                        })
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || interaction_blocked.get())
                        .on_press(move || {
                            if !interaction_blocked.get() {
                                style::animate_disclosure();
                                custom.set(false);
                            }
                        })
                        .child(text(move || copy.text(MessageId::CommonCancel))),
                ),
        )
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
        FontTarget::Unified | FontTarget::Ui => UI.size,
        FontTarget::File | FontTarget::Terminal => CODE.size,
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
        morino_ui_kit::button::icon_button(ButtonTone::Ghost, ButtonSize::Default, icon)
            .test_id(&format!("{prefix}-font-size-{suffix}"))
            .rounded_full()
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
        .w(px(SETTINGS_FONT_STEPPER))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .modern_value_field()
        .rounded_full()
        .border(px(0.5))
        .border_color(style::surface_border())
        .px(px(space::XS))
        .py(px(0.0))
        .bg(style::wash_surface())
        .shadow(style::glass_pill_shadows())
        .style_when(dark, |s| s.shadow(style::glass_pill_shadows_for(true)))
        .child(button(
            false,
            "minus",
            "minus",
            crate::i18n::SettingsMessage::SettingsFontSizeDecrease,
            crate::i18n::SettingsMessage::SettingsTerminalFontSizeDecrease,
        ))
        .child(
            input()
                .test_id(&format!("{prefix}-font-size-input"))
                .label(move || {
                    label(
                        crate::i18n::SettingsMessage::SettingsFontSize,
                        crate::i18n::SettingsMessage::SettingsTerminalFontSize,
                    )
                })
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
                .text_size(px(SETTINGS_ROW.size))
                .line_height(px(SETTINGS_ROW.line_height))
                .text_center()
                .focus(|s| s.bg(style::focus_surface())),
        )
        .child(button(
            true,
            "plus",
            "plus",
            crate::i18n::SettingsMessage::SettingsFontSizeIncrease,
            crate::i18n::SettingsMessage::SettingsTerminalFontSizeIncrease,
        ))
}

fn title(target: FontTarget) -> crate::i18n::SettingsMessage {
    match target {
        FontTarget::Unified => crate::i18n::SettingsMessage::SettingsFontUnified,
        FontTarget::Ui => crate::i18n::SettingsMessage::SettingsFontUi,
        FontTarget::Terminal => crate::i18n::SettingsMessage::SettingsFontTerminal,
        FontTarget::File => crate::i18n::SettingsMessage::SettingsFontFile,
    }
}
