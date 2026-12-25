//! Self-contained hybrid JS + Rust plugin descriptor for the Settings feature.

use std::{cell::RefCell, collections::HashMap};

use morino_plugin_sdk::MorinoRustPlugin;

/// Per-panel lifecycle transition counters.
#[derive(Default)]
struct LifecycleStats {
    /// Number of `shown` transitions recorded.
    shown: u64,
    /// Number of `hidden` transitions recorded.
    hidden: u64,
    /// Number of `disposed` transitions recorded.
    disposed: u64,
}

impl LifecycleStats {
    /// Records one lifecycle transition event.
    fn record(&mut self, event: &str) {
        match event {
            "shown" => self.shown = self.shown.saturating_add(1),
            "hidden" => self.hidden = self.hidden.saturating_add(1),
            "disposed" => self.disposed = self.disposed.saturating_add(1),
            _ => {}
        }
    }
}

/// Encodes `value` as a JSON string literal without external serializer dependencies.
fn json_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Hybrid plugin descriptor for the Settings feature crate.
struct SettingsHybridPlugin {
    /// Lifecycle counters keyed by panel resource id.
    lifecycle: RefCell<HashMap<String, LifecycleStats>>,
}

impl SettingsHybridPlugin {
    /// Creates a Settings hybrid plugin backend with empty lifecycle counters.
    fn new() -> Self {
        Self {
            lifecycle: RefCell::new(HashMap::new()),
        }
    }
}

impl MorinoRustPlugin for SettingsHybridPlugin {
    fn id(&self) -> &'static str {
        "settings"
    }

    fn name(&self) -> String {
        "Settings".to_owned()
    }

    fn capabilities(&self) -> Vec<String> {
        vec!["preferences-store".to_owned(), "i18n-catalog".to_owned()]
    }

    fn invoke(
        &self,
        action: &str,
        workspace_key: Option<&str>,
        _payload_json: &str,
    ) -> Result<String, String> {
        match action {
            "status" | "ping" | "capabilities" => {
                let stats = self.lifecycle.borrow();
                let total_shown: u64 = stats.values().map(|s| s.shown).sum();
                let total_hidden: u64 = stats.values().map(|s| s.hidden).sum();
                let total_disposed: u64 = stats.values().map(|s| s.disposed).sum();
                let instances = stats.len();
                let workspace_json = match workspace_key {
                    Some(key) => json_quote(key),
                    None => "null".to_owned(),
                };
                Ok(format!(
                    "{{\"lifecycle\":{{\"disposed\":{total_disposed},\"hidden\":{total_hidden},\"instances\":{instances},\"shown\":{total_shown}}},\"pluginId\":\"settings\",\"rustRequirements\":[\"preferences-store\",\"i18n-catalog\"],\"workspaceKey\":{workspace_json}}}"
                ))
            }
            other => Err(format!(
                "plugin '{}' does not handle action '{other}'",
                self.id()
            )),
        }
    }

    fn on_lifecycle(&self, resource_id: &str, event: &str) {
        self.lifecycle
            .borrow_mut()
            .entry(resource_id.to_owned())
            .or_default()
            .record(event);
    }
}

/// Constructs the Settings crate's Rust plugin backend for host registration.
pub fn rust_plugin() -> Box<dyn MorinoRustPlugin> {
    Box::new(SettingsHybridPlugin::new())
}
