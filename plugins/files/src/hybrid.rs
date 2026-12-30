//! Rust backend for the Files hybrid plugin registered from TSX.
//!
//! Business state, directory/editor actors and native views belong to the
//! shared Rust `ClientCore`/`SurfaceCore`. The TSX host mounts both the
//! retained file editor panel and the Files drawer through `CorePanelHost`.
//! The UI manifest itself lives in `plugins/files/views/index.tsx`.

use std::{cell::RefCell, collections::HashMap};

use morino_plugin_sdk::MorinoRustPlugin;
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

/// Hybrid plugin descriptor for the Files feature crate.
struct FilesHybridPlugin {
    /// Lifecycle counters keyed by panel resource id.
    lifecycle: RefCell<HashMap<String, LifecycleStats>>,
}

impl FilesHybridPlugin {
    /// Creates a Files hybrid plugin backend with empty lifecycle counters.
    fn new() -> Self {
        crate::i18n::register();
        Self {
            lifecycle: RefCell::new(HashMap::new()),
        }
    }
}

impl MorinoRustPlugin for FilesHybridPlugin {
    fn id(&self) -> &'static str {
        "files"
    }

    fn name(&self) -> String {
        "Files".to_owned()
    }

    fn capabilities(&self) -> Vec<String> {
        vec![
            "daemon-worker".to_owned(),
            "tree-sitter-syntax".to_owned(),
            "file-draft-store".to_owned(),
        ]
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

    fn on_lifecycle(&self, resource_id: &str, event: &str) {
        self.lifecycle
            .borrow_mut()
            .entry(resource_id.to_owned())
            .or_default()
            .record(event);
    }
}

/// Constructs the Files crate's Rust plugin backend for host registration.
pub fn rust_plugin() -> Box<dyn MorinoRustPlugin> {
    Box::new(FilesHybridPlugin::new())
}
