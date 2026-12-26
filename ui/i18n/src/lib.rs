//! GPUI-free application localization. Create one instance per window's resolved locale.
use std::time::{Duration, SystemTime};
pub mod catalog;
pub mod diagnostics;
pub mod format;
pub mod message;
pub mod plugin;

#[cfg(test)]
#[path = "../tests/support/test_support.rs"]
mod test_support;

use catalog::Catalog;
use message::{MessageId, UiText, UiValue};
use morino_domain::settings::locale::SupportedLocale;
pub use plugin::PluginCatalog;

pub struct I18n {
    locale: SupportedLocale,
    catalog: Catalog,
}

impl I18n {
    pub fn new(locale: SupportedLocale) -> Self {
        Self {
            locale,
            catalog: Catalog::new(),
        }
    }

    pub fn locale(&self) -> SupportedLocale {
        self.locale
    }

    /// Change the active language without reconstructing application or runtime state.
    pub fn set_locale(&mut self, locale: SupportedLocale) {
        self.locale = locale;
    }

    pub fn tr(&mut self, id: MessageId, args: &[(&'static str, UiValue)]) -> String {
        self.catalog.tr(self.locale, id, args)
    }

    /// Registers an isolated plugin localization catalog (must define at least one language).
    pub fn register_plugin_catalog(&mut self, plugin_id: &'static str, catalog: PluginCatalog) {
        self.catalog.register_plugin_catalog(plugin_id, catalog);
    }

    /// Formats a message key from a registered plugin catalog for the active locale.
    pub fn tr_plugin(&mut self, plugin_id: &str, key: &str, args: &[(&str, UiValue)]) -> String {
        self.catalog.tr_plugin(self.locale, plugin_id, key, args)
    }

    pub fn render(&mut self, text: &UiText) -> String {
        self.catalog.render(self.locale, text)
    }

    pub fn diagnostics(&self) -> &[diagnostics::Diagnostic] {
        self.catalog.diagnostics()
    }

    pub fn relative_time(
        &mut self,
        instant: SystemTime,
        now: SystemTime,
        zone: &impl format::TimeZoneSource,
    ) -> String {
        format::format_relative(&mut self.catalog, self.locale, instant, now, zone)
    }

    pub fn absolute_time(
        &mut self,
        instant: SystemTime,
        zone: &impl format::TimeZoneSource,
    ) -> String {
        format::format_absolute(&mut self.catalog, self.locale, instant, zone)
    }

    pub fn byte_size(&mut self, bytes: u64) -> String {
        format::format_bytes(&mut self.catalog, self.locale, bytes)
    }

    pub fn queued_count(&mut self, count: u64) -> String {
        format::format_count(&mut self.catalog, self.locale, count)
    }

    pub fn countdown(&mut self, remaining: Duration) -> String {
        format::format_countdown(&mut self.catalog, self.locale, remaining)
    }
}
