//! Pure-Rust plugin experiment: registered from the client's Rust entry with no TSX file.
//!
//! The TSX framework mirrors this Rust-registered plugin through
//! `MorinoPlugins.listBackends()` and auto-mounts the declared panel and command
//! using the generic Rust plugin host.

use morino_plugin_sdk::{MorinoRustPlugin, RustCommandDescriptor, RustPanelDescriptor};

struct RustDemoPlugin;

impl MorinoRustPlugin for RustDemoPlugin {
    fn id(&self) -> &'static str {
        "rust-demo"
    }

    fn name(&self) -> String {
        "Rust Demo Plugin".to_owned()
    }

    fn pure_rust(&self) -> bool {
        true
    }

    fn capabilities(&self) -> Vec<String> {
        vec!["rust-only-plugin".to_owned(), "status-command".to_owned()]
    }

    fn panels(&self) -> Vec<RustPanelDescriptor> {
        vec![RustPanelDescriptor {
            kind: "rust-demo".to_owned(),
            title: "Rust Demo".to_owned(),
            icon: "terminal".to_owned(),
            slot: "tiling".to_owned(),
            mount_mode: "inline".to_owned(),
            primary_candidate: false,
            singleton: true,
            requires_backend: true,
            occludes_native: false,
            header_divider: "hairline".to_owned(),
            persisted: true,
        }]
    }

    fn commands(&self) -> Vec<RustCommandDescriptor> {
        vec![RustCommandDescriptor {
            id: "rust-demo-ping".to_owned(),
            title: "Rust Demo: Ping".to_owned(),
            shortcut: None,
        }]
    }

    fn invoke(
        &self,
        action: &str,
        workspace_key: Option<&str>,
        _payload_json: &str,
    ) -> Result<String, String> {
        match action {
            "status" | "ping" | "command:rust-demo-ping" => {
                let workspace = workspace_key.unwrap_or("none");
                Ok(format!(
                    "{{\"pluginId\":\"rust-demo\",\"action\":\"{}\"}}",
                    action.replace('"', "")
                )
                .replace(
                    "}",
                    &format!(",\"workspace\":\"{}\"}}", workspace.replace('"', "")),
                ))
            }
            other => Err(format!("rust-demo does not handle '{other}'")),
        }
    }
}

/// Constructs the pure-Rust demo plugin backend for host registration.
pub fn rust_plugin() -> Box<dyn MorinoRustPlugin> {
    Box::new(RustDemoPlugin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_rust_plugin_declares_its_manifest_from_the_rust_entry() {
        let plugin = rust_plugin();
        assert_eq!(plugin.id(), "rust-demo");
        assert!(plugin.pure_rust());
        assert!(
            plugin
                .panels()
                .iter()
                .any(|panel| panel.kind == "rust-demo")
        );
        assert!(
            plugin
                .commands()
                .iter()
                .any(|command| command.id == "rust-demo-ping")
        );
    }
}
