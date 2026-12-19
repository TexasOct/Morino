//! Live keyboard shortcuts and per-command preference edits.
use std::cell::Cell;

use nsh_core::{
    keyboard::{KeyCapture, KeyEvent},
    keymap::Keystroke,
    overlay::Align,
    prelude::*,
};
use octarium_domain::settings::shortcuts::{
    Platform, Shortcut, ShortcutError, ShortcutOverride, ShortcutPatch, ShortcutPreferences,
};
use octarium_i18n::message::MessageId as T;
use octarium_ui_kit::{
    button::{ButtonSize, ButtonTone, icon_button, labeled_button},
    dialog::{self, DialogAction},
    menu::reactive_menu_item,
};
use octarium_ui_kit::{
    occlusion,
    style::{self, ColorRole, ModernStyled, dimension, space},
};

use super::{copy::Copy as CopyHandle, panel::SettingsPanel};

fn caption(action: Shortcut) -> T {
    match action {
        Shortcut::ComposerSend => T::SettingsShortcutSend,
        Shortcut::ToggleSidebar => T::SettingsShortcutSidebar,
        Shortcut::ToggleInspector => T::SettingsShortcutInspector,
        Shortcut::OpenSettings => T::SettingsShortcutOpenSettings,
        Shortcut::SaveActiveFile => T::SettingsShortcutSaveFile,
        _ => unreachable!("only editable shortcuts are shown"),
    }
}

pub(super) fn category(panel: SettingsPanel) -> impl IntoElement {
    view().flex_col().children(
        Shortcut::EDITABLE
            .iter()
            .enumerate()
            .map(|(index, &action)| row(panel.clone(), action, index != 0)),
    )
}

fn row(panel: SettingsPanel, action: Shortcut, divided: bool) -> impl IntoElement {
    let copy = panel.copy;
    let keys = panel.shortcuts();
    let blocked = panel.interaction_blocked();
    let platform = Platform::current();
    let recording = signal(false);
    let error = signal(None::<ShortcutError>);
    let trigger = element_ref();
    let unbind = panel.clone();
    let reset = panel.clone();
    view()
        .flex_col()
        .gap(px(space::XS))
        .py(px(space::SM))
        .style_when(move || divided, |s| s.border_t(px(dimension::BORDER)))
        .border_color(style::color(ColorRole::SoftBorder))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::SM))
                .child(
                    text(move || copy.text(caption(action)))
                        .flex_1()
                        .min_w(px(0.0))
                        .modern_type(style::typography::SETTINGS_ROW)
                        .text_color(style::color(ColorRole::Text)),
                )
                .child(dynamic(move || {
                    key_hint(copy, keys.get().hint(action, platform))
                }))
                .child(
                    occlusion::menu()
                        .placement(Placement::Bottom)
                        .align(Align::End)
                        .offset(Points(space::XS))
                        .popup_style(|s| s.modern_menu_card())
                        .trigger(
                            icon_button(ButtonTone::Ghost, ButtonSize::Dense, "ellipsis")
                                .element_ref(&trigger)
                                .accessibility_label(move || {
                                    Some(
                                        copy.format(
                                            T::SettingsShortcutOptions,
                                            &[("action", copy.text(caption(action)))],
                                        )
                                        .into(),
                                    )
                                })
                                .disabled_style(|s| s.opacity(1.0))
                                .disabled(move || blocked.get()),
                        )
                        .child(
                            reactive_menu_item(Some("pencil"), move || {
                                copy.text(T::SettingsShortcutRebind)
                            })
                            .on_select(move || {
                                error.set(None);
                                recording.set(true);
                            }),
                        )
                        .child(
                            reactive_menu_item(Some("close"), move || {
                                copy.text(T::SettingsShortcutUnbind)
                            })
                            .disabled(move || keys.get().stroke(action, platform).is_none())
                            .on_select(move || {
                                unbind.choose_shortcuts(
                                    [(action, Some(ShortcutOverride::Unbound))].into(),
                                );
                                error.set(None);
                            }),
                        )
                        .child(
                            reactive_menu_item(Some("undo-2"), move || {
                                copy.text(T::SettingsShortcutReset)
                            })
                            .disabled(move || keys.get().override_for(action).is_none())
                            .on_select(move || {
                                let patch = [(action, None)].into();
                                match validate_patch(keys.get_untracked(), platform, &patch) {
                                    Ok(()) => {
                                        reset.choose_shortcuts(patch);
                                        error.set(None);
                                    }
                                    Err(reason) => error.set(Some(reason)),
                                }
                            }),
                        ),
                ),
        )
        .child(error_label(copy, error))
        .child(when(
            move || recording.get(),
            move || {
                recorder(panel.clone(), action, move || {
                    recording.set(false);
                    trigger.focus();
                })
            },
        ))
}

