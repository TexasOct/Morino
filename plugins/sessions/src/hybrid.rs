//! Self-contained hybrid JS + Rust plugin backend for the Sessions feature.

use std::{cell::RefCell, collections::HashMap};

use morino_plugin_sdk::{MorinoRustPlugin, RustPanelDescriptor};
use serde_json::json;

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

/// Hybrid plugin descriptor for the Sessions feature crate.
struct SessionsHybridPlugin {
    /// Lifecycle counters keyed by panel resource id.
    lifecycle: RefCell<HashMap<String, LifecycleStats>>,
}

impl SessionsHybridPlugin {
    /// Creates a Sessions hybrid plugin backend with empty lifecycle counters.
    fn new() -> Self {
        Self {
            lifecycle: RefCell::new(HashMap::new()),
        }
    }
}

impl MorinoRustPlugin for SessionsHybridPlugin {
    fn id(&self) -> &'static str {
        "sessions"
    }

    fn name(&self) -> String {
        "Sessions".to_owned()
    }

    fn capabilities(&self) -> Vec<String> {
        vec![
            "daemon-worker".to_owned(),
            "composer-ime".to_owned(),
            "transcript-projection".to_owned(),
        ]
    }

    fn panels(&self) -> Vec<RustPanelDescriptor> {
        vec![RustPanelDescriptor {
            kind: crate::panel_kind::SESSION_KIND.to_owned(),
            title: "Session".to_owned(),
            icon: "message".to_owned(),
            slot: "tiling".to_owned(),
            mount_mode: "retained".to_owned(),
            primary_candidate: true,
            singleton: false,
            requires_backend: true,
            occludes_native: false,
            header_divider: "none".to_owned(),
            persisted: true,
        }]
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
                let value = json!({
                    "pluginId": self.id(),
                    "capabilities": self.capabilities(),
                    "workspaceKey": workspace_key,
                    "lifecycle": {
                        "shown": total_shown,
                        "hidden": total_hidden,
                        "disposed": total_disposed,
                        "instances": stats.len(),
                    }
                });
                Ok(value.to_string())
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

/// Constructs the Sessions crate's Rust plugin backend for host registration.
pub fn rust_plugin() -> Box<dyn MorinoRustPlugin> {
    Box::new(SessionsHybridPlugin::new())
}
