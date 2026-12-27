//! Live keyboard shortcuts with direct click-to-record and inline conflict resolution.
use std::cell::Cell;

use morino_domain::settings::shortcuts::{
    Platform, Shortcut, ShortcutError, ShortcutOverride, ShortcutPatch, ShortcutPreferences,
};
use morino_i18n::message::MessageId;
use morino_ui_kit::{
    button::{ButtonSize, ButtonTone, icon_button, labeled_button},
    style::{self, ColorRole, ModernStyled, motion, shape, space, weight},
};
use nsh_core::{
    keyboard::{KeyCapture, KeyEvent},
    keymap::Keystroke,
    prelude::*,
};

use super::{copy::Copy, panel::SettingsPanel};
use crate::style::typography::{self, SETTINGS_ROW};

fn caption(action: Shortcut) -> morino_i18n::message::MessageRef {
    match action {
        Shortcut::ComposerSend => crate::i18n::SettingsMessage::SettingsShortcutSend.into(),
        Shortcut::ToggleSidebar => crate::i18n::SettingsMessage::SettingsShortcutSidebar.into(),
        Shortcut::ToggleInspector => MessageId::SettingsShortcutInspector.into(),
        Shortcut::OpenSettings => crate::i18n::SettingsMessage::SettingsShortcutOpenSettings.into(),
        Shortcut::SaveActiveFile => crate::i18n::SettingsMessage::SettingsShortcutSaveFile.into(),
        _ => unreachable!("only editable shortcuts are shown"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ConflictState {
    source: Shortcut,
    other: Shortcut,
    stroke: String,
}

pub(super) fn category(panel: SettingsPanel) -> impl IntoElement {
    let active_recording = signal(None::<Shortcut>);
    let conflict = signal(None::<ConflictState>);
    view().flex_col().children(
        Shortcut::EDITABLE
            .iter()
            .enumerate()
            .map(|(index, &action)| row(panel.clone(), action, index, active_recording, conflict)),
    )
}

fn row(
    panel: SettingsPanel,
    action: Shortcut,
    index: usize,
    active_recording: Signal<Option<Shortcut>>,
    conflict: Signal<Option<ConflictState>>,
) -> impl IntoElement {
    let copy = panel.copy;
    let keys = panel.shortcuts();
    let blocked = panel.interaction_blocked();
    let platform = Platform::current();
    let error = signal(None::<ShortcutError>);
    let trigger = element_ref();
    let capture_ref = element_ref();
    let is_recording = computed(move || active_recording.get() == Some(action));
    let is_overridden = computed(move || keys.get().override_for(action).is_some());
    let is_conflict_target = computed(move || {
        conflict
            .get()
            .is_some_and(|state| state.other == action && state.source != action)
    });
    let row_conflict = computed(move || {
        conflict
            .get()
            .filter(|state| state.source == action && is_recording.get())
    });

    let reset_panel = panel.clone();
    let record_panel = panel.clone();
    let clear_panel = panel.clone();
    let replace_panel = panel.clone();

    let stop_recording = move || {
        style::animate_disclosure();
        active_recording.set(None);
        conflict.set(None);
        error.set(None);
        trigger.focus();
    };

    let mut row_view = view()
        .flex_col()
        .gap(px(space::XS))
        .px(px(space::XS))
        .mx(px(-space::XS))
        .rounded(px(shape::CONTROL))
        .style_when(
            move || is_conflict_target.get(),
            |s| s.bg(style::color(ColorRole::DangerWash)),
        );
    if index > 0 {
        row_view = row_view.child(crate::style::settings_hairline());
    }
    row_view
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::SM))
                .py(px(space::SM))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(6.0))
                        .child(
                            text(move || copy.text(caption(action)))
                                .modern_type(SETTINGS_ROW)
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
                                .style_when(
                                    move || !is_overridden.get() || is_recording.get(),
                                    |s| s.hidden(),
                                )
                                .accessibility_elements_hidden(true),
                        ),
                )
                .child(when(
                    move || !is_recording.get(),
                    move || {
                        let reset_panel = reset_panel.clone();
                        let hint_text = move || keys.get().hint(action, platform);
                        view()
                            .flex_row()
                            .flex_none()
                            .items_center()
                            .gap(px(space::XS))
                            .child(
                                icon_button(ButtonTone::Ghost, ButtonSize::Dense, "undo-2")
                                    .flex_none()
                                    .rounded_full()
                                    .style_when(move || !is_overridden.get(), |s| s.hidden())
                                    .accessibility_label(move || {
                                        Some(
                                            format!(
                                                "{} — {}",
                                                copy.text(caption(action)),
                                                copy.text(crate::i18n::SettingsMessage::SettingsShortcutReset)
                                            )
                                            .into(),
                                        )
                                    })
                                    .disabled_style(|s| s.opacity(1.0))
                                    .disabled(move || blocked.get())
                                    .on_press(move || {
                                        if blocked.get() {
                                            return;
                                        }
                                        let patch = [(action, None)].into();
                                        match validate_patch(keys.get_untracked(), platform, &patch)
                                        {
                                            Ok(()) => {
                                                style::animate_disclosure();
                                                reset_panel.choose_shortcuts(patch);
                                                error.set(None);
                                            }
                                            Err(reason) => error.set(Some(reason)),
                                        }
                                    }),
                            )
                            .child(style::press_feedback(
                                nsh_base::button()
                                    .element_ref(&trigger)
                                    .test_id(&format!("shortcut-pill-{index}"))
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .min_h(px(28.0))
                                    .px(px(12.0))
                                    .rounded_full()
                                    .border(px(0.5))
                                    .border_color(style::surface_border())
                                    .bg(style::wash_surface())
                                    .shadow(style::glass_pill_shadows())
                                    .style_when(dark, |s| {
                                        s.shadow(style::glass_pill_shadows_for(true))
                                    })
                                    .hover(|s| s.bg(style::tile_surface()))
                                    .focus_visible(|s| s.bg(style::focus_surface()))
                                    .disabled_style(|s| s.opacity(1.0))
                                    .disabled(move || blocked.get())
                                    .accessibility_label(move || {
                                        let value = hint_text().unwrap_or_else(|| {
                                            copy.text(crate::i18n::SettingsMessage::SettingsShortcutUnbound)
                                        });
                                        Some(
                                            format!("{}: {value}", copy.text(caption(action)))
                                                .into(),
                                        )
                                    })
                                    .on_press(move || {
                                        if blocked.get() {
                                            return;
                                        }
                                        style::animate_disclosure();
                                        conflict.set(None);
                                        error.set(None);
                                        active_recording.set(Some(action));
                                    })
                                    .child(dynamic(move || key_hint(copy, hint_text()))),
                                motion::PRESS_SCALE,
                            ))
                    },
                ))
                .child(when(
                    move || is_recording.get(),
                    move || {
                        let focused = Cell::new(false);
                        let record_panel = record_panel.clone();
                        let clear_panel = clear_panel.clone();
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .justify_end()
                            .gap(px(space::XS))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .min_h(px(30.0))
                                    .px(px(12.0))
                                    .rounded_full()
                                    .border(px(1.0))
                                    .border_color(move || {
                                        if row_conflict.get().is_some() || error.get().is_some() {
                                            AdaptiveColor::from(style::color(ColorRole::Danger))
                                        } else {
                                            AdaptiveColor::from(style::tint(
                                                ColorRole::Accent,
                                                0.55,
                                            ))
                                        }
                                    })
                                    .bg(move || {
                                        if row_conflict.get().is_some() || error.get().is_some() {
                                            style::color(ColorRole::DangerWash)
                                        } else {
                                            style::selection_surface()
                                        }
                                    })
                                    .test_id("settings-shortcut-capture")
                                    .focusable(true)
                                    .element_ref(&capture_ref)
                                    .label(move || {
                                        SharedString::from(
                                            copy.text(crate::i18n::SettingsMessage::SettingsShortcutPressKeys),
                                        )
                                    })
                                    .capture_keys(recording_keys(platform))
                                    .on_layout(move |_: &Bounds<Points>| {
                                        if !focused.replace(true) {
                                            capture_ref.focus();
                                        }
                                    })
                                    .on_key_down(move |event: &KeyEvent| {
                                        let key_name = event.key.as_ref();
                                        if key_name == "Escape" {
                                            stop_recording();
                                            return;
                                        }
                                        if matches!(key_name, "Backspace" | "Delete")
                                            && !event.modifiers.cmd
                                            && !event.modifiers.ctrl
                                            && !event.modifiers.alt
                                            && !event.modifiers.shift
                                        {
                                            record_panel.choose_shortcuts(
                                                [(action, Some(ShortcutOverride::Unbound))].into(),
                                            );
                                            stop_recording();
                                            return;
                                        }
                                        let Some(chord) = recorded_chord(event, platform) else {
                                            return;
                                        };
                                        match chord {
                                            Err(reason) => {
                                                style::animate_disclosure();
                                                conflict.set(None);
                                                error.set(Some(reason));
                                            }
                                            Ok(stroke) => {
                                                let patch = binding_patch(action, stroke.clone());
                                                match validate_patch(
                                                    keys.get_untracked(),
                                                    platform,
                                                    &patch,
                                                ) {
                                                    Ok(()) => {
                                                        record_panel.choose_shortcuts(patch);
                                                        stop_recording();
                                                    }
                                                    Err(ShortcutError::Conflict(other)) => {
                                                        style::animate_disclosure();
                                                        error.set(None);
                                                        conflict.set(Some(ConflictState {
                                                            source: action,
                                                            other,
                                                            stroke,
                                                        }));
                                                    }
                                                    Err(reason) => {
                                                        style::animate_disclosure();
                                                        conflict.set(None);
                                                        error.set(Some(reason));
                                                    }
                                                }
                                            }
                                        }
                                    })
                                    .child(
                                        view()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .flex_none()
                                            .rounded_full()
                                            .bg(move || {
                                                if row_conflict.get().is_some()
                                                    || error.get().is_some()
                                                {
                                                    style::color(ColorRole::Danger)
                                                } else {
                                                    style::color(ColorRole::Accent)
                                                }
                                            })
                                            .style_when(
                                                move || {
                                                    row_conflict.get().is_none()
                                                        && style::animations_active()
                                                },
                                                |s| s.animate_pulse(),
                                            )
                                            .accessibility_elements_hidden(true),
                                    )
                                    .child(dynamic(move || {
                                        if let Some(state) = row_conflict.get() {
                                            let mut preview = ShortcutPreferences::default();
                                            preview.apply(&binding_patch(action, state.stroke));
                                            key_hint(copy, preview.hint(action, platform))
                                        } else {
                                            text(move || {
                                                copy.text(crate::i18n::SettingsMessage::SettingsShortcutPressKeys)
                                            })
                                            .modern_type(typography::SETTINGS_NOTE)
                                            .font_weight(weight::EMPHASIS)
                                            .text_color(style::color(ColorRole::Accent))
                                            .into_element()
                                        }
                                    })),
                            )
                            .child(
                                labeled_button(ButtonTone::Ghost, ButtonSize::Compact, "close")
                                    .rounded_full()
                                    .accessibility_label(move || {
                                        Some(copy.text(crate::i18n::SettingsMessage::SettingsShortcutClear).into())
                                    })
                                    .disabled_style(|s| s.opacity(1.0))
                                    .disabled(move || blocked.get())
                                    .on_press(move || {
                                        if blocked.get() {
                                            return;
                                        }
                                        clear_panel.choose_shortcuts(
                                            [(action, Some(ShortcutOverride::Unbound))].into(),
                                        );
                                        stop_recording();
                                    })
                                    .child(text(move || {
                                        copy.text(crate::i18n::SettingsMessage::SettingsShortcutClear)
                                    })),
                            )
                            .child(
                                labeled_button(
                                    ButtonTone::Secondary,
                                    ButtonSize::Compact,
                                    "undo-2",
                                )
                                .rounded_full()
                                .accessibility_label(move || {
                                    Some(copy.text(crate::i18n::SettingsMessage::SettingsShortcutCancel).into())
                                })
                                .disabled_style(|s| s.opacity(1.0))
                                .disabled(move || blocked.get())
                                .on_press(move || {
                                    if !blocked.get() {
                                        stop_recording();
                                    }
                                })
                                .child(text(move || copy.text(crate::i18n::SettingsMessage::SettingsShortcutCancel))),
                            )
                    },
                )),
        )
        .child(when(
            move || is_recording.get() && row_conflict.get().is_none() && error.get().is_none(),
            move || {
                text(move || copy.text(crate::i18n::SettingsMessage::SettingsShortcutHint))
                    .modern_type(typography::SETTINGS_NOTE)
                    .text_color(style::color(ColorRole::Quiet))
                    .text_right()
            },
        ))
        .child(error_label(copy, error))
        .child(when(
            move || row_conflict.get().is_some(),
            move || {
                let replace_panel = replace_panel.clone();
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(space::SM))
                    .px(px(space::SM))
                    .py(px(space::XS))
                    .rounded(px(shape::CONTROL))
                    .bg(style::color(ColorRole::DangerWash))
                    .test_id("settings-shortcut-conflict-banner")
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(6.0))
                            .child(
                                style::icon("triangle-alert")
                                    .w(px(13.0))
                                    .h(px(13.0))
                                    .flex_none()
                                    .text_color(style::color(ColorRole::Danger)),
                            )
                            .child(
                                text(move || {
                                    row_conflict.get().map_or_else(String::new, |state| {
                                        copy.format(
                                            crate::i18n::SettingsMessage::SettingsShortcutConflict,
                                            &[("action", copy.text(caption(state.other)))],
                                        )
                                    })
                                })
                                .modern_type(typography::SETTINGS_NOTE)
                                .text_color(style::color(ColorRole::Danger))
                                .flex_1()
                                .min_w(px(0.0)),
                            ),
                    )
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap(px(space::XS))
                            .child(
                                labeled_button(ButtonTone::Primary, ButtonSize::Compact, "check")
                                    .rounded_full()
                                    .test_id("settings-shortcut-replace")
                                    .accessibility_label(move || {
                                        Some(copy.text(crate::i18n::SettingsMessage::SettingsShortcutReplace).into())
                                    })
                                    .disabled_style(|s| s.opacity(1.0))
                                    .disabled(move || blocked.get())
                                    .on_press(move || {
                                        if blocked.get() {
                                            return;
                                        }
                                        let Some(state) = row_conflict.get_untracked() else {
                                            return;
                                        };
                                        let patch: ShortcutPatch = [
                                            (state.other, Some(ShortcutOverride::Unbound)),
                                            (action, Some(ShortcutOverride::Bound(state.stroke))),
                                        ]
                                        .into();
                                        match validate_patch(keys.get_untracked(), platform, &patch)
                                        {
                                            Ok(()) => {
                                                replace_panel.choose_shortcuts(patch);
                                                stop_recording();
                                            }
                                            Err(reason) => error.set(Some(reason)),
                                        }
                                    })
                                    .child(text(move || {
                                        copy.text(crate::i18n::SettingsMessage::SettingsShortcutReplace)
                                    })),
                            )
                            .child(
                                labeled_button(
                                    ButtonTone::Secondary,
                                    ButtonSize::Compact,
                                    "refresh-cw",
                                )
                                .rounded_full()
                                .accessibility_label(move || {
                                    Some(copy.text(crate::i18n::SettingsMessage::SettingsShortcutRecordAgain).into())
                                })
                                .disabled_style(|s| s.opacity(1.0))
                                .disabled(move || blocked.get())
                                .on_press(move || {
                                    if !blocked.get() {
                                        conflict.set(None);
                                        error.set(None);
                                        capture_ref.focus();
                                    }
                                })
                                .child(text(move || {
                                    copy.text(crate::i18n::SettingsMessage::SettingsShortcutRecordAgain)
                                })),
                            ),
                    )
            },
        ))
}

