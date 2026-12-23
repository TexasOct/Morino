use octarium_domain::settings::locale::{LocalePreference, SupportedLocale};

use super::resolve_locale;

#[test]
fn explicit_locale_overrides_system_languages() {
    let en = vec!["en-US".to_owned()];
    let zh = vec!["zh-Hans-CN".to_owned()];
    assert_eq!(
        resolve_locale(Some(LocalePreference::Explicit(SupportedLocale::ZhCn)), &en),
        SupportedLocale::ZhCn
    );
    assert_eq!(
        resolve_locale(Some(LocalePreference::Explicit(SupportedLocale::EnUs)), &zh),
        SupportedLocale::EnUs
    );
}

#[test]
fn system_locale_uses_preferred_languages_and_none_defaults() {
    let zh_first = vec!["zh-Hans-CN".to_owned(), "en-US".to_owned()];
    let unsupported = vec!["fr-FR".to_owned()];
    assert_eq!(
        resolve_locale(Some(LocalePreference::System), &zh_first),
        SupportedLocale::ZhCn
    );
    assert_eq!(
        resolve_locale(Some(LocalePreference::System), &unsupported),
        SupportedLocale::EnUs
    );
    assert_eq!(
        resolve_locale(Some(LocalePreference::System), &[]),
        SupportedLocale::EnUs
    );
    assert_eq!(resolve_locale(None, &zh_first), SupportedLocale::EnUs);
}
