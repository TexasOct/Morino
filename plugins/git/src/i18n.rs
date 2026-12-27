//! Plugin-owned localization catalog for `git`.

use std::sync::Once;

use morino_domain::settings::locale::SupportedLocale;
use morino_plugin_sdk::i18n::PluginCatalog;

morino_plugin_sdk::i18n::plugin_messages! {
    plugin = "git";
    register = register;
    pub enum GitMessage {
        GitDrawerTitle,
    }
}

/// Registers `git`'s Fluent bundles once into the shared `morino-i18n` registry.
pub fn register() {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        morino_plugin_sdk::i18n::register_plugin(
            "git",
            PluginCatalog::new(SupportedLocale::EnUs, include_str!("../locales/en-US.ftl"))
                .with_locale(SupportedLocale::ZhCn, include_str!("../locales/zh-CN.ftl")),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_catalog_matches_message_enum() {
        register();
        let keys: Vec<&str> = GitMessage::ALL.iter().map(|m| m.key()).collect();
        morino_plugin_sdk::i18n::validate_plugin_ftl(
            "git",
            &keys,
            include_str!("../locales/en-US.ftl"),
            include_str!("../locales/zh-CN.ftl"),
        )
        .unwrap_or_else(|errors| panic!("{errors:#?}"));
    }
}
