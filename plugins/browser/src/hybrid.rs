//! Self-contained hybrid JS + Rust plugin backend for the Browser feature.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
};

use morino_domain::workspace::BrowserUrl;
use morino_plugin_sdk::MorinoRustPlugin;
use nsh_core::{element::Registry, prelude::*};
use serde_json::{Value, json};

/// Per-tab navigation state owned by Rust for the Browser hybrid plugin.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct BrowserNavigationState {
    /// Stable panel instance identifier.
    pub resource_id: String,
    /// Validated HTTP(S) URL.
    pub url: String,
    /// Last reported page title.
    pub title: String,
    /// Whether the embedded Chromium/CEF framework is available in this host bundle.
    pub cef_available: bool,
}

thread_local! {
    static TAB_STATES: RefCell<BTreeMap<String, BrowserNavigationState>> =
        const { RefCell::new(BTreeMap::new()) };
}

/// Checks whether the packaged macOS Chromium/CEF framework and helper are present.
pub fn cef_bundle_present() -> bool {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let Some(contents) = exe.parent().and_then(|dir| dir.parent()) else {
            return false;
        };
        let frameworks = contents.join("Frameworks");
        frameworks
            .join("Chromium Embedded Framework.framework/Chromium Embedded Framework")
            .is_file()
            && frameworks
                .join("morino Helper.app/Contents/MacOS/morino Helper")
                .is_file()
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        false
    }
}

/// Typed browser URL-validation and navigation state backend paired with the TSX Browser plugin UI.
#[module]
pub struct BrowserBackend;

#[module]
impl BrowserBackend {
    /// Normalizes and validates a raw URL string using Morino's domain `BrowserUrl` rules.
    pub fn normalize_url(raw_url: String) -> Result<String, String> {
        let trimmed = raw_url.trim();
        if trimmed.is_empty() {
            return Err("URL must not be empty".to_owned());
        }
        let candidate = if trimmed.contains("://") {
            trimmed.to_owned()
        } else {
            format!("https://{trimmed}")
        };
        BrowserUrl::parse(&candidate)
            .map(|parsed| parsed.as_str().to_owned())
            .ok_or_else(|| {
                "Only valid HTTP(S) URLs without embedded credentials are allowed".to_owned()
            })
    }

    /// Validates `raw_url` and records it as the active destination for `resource_id`.
    pub fn navigate(
        resource_id: String,
        raw_url: String,
    ) -> Result<BrowserNavigationState, String> {
        let url = Self::normalize_url(raw_url)?;
        let cef_available = cef_bundle_present();
        let next = TAB_STATES.with(|map| {
            let mut map = map.borrow_mut();
            let title = map
                .get(&resource_id)
                .map(|prev| prev.title.clone())
                .unwrap_or_default();
            let state = BrowserNavigationState {
                resource_id: resource_id.clone(),
                url,
                title,
                cef_available,
            };
            map.insert(resource_id, state.clone());
            state
        });
        Ok(next)
    }

    /// Returns the last Rust-validated navigation state for `resource_id`, if any.
    pub fn state(resource_id: String) -> Option<BrowserNavigationState> {
        TAB_STATES.with(|map| map.borrow().get(&resource_id).cloned())
    }

    /// Drops Rust-owned navigation state for a closed browser panel instance.
    pub fn close_instance(resource_id: String) {
        TAB_STATES.with(|map| {
            map.borrow_mut().remove(&resource_id);
        });
    }
}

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

/// Hybrid plugin descriptor for the Browser feature crate.
struct BrowserHybridPlugin {
    /// Lifecycle counters keyed by panel resource id.
    lifecycle: RefCell<HashMap<String, LifecycleStats>>,
    /// Last normalized destination URL keyed by panel resource id.
    browser_urls: RefCell<BTreeMap<String, String>>,
}

impl BrowserHybridPlugin {
    /// Creates a Browser hybrid plugin backend with empty lifecycle and URL state.
    fn new() -> Self {
        Self {
            lifecycle: RefCell::new(HashMap::new()),
            browser_urls: RefCell::new(BTreeMap::new()),
        }
    }
}

impl MorinoRustPlugin for BrowserHybridPlugin {
    fn id(&self) -> &'static str {
        "browser"
    }

    fn capabilities(&self) -> Vec<String> {
        vec!["cef-native-view".to_owned(), "browser-links-rpc".to_owned()]
    }

    fn register_native_modules(&self, registry: &mut Registry) {
        registry.module::<BrowserBackend>();
    }

    fn invoke(
        &self,
        action: &str,
        workspace_key: Option<&str>,
        payload_json: &str,
    ) -> Result<String, String> {
        let payload: Value = serde_json::from_str(payload_json).unwrap_or_else(|_| json!({}));
        match action {
            "status" | "ping" | "capabilities" => {
                let stats = self.lifecycle.borrow();
                let total_shown: u64 = stats.values().map(|s| s.shown).sum();
                let total_hidden: u64 = stats.values().map(|s| s.hidden).sum();
                let total_disposed: u64 = stats.values().map(|s| s.disposed).sum();
                let urls = self.browser_urls.borrow().clone();
                let value = json!({
                    "pluginId": self.id(),
                    "rustRequirements": self.capabilities(),
                    "workspaceKey": workspace_key,
                    "lifecycle": {
                        "shown": total_shown,
                        "hidden": total_hidden,
                        "disposed": total_disposed,
                        "instances": stats.len(),
                    },
                    "urls": urls,
                });
                Ok(value.to_string())
            }
            "navigate" => {
                let resource_id = payload
                    .get("resourceId")
                    .and_then(|value| value.as_str())
                    .unwrap_or("default")
                    .to_owned();
                let raw_url = payload
                    .get("url")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
                    .trim();
                if raw_url.is_empty() {
                    return Err("URL must not be empty".to_owned());
                }
                let normalized = if raw_url.contains("://") {
                    raw_url.to_owned()
                } else {
                    format!("https://{raw_url}")
                };
                self.browser_urls
                    .borrow_mut()
                    .insert(resource_id.clone(), normalized.clone());
                Ok(json!({
                    "resourceId": resource_id,
                    "url": normalized,
                })
                .to_string())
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

/// Constructs the Browser crate's Rust plugin backend for host registration.
pub fn rust_plugin() -> Box<dyn MorinoRustPlugin> {
    Box::new(BrowserHybridPlugin::new())
}