fn key_hint(copy: Copy, binding: Option<String>) -> AnyElement {
    match binding {
        Some(binding) => view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(space::XS))
            .children(
                binding
                    .split_whitespace()
                    .map(|part| style::kbd(part.to_owned())),
            )
            .into_element(),
        None => view()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .px(px(space::SM))
            .py(px(3.0))
            .rounded(px(shape::CONTROL))
            .child(
                style::icon("plus")
                    .w(px(11.0))
                    .h(px(11.0))
                    .text_color(style::color(ColorRole::Quiet)),
            )
            .child(
                text(move || copy.text(crate::i18n::SettingsMessage::SettingsShortcutUnbound))
                    .modern_type(typography::SETTINGS_NOTE)
                    .text_color(style::color(ColorRole::Quiet)),
            )
            .into_element(),
    }
}

fn error_label(copy: Copy, error: Signal<Option<ShortcutError>>) -> impl IntoElement {
    text(move || match error.get() {
        Some(ShortcutError::Conflict(other)) => copy.format(
            crate::i18n::SettingsMessage::SettingsShortcutConflict,
            &[("action", copy.text(caption(other)))],
        ),
        Some(ShortcutError::Unsupported) => {
            copy.text(crate::i18n::SettingsMessage::SettingsShortcutNeedModifier)
        }
        Some(_) => copy.text(crate::i18n::SettingsMessage::SettingsShortcutInvalid),
        None => String::new(),
    })
    .modern_type(typography::SETTINGS_NOTE)
    .text_color(style::color(ColorRole::Danger))
    .text_right()
    .style_when(move || error.get().is_none(), |s| s.hidden())
}

