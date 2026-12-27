//! Localization catalog bridge exported as `MorinoI18n`.

use std::{cell::RefCell, collections::HashMap, sync::OnceLock};

use morino_domain::settings::locale::{LocalePreference, SupportedLocale};
use morino_i18n::{I18n, message::MessageId};
use nsh_core::prelude::*;

use crate::{
    core::client::ClientCore,
    persistence::preferences::{client_directory, load_local_preferences},
};

thread_local! {
    static CATALOG: RefCell<I18n> = RefCell::new(I18n::new(initial_locale()));
}

fn initial_locale() -> SupportedLocale {
    let pref = load_local_preferences(&client_directory())
        .ok()
        .map(|prefs| LocalePreference::from_persisted(prefs.locale_override.as_deref()));
    resolve_locale(pref)
}

fn preferred_languages() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        crate::platform::os::preferred_languages()
    }
    #[cfg(not(target_os = "macos"))]
    {
        // `MorinoI18n::supported_locales()` runs at top-level JS module load
        // before NSH enters the reactive runtime; calling `locale_settings()`
        // outside the engine thread panics with "no reactive runtime".
        let languages: Vec<String> = std::panic::catch_unwind(nsh_core::element::locale_settings)
            .map(|settings| {
                settings
                    .languages
                    .iter()
                    .map(|language| language.to_string())
                    .collect()
            })
            .unwrap_or_default();
        if !languages.is_empty() {
            return languages;
        }
        std::env::var("LC_ALL")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var("LANG").ok().filter(|v| !v.is_empty()))
            .into_iter()
            .collect()
    }
}

fn resolve_locale_from(pref: Option<LocalePreference>, languages: &[String]) -> SupportedLocale {
    match pref {
        Some(LocalePreference::Explicit(locale)) => locale,
        Some(LocalePreference::System) => languages
            .iter()
            .find_map(|language| SupportedLocale::from_candidate(language))
            .unwrap_or_default(),
        None => SupportedLocale::default(),
    }
}

fn resolve_locale(pref: Option<LocalePreference>) -> SupportedLocale {
    match pref {
        Some(LocalePreference::Explicit(locale)) => locale,
        Some(LocalePreference::System) => resolve_locale_from(pref, &preferred_languages()),
        None => SupportedLocale::default(),
    }
}

fn with_catalog<R>(read: impl FnOnce(&mut I18n) -> R) -> R {
    if let Some(core) = ClientCore::current() {
        let mut copy = core.locale_cell.borrow_mut();
        read(&mut copy)
    } else {
        CATALOG.with(|catalog| read(&mut catalog.borrow_mut()))
    }
}

thread_local! {
    static LOCALE_SIGNAL: RefCell<Option<Signal<String>>> = const { RefCell::new(None) };
}

fn publish_locale(tag: String) {
    let state = LOCALE_SIGNAL.with(|slot| *slot.borrow());
    if let Some(state) = state {
        nsh_core::element::spawn(async move {
            if state.get_untracked() != tag {
                state.set(tag);
            }
        });
    }
}

pub(crate) fn notify_locale_changed(locale: SupportedLocale) {
    CATALOG.with(|catalog| catalog.borrow_mut().set_locale(locale));
    publish_locale(locale.tag().to_owned());
}

pub(super) fn set_active_locale_preference(pref: LocalePreference) {
    let locale = resolve_locale(Some(pref));
    if let Some(core) = ClientCore::current() {
        core.locale_cell.borrow_mut().set_locale(locale);
    }
    notify_locale_changed(locale);
}

/// One selectable locale entry exposed to TSX Settings.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct LocaleEntry {
    /// Wire locale code (`system`, `en-US`, or `zh-CN`).
    pub code: String,
    /// Localized display label.
    pub label: String,
}

/// Morino localization lookup backed by `morino-i18n`.
#[module]
pub struct MorinoI18n;

#[module]
impl MorinoI18n {
    /// Reactive active locale tag (`en-US` or `zh-CN`).
    pub fn locale(_cx: &mut ModuleCx) -> Signal<String> {
        let state = global::<String>();
        LOCALE_SIGNAL.with(|slot| *slot.borrow_mut() = Some(state));
        let current = Self::current_locale();
        if state.get_untracked() != current {
            state.set(current);
        }
        state
    }

    /// Re-resolves the active locale from preference and current OS language.
    pub fn refresh_locale(_cx: &mut ModuleCx) -> String {
        let pref = ClientCore::current()
            .and_then(|core| {
                core.settings.as_ref().map(|settings| {
                    let prefs = settings.preference_snapshot();
                    LocalePreference::from_persisted(prefs.locale_override.as_deref())
                })
            })
            .unwrap_or_else(|| {
                load_local_preferences(&client_directory())
                    .ok()
                    .map(|prefs| LocalePreference::from_persisted(prefs.locale_override.as_deref()))
                    .unwrap_or(LocalePreference::System)
            });
        let locale = resolve_locale(Some(pref));
        if let Some(core) = ClientCore::current() {
            core.locale_cell.borrow_mut().set_locale(locale);
        }
        CATALOG.with(|catalog| catalog.borrow_mut().set_locale(locale));
        publish_locale(locale.tag().to_owned());
        locale.tag().to_owned()
    }

