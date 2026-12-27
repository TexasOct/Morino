//! Unified Rust + TS plugin localization catalogs and shared registry.
//!
//! Each plugin constructs its own [`PluginCatalog`] (from Fluent `.ftl` bundles
//! or plain key-value maps) with at least one default language and registers it
//! into the process-wide registry via [`register_plugin`]. Every [`crate::I18n`]
//! instance reads from that shared registry (with optional per-instance
//! overrides). Lookups fall back from the active locale to the plugin's default
//! locale (then English if present, then the first registered locale, then the
//! raw key) without ever panicking.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, LazyLock, RwLock},
};

use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use morino_domain::settings::locale::SupportedLocale;
use unic_langid::LanguageIdentifier;

use crate::message::UiValue;

static GLOBAL_PLUGINS: LazyLock<RwLock<BTreeMap<String, Arc<PluginCatalog>>>> =
    LazyLock::new(|| RwLock::new(BTreeMap::new()));

/// Registers (or replaces) a plugin localization catalog in the shared
/// process-wide registry visible to every [`crate::I18n`] instance and TS host.
pub fn register_plugin(plugin_id: impl Into<String>, catalog: PluginCatalog) {
    let mut guard = GLOBAL_PLUGINS.write().unwrap_or_else(|e| e.into_inner());
    guard.insert(plugin_id.into(), Arc::new(catalog));
}

/// Removes a plugin localization catalog from the shared process-wide registry.
pub fn unregister_plugin(plugin_id: &str) {
    let mut guard = GLOBAL_PLUGINS.write().unwrap_or_else(|e| e.into_inner());
    guard.remove(plugin_id);
}

/// Returns whether a plugin localization catalog is registered globally.
pub fn has_plugin(plugin_id: &str) -> bool {
    let guard = GLOBAL_PLUGINS.read().unwrap_or_else(|e| e.into_inner());
    guard.contains_key(plugin_id)
}

pub(crate) fn get_global_plugin(plugin_id: &str) -> Option<Arc<PluginCatalog>> {
    let guard = GLOBAL_PLUGINS.read().unwrap_or_else(|e| e.into_inner());
    guard.get(plugin_id).cloned()
}

pub(crate) fn with_global_plugins<R>(
    f: impl FnOnce(&BTreeMap<String, Arc<PluginCatalog>>) -> R,
) -> R {
    let guard = GLOBAL_PLUGINS.read().unwrap_or_else(|e| e.into_inner());
    f(&guard)
}

enum PluginLocaleBundle {
    Fluent(FluentBundle<Arc<FluentResource>>),
    Map(BTreeMap<String, String>),
}

impl PluginLocaleBundle {
    fn from_ftl(locale_tag: &str, ftl: &str) -> Self {
        let resource = match FluentResource::try_new(ftl.to_owned()) {
            Ok(resource) | Err((resource, _)) => Arc::new(resource),
        };
        let langid: LanguageIdentifier = locale_tag
            .parse()
            .unwrap_or_else(|_| "en-US".parse().expect("static fallback locale tag"));
        let mut bundle = FluentBundle::new_concurrent(vec![langid]);
        bundle.set_use_isolating(false);
        let _ = bundle.add_resource(resource);
        Self::Fluent(bundle)
    }

    fn format(&self, key: &str, args: &[(&str, UiValue)]) -> Option<String> {
        match self {
            Self::Fluent(bundle) => {
                let pattern = bundle.get_message(key).and_then(|m| m.value())?;
                let mut values = FluentArgs::new();
                for (name, value) in args {
                    match value {
                        UiValue::Text(value) => values.set(*name, value.as_str()),
                        UiValue::Integer(value) => values.set(*name, *value),
                        UiValue::Unsigned(value) => values.set(*name, *value),
                        UiValue::Decimal(value) => values.set(*name, *value),
                    }
                }
                let mut errors = Vec::new();
                let text = bundle
                    .format_pattern(pattern, Some(&values), &mut errors)
                    .into_owned();
                if errors.is_empty() && !text.trim().is_empty() {
                    Some(text)
                } else {
                    None
                }
            }
            Self::Map(entries) => {
                let template = entries.get(key)?;
                if template.trim().is_empty() {
                    return None;
                }
                Some(interpolate_map(template, args))
            }
        }
    }
}