fn binding_patch(action: Shortcut, stroke: String) -> ShortcutPatch {
    [(action, Some(ShortcutOverride::Bound(stroke)))].into()
}

fn validate_patch(
    mut keys: ShortcutPreferences,
    platform: Platform,
    patch: &ShortcutPatch,
) -> Result<(), ShortcutError> {
    keys.apply(patch);
    keys.validate(platform)
}

fn primary(platform: Platform) -> &'static str {
    match platform {
        Platform::MacOs => "cmd",
        Platform::Other => "ctrl",
    }
}

fn recording_keys(platform: Platform) -> KeyCapture {
    // Capture bindable chords plus Escape/Backspace/Delete and bare Enter/Space
    // so inline recording resolves cleanly without bubbling to window shortcuts.
    let apple = platform == Platform::MacOs;
    KeyCapture::keys(
        ["", "-alt", "-shift", "-alt-shift"]
            .into_iter()
            .flat_map(|mods| {
                ('a'..='z')
                    .chain('0'..='9')
                    .chain([','])
                    .map(|key| key.to_string())
                    .chain(["enter".to_owned()])
                    .filter_map(move |key| {
                        Keystroke::parse_with(&format!("{}{mods}-{key}", primary(platform)), apple)
                            .ok()
                    })
            })
            .chain(
                ["enter", "space", "escape", "backspace", "delete"]
                    .into_iter()
                    .filter_map(|key| Keystroke::parse_with(key, apple).ok()),
            ),
    )
}