    /// Returns the currently resolved locale tag (`en-US` or `zh-CN`).
    pub fn current_locale() -> String {
        with_catalog(|i18n| i18n.locale().tag().to_owned())
    }

    /// Returns the supported locale options for the Language selector.
    pub fn supported_locales() -> Vec<LocaleEntry> {
        with_catalog(|i18n| {
            vec![
                LocaleEntry {
                    code: "system".to_owned(),
                    label: i18n.tr(MessageId::LocaleSystemDefault, &[]),
                },
                LocaleEntry {
                    code: SupportedLocale::EnUs.tag().to_owned(),
                    label: i18n.tr(MessageId::LocaleEnglish, &[]),
                },
                LocaleEntry {
                    code: SupportedLocale::ZhCn.tag().to_owned(),
                    label: i18n.tr(MessageId::LocaleChinese, &[]),
                },
            ]
        })
    }

    /// Translates a named message key with its `title` placeholder.
    pub fn tr_title(key: String, title: String) -> String {
        let Some(id) = lookup_message_id(&key) else {
            return key;
        };
        with_catalog(|i18n| i18n.tr(id, &[("title", morino_i18n::message::UiValue::Text(title))]))
    }

    /// Translates a Morino message key with JSON-encoded placeholder arguments.
    pub fn tr_args(key: String, args_json: String) -> String {
        let Some(id) = lookup_message_id(&key) else {
            return key;
        };
        let Ok(serde_json::Value::Object(map)) =
            serde_json::from_str::<serde_json::Value>(&args_json)
        else {
            return with_catalog(|i18n| i18n.tr(id, &[]));
        };
        let args: Vec<(&'static str, morino_i18n::message::UiValue)> = map
            .into_iter()
            .filter_map(|(name, value)| {
                let static_name: &'static str = match name.as_str() {
                    "host" => "host",
                    "device" => "device",
                    "title" => "title",
                    "seconds" => "seconds",
                    "count" => "count",
                    "reason" => "reason",
                    "name" => "name",
                    "project" => "project",
                    "workspace" => "workspace",
                    "remote" => "remote",
                    "requirement" => "requirement",
                    "version" => "version",
                    "window" => "window",
                    _ => return None,
                };
                let ui = match value {
                    serde_json::Value::String(text) => morino_i18n::message::UiValue::Text(text),
                    serde_json::Value::Number(num) => {
                        if let Some(i) = num.as_i64() {
                            morino_i18n::message::UiValue::Integer(i)
                        } else if let Some(u) = num.as_u64() {
                            morino_i18n::message::UiValue::Unsigned(u)
                        } else {
                            morino_i18n::message::UiValue::Decimal(num.as_f64().unwrap_or(0.0))
                        }
                    }
                    other => morino_i18n::message::UiValue::Text(other.to_string()),
                };
                Some((static_name, ui))
            })
            .collect();
        with_catalog(|i18n| i18n.tr(id, &args))
    }

    /// Translates a Morino message key using the active locale catalog.
    pub fn tr(key: String) -> String {
        if key == "about.versionLabel" {
            return with_catalog(|i18n| {
                if i18n.locale() == SupportedLocale::ZhCn {
                    "版本".to_owned()
                } else {
                    "Version".to_owned()
                }
            });
        }
        let Some(id) = lookup_message_id(&key) else {
            return key;
        };
        with_catalog(|i18n| i18n.tr(id, &[]))
    }
}

fn lookup_message_id(key: &str) -> Option<MessageId> {
    static IDS: OnceLock<HashMap<&'static str, MessageId>> = OnceLock::new();
    IDS.get_or_init(|| {
        MessageId::ALL
            .iter()
            .copied()
            .map(|id| (id.key(), id))
            .collect()
    })
    .get(key)
    .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_locale_uses_preferred_languages_and_explicit_wins() {
        let langs = vec!["fr-FR".to_owned(), "zh-CN".to_owned()];
        assert_eq!(
            resolve_locale_from(Some(LocalePreference::System), &langs),
            SupportedLocale::ZhCn,
        );
        assert_eq!(
            resolve_locale_from(
                Some(LocalePreference::Explicit(SupportedLocale::EnUs)),
                &langs
            ),
            SupportedLocale::EnUs,
        );
        assert_eq!(
            resolve_locale_from(None, &langs),
            SupportedLocale::default()
        );
    }

    #[test]
    fn tr_args_interpolates_text_and_numeric_placeholders() {
        let _ = set_active_locale_preference(LocalePreference::Explicit(SupportedLocale::EnUs));
        let subtitle = MorinoI18n::tr_args(
            "navigator-archive-subtitle".to_owned(),
            r#"{"host":"Mac"}"#.to_owned(),
        );
        assert_eq!(subtitle, "Mac");
        let connect = MorinoI18n::tr_args(
            "navigator-host-connect".to_owned(),
            r#"{"host":"Remote"}"#.to_owned(),
        );
        assert_eq!(connect, "Connect to Remote");
    }

    #[test]
    fn notify_locale_changed_updates_current_locale_catalog() {
        notify_locale_changed(SupportedLocale::ZhCn);
        assert_eq!(CATALOG.with(|c| c.borrow().locale()), SupportedLocale::ZhCn);
        notify_locale_changed(SupportedLocale::EnUs);
        assert_eq!(CATALOG.with(|c| c.borrow().locale()), SupportedLocale::EnUs);
    }
}
