//! Interface language category. The selector emits the existing typed locale
//! intent; persistence and unsupported-tag handling remain with the store.
use morino_domain::settings::locale::{LocalePreference, SupportedLocale};
use morino_i18n::message::MessageId;
use nsh_base::{SelectEvent, SelectItem, SelectValue};
use nsh_core::prelude::*;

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
    view().flex_col().child(crate::style::setting_row(
        move || copy.text(crate::i18n::SettingsMessage::SettingsLanguageHint),
        Some(move || copy.text(crate::i18n::SettingsMessage::SettingsLanguageNote)),
        crate::style::settings_select()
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
            .accessibility_label(move || {
                Some(
                    copy.text(crate::i18n::SettingsMessage::SettingsLanguageHint)
                        .into(),
                )
            })
            .on_open_change(move |event: &SelectEvent| {
                if let SelectEvent::OpenChange(open, _) = event {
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
            .trigger(crate::style::settings_select_trigger(
                "globe",
                move || {
                    copy.text(label(LocalePreference::from_persisted(
                        feedback.get().preferences.locale_override.as_deref(),
                    )))
                },
                move || expanded.get(),
            )),
    ))
}

fn key(value: LocalePreference) -> &'static str {
    match value {
        LocalePreference::System => "system",
        LocalePreference::Explicit(SupportedLocale::EnUs) => "en-US",
        LocalePreference::Explicit(SupportedLocale::ZhCn) => "zh-CN",
    }
}

fn label(value: LocalePreference) -> morino_i18n::message::MessageRef {
    match value {
        LocalePreference::System => crate::i18n::SettingsMessage::AppearanceSystem.into(),
        LocalePreference::Explicit(SupportedLocale::EnUs) => MessageId::LocaleEnglish.into(),
        LocalePreference::Explicit(SupportedLocale::ZhCn) => MessageId::LocaleChinese.into(),
    }
}
