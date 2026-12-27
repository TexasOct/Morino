//! Localization capability exported by the Morino Plugin SDK for Rust and TSX plugins.
//!
//! Rust plugins register and query their own Fluent catalogs through these
//! re-exports instead of depending directly on the internal `morino-i18n` crate.
//! TSX plugins access the exact same shared registry through the `PluginI18n`
//! native module exported on `morino-plugin-sdk/native`.

use std::{cell::RefCell, collections::BTreeMap};

use morino_domain::settings::locale::SupportedLocale;
use nsh_core::prelude::*;

pub use morino_i18n::{
    I18n, PluginCatalog, diagnostics, format, has_plugin, message, plugin, plugin_messages,
    register_plugin, unregister_plugin, validate_plugin_ftl,
};

thread_local! {
    static TSX_CATALOG: RefCell<I18n> = RefCell::new(I18n::new(SupportedLocale::default()));
}

fn parse_locale_tag(tag: &str) -> SupportedLocale {
    SupportedLocale::from_candidate(tag).unwrap_or_default()
}

fn parse_args_json(args_json: &str) -> Vec<(String, message::UiValue)> {
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(args_json)
    else {
        return Vec::new();
    };
    map.into_iter()
        .map(|(name, value)| {
            let ui = match value {
                serde_json::Value::String(text) => message::UiValue::Text(text),
                serde_json::Value::Number(num) => {
                    if let Some(i) = num.as_i64() {
                        message::UiValue::Integer(i)
                    } else if let Some(u) = num.as_u64() {
                        message::UiValue::Unsigned(u)
                    } else {
                        message::UiValue::Decimal(num.as_f64().unwrap_or(0.0))
                    }
                }
                other => message::UiValue::Text(other.to_string()),
            };
            (name, ui)
        })
        .collect()
}

/// Plugin-scoped localization registry bridge exported on `morino-plugin-sdk/native`.
#[module]
pub struct PluginI18n;

#[module]
impl PluginI18n {
    /// Registers a plugin's key-value locale maps into the shared `morino-i18n` registry.
    pub fn register_plugin(
        plugin_id: String,
        default_locale: String,
        locales_json: String,
    ) -> bool {
        let Ok(locales) =
            serde_json::from_str::<BTreeMap<String, BTreeMap<String, String>>>(&locales_json)
        else {
            return false;
        };
        let Ok(catalog) = PluginCatalog::from_maps(default_locale, locales) else {
            return false;
        };
        register_plugin(plugin_id, catalog);
        true
    }

    /// Registers a plugin's Fluent `.ftl` locale bundles into the shared `morino-i18n` registry.
    pub fn register_plugin_ftl(
        plugin_id: String,
        default_locale: String,
        locales_ftl_json: String,
    ) -> bool {
        let Ok(locales) = serde_json::from_str::<BTreeMap<String, String>>(&locales_ftl_json)
        else {
            return false;
        };
        let Ok(catalog) = PluginCatalog::from_ftl_maps(default_locale, locales) else {
            return false;
        };
        register_plugin(plugin_id, catalog);
        true
    }

    /// Removes a plugin's catalog from the shared `morino-i18n` registry.
    pub fn unregister_plugin(plugin_id: String) {
        unregister_plugin(&plugin_id);
    }

    /// Returns whether a plugin catalog is currently registered.
    pub fn has_plugin(plugin_id: String) -> bool {
        has_plugin(&plugin_id)
    }

    /// Translates a key inside one registered plugin catalog for the given locale tag.
    pub fn tr_plugin(locale: String, plugin_id: String, key: String) -> String {
        let resolved = parse_locale_tag(&locale);
        TSX_CATALOG.with(|catalog| {
            let mut i18n = catalog.borrow_mut();
            i18n.set_locale(resolved);
            i18n.tr_plugin(&plugin_id, &key, &[])
        })
    }

    /// Translates a key inside one registered plugin catalog with JSON-encoded arguments.
    pub fn tr_plugin_args(
        locale: String,
        plugin_id: String,
        key: String,
        args_json: String,
    ) -> String {
        let resolved = parse_locale_tag(&locale);
        let owned = parse_args_json(&args_json);
        let args: Vec<(&str, message::UiValue)> =
            owned.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        TSX_CATALOG.with(|catalog| {
            let mut i18n = catalog.borrow_mut();
            i18n.set_locale(resolved);
            i18n.tr_plugin(&plugin_id, &key, &args)
        })
    }
}

pub(crate) fn register(registry: &mut nsh_core::element::Registry) {
    registry.module::<PluginI18n>();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_plugin_i18n_shares_registry_with_rust() {
        let ts_locales =
            r#"{"en-US":{"greeting":"Hello {name}"},"zh-CN":{"greeting":"你好 {name}"}}"#;
        assert!(PluginI18n::register_plugin(
            "sdk-test-ts".to_owned(),
            "en-US".to_owned(),
            ts_locales.to_owned(),
        ));
        assert!(PluginI18n::has_plugin("sdk-test-ts".to_owned()));
        assert_eq!(
            PluginI18n::tr_plugin_args(
                "en-US".to_owned(),
                "sdk-test-ts".to_owned(),
                "greeting".to_owned(),
                r#"{"name":"Morino"}"#.to_owned(),
            ),
            "Hello Morino"
        );
        assert_eq!(
            PluginI18n::tr_plugin_args(
                "zh-CN".to_owned(),
                "sdk-test-ts".to_owned(),
                "greeting".to_owned(),
                r#"{"name":"Morino"}"#.to_owned(),
            ),
            "你好 Morino"
        );

        let rs_ftl = r#"{"en-US":"title = Rust Plugin\n","zh-CN":"title = Rust 插件\n"}"#;
        assert!(PluginI18n::register_plugin_ftl(
            "sdk-test-rs".to_owned(),
            "en-US".to_owned(),
            rs_ftl.to_owned(),
        ));
        let mut rust_i18n = I18n::new(SupportedLocale::ZhCn);
        assert_eq!(
            rust_i18n.tr_plugin("sdk-test-rs", "title", &[]),
            "Rust 插件"
        );
        assert_eq!(
            PluginI18n::tr_plugin(
                "en-US".to_owned(),
                "sdk-test-rs".to_owned(),
                "title".to_owned()
            ),
            "Rust Plugin"
        );

        PluginI18n::unregister_plugin("sdk-test-ts".to_owned());
        PluginI18n::unregister_plugin("sdk-test-rs".to_owned());
        assert!(!PluginI18n::has_plugin("sdk-test-ts".to_owned()));
        assert!(!PluginI18n::has_plugin("sdk-test-rs".to_owned()));
    }
}
