//! Self-contained hybrid JS + Rust plugin descriptor for the Terminal feature.
//!
//! PTY custody, terminal observation and the retained native terminal grid
//! belong to the shared Rust `ClientCore`/`SurfaceCore`. The TSX host mounts
//! each projected terminal panel through `CorePanelHost`.

use std::{cell::RefCell, collections::HashMap};

use morino_plugin_sdk::{CloseCheckResult, MorinoRustPlugin, RustPanelDescriptor};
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

/// Hybrid plugin descriptor for the Terminal feature crate.
struct TerminalHybridPlugin {
    /// Lifecycle counters keyed by panel resource id.
    lifecycle: RefCell<HashMap<String, LifecycleStats>>,
}

impl TerminalHybridPlugin {
    /// Creates a Terminal hybrid plugin backend with empty lifecycle counters.
    fn new() -> Self {
        Self {
            lifecycle: RefCell::new(HashMap::new()),
        }
    }
}

impl MorinoRustPlugin for TerminalHybridPlugin {
    fn id(&self) -> &'static str {
        "terminal"
    }

    fn name(&self) -> String {
        "Terminal".to_owned()
    }

    fn capabilities(&self) -> Vec<String> {
        vec![
            "daemon-worker".to_owned(),
            "pty-stream".to_owned(),
            "native-terminal-grid".to_owned(),
        ]
    }

    fn panels(&self) -> Vec<RustPanelDescriptor> {
        vec![RustPanelDescriptor {
            kind: "terminal".to_owned(),
            title: "Terminal".to_owned(),
            icon: "terminal".to_owned(),
            slot: "tiling".to_owned(),
            mount_mode: "retained".to_owned(),
            primary_candidate: false,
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
                    "rustRequirements": self.capabilities(),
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

    fn check_close(&self, _resource_id: &str) -> CloseCheckResult {
        CloseCheckResult {
            kind: "confirm".to_owned(),
            prompt: Some(
                "Close this Terminal panel? Its Rust-owned process/session state will be stopped."
                    .to_owned(),
            ),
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

/// Constructs the Terminal crate's Rust plugin backend for host registration.
pub fn rust_plugin() -> Box<dyn MorinoRustPlugin> {
    Box::new(TerminalHybridPlugin::new())
}