fn interpolate_map(template: &str, args: &[(&str, UiValue)]) -> String {
    if args.is_empty() {
        return template.to_owned();
    }
    let mut out = String::with_capacity(template.len());
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{'
            && let Some(end_rel) = template[i + 1..].find('}')
        {
            let inner = &template[i + 1..i + 1 + end_rel];
            let trimmed = inner.trim();
            let name = trimmed.strip_prefix('$').unwrap_or(trimmed);
            if !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                && let Some((_, value)) = args.iter().find(|(k, _)| *k == name)
            {
                match value {
                    UiValue::Text(text) => out.push_str(text),
                    UiValue::Integer(n) => out.push_str(&n.to_string()),
                    UiValue::Unsigned(n) => out.push_str(&n.to_string()),
                    UiValue::Decimal(n) => out.push_str(&n.to_string()),
                }
                i += end_rel + 2;
                continue;
            }
        }
        let ch = template[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Isolated localization catalog owned by one Rust or TS plugin.
///
/// Construction requires a default locale and at least one language bundle.
pub struct PluginCatalog {
    default_locale: String,
    bundles: BTreeMap<String, PluginLocaleBundle>,
    order: Vec<String>,
}

impl PluginCatalog {
    /// Creates a plugin catalog with its required default Fluent bundle.
    pub fn new(default_locale: SupportedLocale, default_ftl: &str) -> Self {
        let mut catalog = Self {
            default_locale: default_locale.tag().to_owned(),
            bundles: BTreeMap::new(),
            order: Vec::new(),
        };
        catalog.insert_ftl(default_locale.tag(), default_ftl);
        catalog
    }

    /// Registers (or replaces) an additional Fluent language bundle.
    pub fn with_locale(mut self, locale: SupportedLocale, ftl: &str) -> Self {
        self.insert_ftl(locale.tag(), ftl);
        self
    }

    /// Builds a plugin catalog from plain key-value locale maps (used by TS
    /// `definePluginI18n`).
    pub fn from_maps(
        default_locale: impl Into<String>,
        locales: BTreeMap<String, BTreeMap<String, String>>,
    ) -> Result<Self, String> {
        let default_locale = default_locale.into();
        if locales.is_empty() {
            return Err("Plugin i18n must define at least one locale".to_owned());
        }
        let default_bundle = locales.get(&default_locale).ok_or_else(|| {
            format!("Plugin i18n defaultLocale '{default_locale}' is missing from locales")
        })?;
        if default_bundle.is_empty() || default_bundle.values().all(|v| v.trim().is_empty()) {
            return Err(format!(
                "Plugin i18n defaultLocale '{default_locale}' must define at least one non-empty message"
            ));
        }
        let mut bundles = BTreeMap::new();
        let mut order = Vec::with_capacity(locales.len());
        for (tag, entries) in locales {
            if !order.contains(&tag) {
                order.push(tag.clone());
            }
            bundles.insert(tag, PluginLocaleBundle::Map(entries));
        }
        Ok(Self {
            default_locale,
            bundles,
            order,
        })
    }

    /// Builds a plugin catalog from Fluent `.ftl` source strings keyed by locale tag.
    pub fn from_ftl_maps(
        default_locale: impl Into<String>,
        locales: BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let default_locale = default_locale.into();
        if locales.is_empty() {
            return Err("Plugin i18n must define at least one locale".to_owned());
        }
        let default_ftl = locales.get(&default_locale).ok_or_else(|| {
            format!("Plugin i18n defaultLocale '{default_locale}' is missing from locales")
        })?;
        if default_ftl.trim().is_empty() {
            return Err(format!(
                "Plugin i18n defaultLocale '{default_locale}' must define at least one non-empty message"
            ));
        }
        let mut catalog = Self {
            default_locale,
            bundles: BTreeMap::new(),
            order: Vec::new(),
        };
        for (tag, ftl) in locales {
            catalog.insert_ftl(&tag, &ftl);
        }
        Ok(catalog)
    }

    fn insert_ftl(&mut self, locale_tag: &str, ftl: &str) {
        let tag = locale_tag.to_owned();
        if !self.order.contains(&tag) {
            self.order.push(tag.clone());
        }
        self.bundles
            .insert(tag, PluginLocaleBundle::from_ftl(locale_tag, ftl));
    }

    /// The required default language configured when this catalog was created.
    pub fn default_locale(&self) -> SupportedLocale {
        SupportedLocale::from_candidate(&self.default_locale).unwrap_or_default()
    }

    /// The exact default locale tag string configured for this catalog.
    pub fn default_locale_tag(&self) -> &str {
        &self.default_locale
    }

    /// All registered locale tags in insertion order (always non-empty).
    pub fn locales(&self) -> &[String] {
        &self.order
    }

    /// Whether this plugin supplies translations for `locale`.
    pub fn has_locale(&self, locale: SupportedLocale) -> bool {
        self.bundles.contains_key(locale.tag())
    }

    fn candidate_tags<'a>(&'a self, locale: SupportedLocale) -> Vec<&'a str> {
        let requested = locale.tag();
        let req_lower = requested.to_ascii_lowercase();
        let req_base = req_lower.split(['-', '_']).next().unwrap_or("");
        let mut candidates: Vec<&'a str> = Vec::with_capacity(self.order.len() + 3);
        let mut push = |tag: &'a str| {
            if !candidates.contains(&tag) {
                candidates.push(tag);
            }
        };
        if let Some((k, _)) = self.bundles.get_key_value(requested) {
            push(k.as_str());
        }
        for tag in &self.order {
            if tag.eq_ignore_ascii_case(requested) {
                push(tag.as_str());
            }
        }
        if !req_base.is_empty() {
            for tag in &self.order {
                let lower = tag.to_ascii_lowercase();
                let base = lower.split(['-', '_']).next().unwrap_or("");
                if base == req_base {
                    push(tag.as_str());
                }
            }
        }
        if let Some((k, _)) = self.bundles.get_key_value(&self.default_locale) {
            push(k.as_str());
        }
        if let Some((k, _)) = self.bundles.get_key_value(SupportedLocale::EnUs.tag()) {
            push(k.as_str());
        }
        for tag in &self.order {
            push(tag.as_str());
        }
        candidates
    }

    /// Attempts to format `key` for `locale`, returning `None` if no registered
    /// bundle provides a valid non-empty entry for `key`.
    pub fn try_tr(
        &self,
        locale: SupportedLocale,
        key: &str,
        args: &[(&str, UiValue)],
    ) -> Option<String> {
        for tag in self.candidate_tags(locale) {
            let Some(bundle) = self.bundles.get(tag) else {
                continue;
            };
            if let Some(text) = bundle.format(key, args) {
                return Some(text);
            }
        }
        None
    }

    /// Formats `key` for `locale`, falling back to `default_locale`, English,
    /// the first registered locale, and finally `key` itself.
    pub fn tr(&self, locale: SupportedLocale, key: &str, args: &[(&str, UiValue)]) -> String {
        self.try_tr(locale, key, args)
            .unwrap_or_else(|| key.to_owned())
    }
}

