//! Plugin-owned Fluent localization catalogs.
//!
//! Each plugin constructs its own [`PluginCatalog`] with at least one default
//! language and registers additional locales as needed. Lookups fall back from
//! the active locale to the plugin's default locale (then English if present,
//! then the first registered locale, then the raw key) without ever panicking.

use std::{collections::BTreeMap, sync::Arc};

use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use morino_domain::settings::locale::SupportedLocale;
use unic_langid::LanguageIdentifier;

use crate::message::UiValue;

/// Isolated Fluent message catalog owned by one plugin.
///
/// Construction requires a default locale and its Fluent source, guaranteeing
/// every plugin defines at least one language.
pub struct PluginCatalog {
    default_locale: SupportedLocale,
    bundles: BTreeMap<&'static str, FluentBundle<Arc<FluentResource>>>,
    order: Vec<SupportedLocale>,
}

impl PluginCatalog {
    /// Creates a plugin catalog with its required default language bundle.
    pub fn new(default_locale: SupportedLocale, default_ftl: &str) -> Self {
        let mut catalog = Self {
            default_locale,
            bundles: BTreeMap::new(),
            order: Vec::new(),
        };
        catalog.insert_locale(default_locale, default_ftl);
        catalog
    }

    /// Registers (or replaces) an additional language bundle for this plugin.
    pub fn with_locale(mut self, locale: SupportedLocale, ftl: &str) -> Self {
        self.insert_locale(locale, ftl);
        self
    }

    fn insert_locale(&mut self, locale: SupportedLocale, ftl: &str) {
        let resource = match FluentResource::try_new(ftl.to_owned()) {
            Ok(resource) | Err((resource, _)) => Arc::new(resource),
        };
        let langid: LanguageIdentifier = locale.tag().parse().expect("static locale tag");
        let mut bundle = FluentBundle::new_concurrent(vec![langid]);
        bundle.set_use_isolating(false);
        let _ = bundle.add_resource(resource);
        if !self.order.contains(&locale) {
            self.order.push(locale);
        }
        self.bundles.insert(locale.tag(), bundle);
    }

    /// The required default language configured when this catalog was created.
    pub fn default_locale(&self) -> SupportedLocale {
        self.default_locale
    }

    /// All languages registered in this plugin catalog (always non-empty).
    pub fn locales(&self) -> &[SupportedLocale] {
        &self.order
    }

    /// Whether this plugin supplies translations for `locale`.
    pub fn has_locale(&self, locale: SupportedLocale) -> bool {
        self.bundles.contains_key(locale.tag())
    }

    /// Formats `key` for `locale`, falling back to `default_locale`, English,
    /// the first registered locale, and finally `key` itself.
    pub fn tr(&mut self, locale: SupportedLocale, key: &str, args: &[(&str, UiValue)]) -> String {
        let mut values = FluentArgs::new();
        for (name, value) in args {
            match value {
                UiValue::Text(value) => values.set(*name, value.as_str()),
                UiValue::Integer(value) => values.set(*name, *value),
                UiValue::Unsigned(value) => values.set(*name, *value),
                UiValue::Decimal(value) => values.set(*name, *value),
            }
        }
        let mut candidates = Vec::with_capacity(self.order.len() + 3);
        candidates.push(locale);
        if !candidates.contains(&self.default_locale) {
            candidates.push(self.default_locale);
        }
        if !candidates.contains(&SupportedLocale::EnUs) {
            candidates.push(SupportedLocale::EnUs);
        }
        for registered in &self.order {
            if !candidates.contains(registered) {
                candidates.push(*registered);
            }
        }
        for candidate in candidates {
            let Some(bundle) = self.bundles.get(candidate.tag()) else {
                continue;
            };
            let Some(pattern) = bundle.get_message(key).and_then(|m| m.value()) else {
                continue;
            };
            let mut errors = Vec::new();
            let text = bundle
                .format_pattern(pattern, Some(&values), &mut errors)
                .into_owned();
            if errors.is_empty() && !text.trim().is_empty() {
                return text;
            }
        }
        key.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use morino_domain::settings::locale::SupportedLocale;

    use super::PluginCatalog;
    use crate::{
        I18n,
        message::{UiText, UiValue},
    };

    #[test]
    fn single_language_plugin_catalog_falls_back_to_default_locale() {
        let mut catalog = PluginCatalog::new(
            SupportedLocale::EnUs,
            "hello = Hello, { $name }!\nonly-en = English only\n",
        );
        assert_eq!(catalog.default_locale(), SupportedLocale::EnUs);
        assert_eq!(catalog.locales(), &[SupportedLocale::EnUs]);
        assert!(catalog.has_locale(SupportedLocale::EnUs));
        assert!(!catalog.has_locale(SupportedLocale::ZhCn));

        let formatted = catalog.tr(
            SupportedLocale::ZhCn,
            "hello",
            &[("name", UiValue::Text("Morino".into()))],
        );
        assert_eq!(formatted, "Hello, Morino!");
        assert!(!formatted.contains('\u{2068}'));
        assert!(!formatted.contains('\u{2069}'));
        assert_eq!(
            catalog.tr(SupportedLocale::ZhCn, "missing-key", &[]),
            "missing-key"
        );
    }

    #[test]
    fn multi_language_plugin_catalog_uses_active_locale_and_falls_back() {
        let mut catalog = PluginCatalog::new(
            SupportedLocale::EnUs,
            "greeting = Hello\nfallback-only = Fallback\n",
        )
        .with_locale(SupportedLocale::ZhCn, "greeting = 你好\n");

        assert_eq!(
            catalog.tr(SupportedLocale::ZhCn, "greeting", &[]),
            "你好"
        );
        assert_eq!(
            catalog.tr(SupportedLocale::ZhCn, "fallback-only", &[]),
            "Fallback"
        );
        assert_eq!(
            catalog.tr(SupportedLocale::EnUs, "greeting", &[]),
            "Hello"
        );
    }

    #[test]
    fn i18n_isolates_plugin_catalogs_with_identical_keys() {
        let mut i18n = I18n::new(SupportedLocale::ZhCn);
        i18n.register_plugin_catalog(
            "alpha",
            PluginCatalog::new(SupportedLocale::EnUs, "title = Alpha\n")
                .with_locale(SupportedLocale::ZhCn, "title = 甲\n"),
        );
        i18n.register_plugin_catalog(
            "beta",
            PluginCatalog::new(SupportedLocale::EnUs, "title = Beta\n"),
        );

        assert_eq!(i18n.render(&UiText::plugin("alpha", "title")), "甲");
        assert_eq!(i18n.render(&UiText::plugin("beta", "title")), "Beta");
        assert_eq!(i18n.render(&UiText::plugin("unknown", "title")), "title");
    }
}