fn recorder(
    panel: SettingsPanel,
    action: Shortcut,
    close: impl Fn() + Clone + 'static,
) -> impl IntoElement {
    occlusion::modal();
    let copy = panel.copy;
    let keys = panel.shortcuts();
    let draft = signal(None::<String>);
    let error = signal(None::<ShortcutError>);
    let field = element_ref();
    let focused = Cell::new(false);
    let platform = Platform::current();
    let title = move || {
        copy.format(
            T::SettingsShortcutRecordingTitle,
            &[("action", copy.text(caption(action)))],
        )
    };
    let cancel = close.clone();
    let dismiss = close.clone();
    let cancel_button = close.clone();
    nsh_base::dialog()
        .test_id("settings-shortcut-recorder")
        .label(title)
        .close_on_escape(true)
        .close_on_backdrop_press(true)
        .close_on_swipe(false)
        .on_cancel(cancel)
        .on_close(dismiss)
        .child(
            dialog::card(dimension::SETTINGS_SHORTCUT_DIALOG_WIDTH)
                .gap(px(space::MD))
                .p(px(space::MD))
                .child(dialog::heading("keyboard", title))
                .child(
                    view()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .min_h(px(ButtonSize::Default.height()))
                        .p(px(space::SM))
                        .rounded(px(style::shape::CONTROL))
                        .border(px(dimension::BORDER))
                        .border_color(style::surface_border())
                        .focus(|s| s.border_color(style::focus_border()))
                        .bg(style::color(ColorRole::Inset))
                        .test_id("settings-shortcut-capture")
                        .focusable(true)
                        .element_ref(&field)
                        .label(move || SharedString::from(copy.text(T::SettingsShortcutFormat)))
                        .capture_keys(recording_keys(platform))
                        .on_layout(move |_: &Bounds<Points>| {
                            if !focused.replace(true) {
                                field.focus();
                            }
                        })
                        .on_key_down(move |event: &KeyEvent| {
                            let Some(chord) = recorded_chord(event, platform) else {
                                return;
                            };
                            let validation =
                                chord.as_ref().map_err(|reason| *reason).and_then(|stroke| {
                                    validate_patch(
                                        keys.get_untracked(),
                                        platform,
                                        &binding_patch(action, stroke.clone()),
                                    )
                                });
                            error.set(validation.err());
                            draft.set(chord.ok());
                        })
                        .child(dynamic(move || {
                            if let Some(stroke) = draft.get() {
                                let mut preview = ShortcutPreferences::default();
                                preview.apply(&binding_patch(action, stroke));
                                key_hint(copy, preview.hint(action, platform))
                            } else {
                                text(move || copy.text(T::SettingsShortcutFormat))
                                    .modern_type(style::typography::SETTINGS_NOTE)
                                    .text_color(style::color(ColorRole::Muted))
                                    .into_element()
                            }
                        })),
                )
                .child(error_label(copy, error))
                .child(
                    dialog::actions()
                        .child(
                            dialog::text_action(|| DialogAction::Neutral)
                                .on_press(cancel_button)
                                .child(text(move || copy.text(T::SettingsShortcutCancel))),
                        )
                        .child(
                            labeled_button(ButtonTone::Primary, ButtonSize::Default, "check")
                                .test_id("settings-shortcut-save")
                                .accessibility_label(move || {
                                    Some(copy.text(T::SettingsShortcutApply).into())
                                })
                                .disabled(move || draft.get().is_none() || error.get().is_some())
                                .on_press(move || {
                                    let Some(stroke) = draft.get_untracked() else {
                                        return;
                                    };
                                    let patch = binding_patch(action, stroke);
                                    match validate_patch(keys.get_untracked(), platform, &patch) {
                                        Ok(()) => {
                                            panel.choose_shortcuts(patch);
                                            close();
                                        }
                                        Err(reason) => error.set(Some(reason)),
                                    }
                                })
                                .child(text(move || copy.text(T::SettingsShortcutApply))),
                        ),
                ),
        )
}

fn key_hint(copy: CopyHandle, binding: Option<String>) -> AnyElement {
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
        None => text(move || copy.text(T::SettingsShortcutUnbound))
            .modern_type(style::typography::SETTINGS_NOTE)
            .text_color(style::color(ColorRole::Quiet))
            .into_element(),
    }
}

fn error_label(copy: CopyHandle, error: Signal<Option<ShortcutError>>) -> impl IntoElement {
    text(move || match error.get() {
        Some(ShortcutError::Conflict(other)) => copy.format(
            T::SettingsShortcutConflict,
            &[("action", copy.text(caption(other)))],
        ),
        Some(_) => copy.text(T::SettingsShortcutInvalid),
        None => String::new(),
    })
    .modern_type(style::typography::SETTINGS_NOTE)
    .text_color(style::color(ColorRole::Danger))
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
    // Leave bare Tab and Escape to the native dialog. Consume bindable chords
    // (and bare Enter/Space) before the platform can perform defaults.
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
                ["enter", "space"]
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