/// Validates a plugin's `en-US` and `zh-CN` Fluent bundles against its declared
/// message key list without pulling `fluent-syntax` into production builds.
pub fn validate_plugin_ftl(
    plugin_id: &str,
    keys: &[&str],
    en_ftl: &str,
    zh_ftl: &str,
) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    let expected: BTreeSet<&str> = keys.iter().copied().collect();
    if expected.len() != keys.len() {
        errors.push(format!("plugin '{plugin_id}': duplicate key in enum"));
    }
    for (locale, source) in [("en-US", en_ftl), ("zh-CN", zh_ftl)] {
        let resource = match FluentResource::try_new(source.to_owned()) {
            Ok(resource) => resource,
            Err((resource, parse_errors)) => {
                errors.push(format!(
                    "plugin '{plugin_id}' ({locale}): parse errors: {parse_errors:?}"
                ));
                resource
            }
        };
        let mut present = BTreeSet::new();
        for line in source.lines() {
            if line.starts_with(char::is_whitespace)
                || line.starts_with('#')
                || line.starts_with('-')
            {
                continue;
            }
            if let Some((lhs, _)) = line.split_once('=') {
                let name = lhs.trim();
                if !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    && !present.insert(name)
                {
                    errors.push(format!(
                        "plugin '{plugin_id}' ({locale}): duplicate message '{name}'"
                    ));
                }
            }
        }
        let missing: Vec<_> = expected.difference(&present).copied().collect();
        let extra: Vec<_> = present.difference(&expected).copied().collect();
        if !missing.is_empty() || !extra.is_empty() {
            errors.push(format!(
                "plugin '{plugin_id}' ({locale}): missing={missing:?}, extra={extra:?}"
            ));
        }
        let langid: LanguageIdentifier = locale.parse().expect("static locale");
        let mut bundle = FluentBundle::new_concurrent(vec![langid]);
        if let Err(add_errors) = bundle.add_resource(Arc::new(resource)) {
            errors.push(format!(
                "plugin '{plugin_id}' ({locale}): add_resource errors: {add_errors:?}"
            ));
        }
        for name in &present {
            if bundle.get_message(name).and_then(|m| m.value()).is_none() {
                errors.push(format!(
                    "plugin '{plugin_id}' ({locale}): message '{name}' has no value"
                ));
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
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
        let catalog = PluginCatalog::new(
            SupportedLocale::EnUs,
            "hello = Hello, { $name }!\nonly-en = English only\n",
        );
        assert_eq!(catalog.default_locale(), SupportedLocale::EnUs);
        assert_eq!(catalog.locales(), &["en-US".to_owned()]);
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
        let catalog = PluginCatalog::new(
            SupportedLocale::EnUs,
            "greeting = Hello\nfallback-only = Fallback\n",
        )
        .with_locale(SupportedLocale::ZhCn, "greeting = 你好\n");

        assert_eq!(catalog.tr(SupportedLocale::ZhCn, "greeting", &[]), "你好");
        assert_eq!(
            catalog.tr(SupportedLocale::ZhCn, "fallback-only", &[]),
            "Fallback"
        );
        assert_eq!(catalog.tr(SupportedLocale::EnUs, "greeting", &[]), "Hello");
    }

    #[test]
    fn global_registry_serves_both_rust_ftl_and_ts_map_catalogs_and_switches_locale() {
        use std::collections::BTreeMap;

        let mut ts_en = BTreeMap::new();
        ts_en.insert("ts-hello".to_owned(), "Hi {name} ({ $count })".to_owned());
        let mut ts_zh = BTreeMap::new();
        ts_zh.insert("ts-hello".to_owned(), "你好 {name} ({ $count })".to_owned());
        let mut locales = BTreeMap::new();
        locales.insert("en-US".to_owned(), ts_en);
        locales.insert("zh-CN".to_owned(), ts_zh);
        let ts_catalog = PluginCatalog::from_maps("en-US", locales).expect("valid map catalog");

        let rs_catalog = PluginCatalog::new(SupportedLocale::EnUs, "rs-title = Rust Title\n")
            .with_locale(SupportedLocale::ZhCn, "rs-title = Rust 标题\n");

        super::register_plugin("test-ts-global", ts_catalog);
        super::register_plugin("test-rs-global", rs_catalog);
        assert!(super::has_plugin("test-ts-global"));
        assert!(super::has_plugin("test-rs-global"));

        let mut i18n = I18n::new(SupportedLocale::EnUs);
        assert_eq!(
            i18n.tr_key(
                "ts-hello",
                &[
                    ("name", UiValue::Text("Morino".into())),
                    ("count", UiValue::Integer(3)),
                ],
            ),
            "Hi Morino (3)"
        );
        assert_eq!(i18n.tr_key("test-rs-global:rs-title", &[]), "Rust Title");

        i18n.set_locale(SupportedLocale::ZhCn);
        assert_eq!(
            i18n.tr_key(
                "test-ts-global:ts-hello",
                &[
                    ("name", UiValue::Text("Morino".into())),
                    ("count", UiValue::Integer(3)),
                ],
            ),
            "你好 Morino (3)"
        );
        assert_eq!(i18n.tr_key("rs-title", &[]), "Rust 标题");

        super::unregister_plugin("test-ts-global");
        super::unregister_plugin("test-rs-global");
        assert!(!super::has_plugin("test-ts-global"));
        assert!(!super::has_plugin("test-rs-global"));
    }

    #[test]
    fn validate_plugin_ftl_accepts_matching_and_rejects_mismatch() {
        assert!(
            super::validate_plugin_ftl("demo", &["a", "b"], "a = A\nb = B\n", "a = 甲\nb = 乙\n",)
                .is_ok()
        );
        assert!(
            super::validate_plugin_ftl("demo", &["a", "b"], "a = A\n", "a = 甲\nb = 乙\n").is_err()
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
