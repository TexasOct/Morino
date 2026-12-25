//! Self-contained hybrid JS + Rust plugin descriptor for the Git feature.
//!
//! Business state, repository observation and diff/topology views belong to
//! the shared Rust `ClientCore`/`SurfaceCore`. The TSX host mounts both the
//! Git tiling panel and the Git drawer through `CorePanelHost`.

use std::{cell::RefCell, collections::HashMap};

use morino_plugin_sdk::{MorinoRustPlugin, RustPanelDescriptor};
use serde_json::json;

/// Per-resource lifecycle counters reported through plugin status actions.
#[derive(Default)]
struct LifecycleStats {
    /// Number of times the resource transitioned to shown.
    shown: u64,
    /// Number of times the resource transitioned to hidden.
    hidden: u64,
    /// Number of times the resource transitioned to disposed.
    disposed: u64,
}

impl LifecycleStats {
    /// Records one lifecycle event on the counters.
    fn record(&mut self, event: &str) {
        match event {
            "shown" => self.shown = self.shown.saturating_add(1),
            "hidden" => self.hidden = self.hidden.saturating_add(1),
            "disposed" => self.disposed = self.disposed.saturating_add(1),
            _ => {}
        }
    }
}

/// Git feature hybrid plugin descriptor installed by the client host.
pub struct GitHybridPlugin {
    lifecycle: RefCell<HashMap<String, LifecycleStats>>,
}

impl Default for GitHybridPlugin {
    fn default() -> Self {
        Self {
            lifecycle: RefCell::new(HashMap::new()),
        }
    }
}

impl GitHybridPlugin {
    /// Creates a Git hybrid plugin with empty lifecycle counters.
    pub fn new() -> Self {
        Self::default()
    }
}

impl MorinoRustPlugin for GitHybridPlugin {
    fn id(&self) -> &'static str {
        "git"
    }

    fn name(&self) -> String {
        "Git".to_owned()
    }

    fn capabilities(&self) -> Vec<String> {
        vec![
            "daemon-worker".to_owned(),
            "git-diff-engine".to_owned(),
            "topology-canvas".to_owned(),
        ]
    }

    fn panels(&self) -> Vec<RustPanelDescriptor> {
        vec![
            RustPanelDescriptor {
                kind: crate::surface::GIT_KIND.to_owned(),
                title: "Git".to_owned(),
                icon: "git-branch".to_owned(),
                slot: "tiling".to_owned(),
                mount_mode: "inline".to_owned(),
                primary_candidate: false,
                singleton: false,
                requires_backend: true,
                occludes_native: false,
                header_divider: "hairline".to_owned(),
                persisted: true,
            },
            RustPanelDescriptor {
                kind: crate::surface::GIT_DRAWER_KIND.to_owned(),
                title: "Git".to_owned(),
                icon: "git-branch".to_owned(),
                slot: "rightDrawer".to_owned(),
                mount_mode: "inline".to_owned(),
                primary_candidate: false,
                singleton: true,
                requires_backend: true,
                occludes_native: false,
                header_divider: "none".to_owned(),
                persisted: false,
            },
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

/// Constructs the Git crate's Rust plugin backend for host registration.
pub fn rust_plugin() -> Box<dyn MorinoRustPlugin> {
    Box::new(GitHybridPlugin::new())
}
