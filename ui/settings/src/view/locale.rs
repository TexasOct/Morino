//! Interface language category. The selector emits the existing typed locale
//! intent; persistence and unsupported-tag handling remain with the store.
use nsh_base::{SelectItem, SelectValue};
use nsh_core::prelude::*;
use octarium_domain::settings::locale::{LocalePreference, SupportedLocale};
use octarium_i18n::message::MessageId as T;
use octarium_ui_kit::style;
use octarium_ui_kit::{input::select_trigger, row::setting_row};

use super::panel::SettingsPanel;

pub(super) fn category(panel: SettingsPanel) -> impl IntoElement {
    let copy = panel.copy;
    let feedback = panel.feedback;
    let composing = panel.composing;
    let search_composing = panel.search_composing;
    let picker_open = panel.font_picker_open;
    let expanded = signal(false);
    let import_picker_open = panel.syntax_picker_open;
    let blocked =
        computed(move || composing.get() || search_composing.get() || import_picker_open.get());
    let choose = panel;
    view().flex_col().child(setting_row(
        move || copy.text(T::SettingsLanguageHint),
        Some(move || copy.text(T::SettingsLanguageNote)),
        style::settings_select()
            .items(move || {
                [LocalePreference::System]
                    .into_iter()
                    .chain(SupportedLocale::ALL.map(LocalePreference::Explicit))
                    .map(|value| SelectItem::new(key(value), copy.text(label(value))))
                    .collect::<Vec<_>>()
            })
            .value(move || {
                SelectValue::Controlled(Some(
                    key(LocalePreference::from_persisted(
                        feedback.get().preferences.locale_override.as_deref(),
                    ))
                    .into(),
                ))
            })
            .disabled(move || blocked.get())
            .accessibility_label(move || Some(copy.text(T::SettingsLanguageHint).into()))
            .on_open_change(move |event: &nsh_base::SelectEvent| {
                if let nsh_base::SelectEvent::OpenChange(open, _) = event {
                    expanded.set(*open);
                    picker_open.set(*open);
                }
            })
            .on_change(move |value: &Option<SharedString>| {
                if blocked.get() {
                    return;
                }
                let locale = match value.as_deref() {
                    Some("system") => LocalePreference::System,
                    Some("en-US") => LocalePreference::Explicit(SupportedLocale::EnUs),
                    Some("zh-CN") => LocalePreference::Explicit(SupportedLocale::ZhCn),
                    _ => return,
                };
                choose.choose_locale(locale);
            })
            .trigger(
                select_trigger(
                    "globe",
                    move || {
                        copy.text(label(LocalePreference::from_persisted(
                            feedback.get().preferences.locale_override.as_deref(),
                        )))
                    },
                    move || expanded.get(),
                )
                .disabled_style(|s| s.opacity(1.0)),
            ),
    ))
}

fn key(value: LocalePreference) -> &'static str {
    match value {
        LocalePreference::System => "system",
        LocalePreference::Explicit(SupportedLocale::EnUs) => "en-US",
        LocalePreference::Explicit(SupportedLocale::ZhCn) => "zh-CN",
    }
}

fn label(value: LocalePreference) -> T {
    match value {
        LocalePreference::System => T::AppearanceSystem,
        LocalePreference::Explicit(SupportedLocale::EnUs) => T::LocaleEnglish,
        LocalePreference::Explicit(SupportedLocale::ZhCn) => T::LocaleChinese,
    }
}