fn recorded_chord(event: &KeyEvent, platform: Platform) -> Option<Result<String, ShortcutError>> {
    let mods = event.modifiers;
    if event.repeat
        || matches!(
            event.key.as_ref(),
            "Shift" | "Control" | "Alt" | "Meta" | "AltGraph" | "Escape" | "Tab"
        )
    {
        return None;
    }
    let has_primary = match platform {
        Platform::MacOs => mods.cmd && !mods.ctrl,
        Platform::Other => mods.ctrl && !mods.cmd,
    };
    if !has_primary || mods.alt_graph {
        return Some(Err(ShortcutError::Unsupported));
    }
    // Preserve the layout's logical letters, but use the number row position
    // on macOS, as AppKit/NSH's shortcut matcher does. Fall back to the
    // physical key for Option-produced symbols and shifted punctuation.
    let logical = event.key.to_ascii_lowercase();
    let mut key = logical.as_str();
    if platform == Platform::MacOs
        && let Some(digit) = event.code.strip_prefix("Digit")
    {
        key = digit;
    } else if !matches!(key, "enter" | ",")
        && !matches!(key.as_bytes(), [b'a'..=b'z' | b'0'..=b'9'])
    {
        key = match event.code.as_ref() {
            "Comma" => ",",
            code => code
                .strip_prefix("Key")
                .or_else(|| code.strip_prefix("Digit"))
                .unwrap_or(key),
        };
    }
    Some(Ok(format!(
        "{}{}{}-{}",
        primary(platform),
        if mods.alt { "-alt" } else { "" },
        if mods.shift { "-shift" } else { "" },
        key.to_ascii_lowercase()
    )))
}
