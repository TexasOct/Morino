//! Self-contained hybrid JS + Rust plugin backend for the Browser feature.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashSet},
};

use morino_domain::workspace::BrowserUrl;
use morino_plugin_sdk::{MorinoRustPlugin, NativeComponentRegistrar};
use nsh_core::prelude::*;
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
    /// Whether the platform native WebView backend is available on this host.
    pub webview_available: bool,
    /// Active engine identifier (e.g. `macos-wkwebview`, `windows-webview2`, `unsupported`).
    pub engine: String,
}

thread_local! {
    static TAB_STATES: RefCell<BTreeMap<String, BrowserNavigationState>> =
        const { RefCell::new(BTreeMap::new()) };
}

/// Checks whether the platform native WebView engine is available on this host.
pub fn webview_available() -> bool {
    crate::engine::available()
}

/// Typed browser URL-validation and navigation state backend paired with the TSX Browser plugin UI.
#[module]
pub struct BrowserBackend;

fn default_scheme_for_schemeless(trimmed: &str) -> &'static str {
    let authority = trimmed.split(['/', '?', '#']).next().unwrap_or_default();
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    if crate::engine::policy::is_loopback_dev_host(host) {
        "http"
    } else {
        "https"
    }
}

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
            format!("{}://{trimmed}", default_scheme_for_schemeless(trimmed))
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
        let webview_available = webview_available();
        let engine = crate::engine::engine_kind().as_str().to_owned();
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
                webview_available,
                engine,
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

/// Aggregate lifecycle transition counters with live instance tracking.
#[derive(Default)]
struct LifecycleStats {
    /// Total `shown` transitions recorded.
    shown: u64,
    /// Total `hidden` transitions recorded.
    hidden: u64,
    /// Total `disposed` transitions recorded.
    disposed: u64,
    /// Currently non-disposed panel resource ids.
    active_instances: HashSet<String>,
}

impl LifecycleStats {
    /// Records one lifecycle transition event; returns `true` when disposed.
    fn record(&mut self, resource_id: &str, event: &str) -> bool {
        match event {
            "shown" => {
                self.shown = self.shown.saturating_add(1);
                self.active_instances.insert(resource_id.to_owned());
                false
            }
            "hidden" => {
                self.hidden = self.hidden.saturating_add(1);
                self.active_instances.insert(resource_id.to_owned());
                false
            }
            "disposed" => {
                self.disposed = self.disposed.saturating_add(1);
                self.active_instances.remove(resource_id);
                true
            }
            _ => false,
        }
    }
}

/// Hybrid plugin descriptor for the Browser feature crate.
struct BrowserHybridPlugin {
    /// Aggregate lifecycle counters and active instance set.
    lifecycle: RefCell<LifecycleStats>,
    /// Last normalized destination URL keyed by panel resource id.
    browser_urls: RefCell<BTreeMap<String, String>>,
}

impl BrowserHybridPlugin {
    /// Creates a Browser hybrid plugin backend with empty lifecycle and URL state.
    fn new() -> Self {
        crate::i18n::register();
        Self {
            lifecycle: RefCell::new(LifecycleStats::default()),
            browser_urls: RefCell::new(BTreeMap::new()),
        }
    }
}

impl MorinoRustPlugin for BrowserHybridPlugin {
    fn id(&self) -> &'static str {
        "browser"
    }

    fn capabilities(&self) -> Vec<String> {
        vec![
            "webview-native-view".to_owned(),
            "browser-links-rpc".to_owned(),
        ]
    }

    fn register_native_components(&self, registrar: &mut NativeComponentRegistrar<'_>) {
        crate::engine::register_native_views(registrar);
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
                let urls = self.browser_urls.borrow().clone();
                let value = json!({
                    "pluginId": self.id(),
                    "rustRequirements": self.capabilities(),
                    "workspaceKey": workspace_key,
                    "lifecycle": {
                        "shown": stats.shown,
                        "hidden": stats.hidden,
                        "disposed": stats.disposed,
                        "instances": stats.active_instances.len(),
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
                    format!("{}://{raw_url}", default_scheme_for_schemeless(raw_url))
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
        let disposed = self.lifecycle.borrow_mut().record(resource_id, event);
        if disposed {
            self.browser_urls.borrow_mut().remove(resource_id);
        }
    }
}

/// Constructs the Browser crate's Rust plugin backend for host registration.
pub fn rust_plugin() -> Box<dyn MorinoRustPlugin> {
    Box::new(BrowserHybridPlugin::new())
}

#[cfg(test)]
mod tests {
    use super::BrowserBackend;

    #[test]
    fn normalize_url_defaults_loopback_to_http_and_remote_to_https() {
        assert!(BrowserBackend::normalize_url("   ".into()).is_err());
        assert_eq!(
            BrowserBackend::normalize_url("localhost:3000".into()).unwrap(),
            "http://localhost:3000/"
        );
        assert_eq!(
            BrowserBackend::normalize_url("127.0.0.1:5173/app".into()).unwrap(),
            "http://127.0.0.1:5173/app"
        );
        assert_eq!(
            BrowserBackend::normalize_url("[::1]:8080".into()).unwrap(),
            "http://[::1]:8080/"
        );
        assert_eq!(
            BrowserBackend::normalize_url("app.localhost:4000".into()).unwrap(),
            "http://app.localhost:4000/"
        );
        assert_eq!(
            BrowserBackend::normalize_url("example.com".into()).unwrap(),
            "https://example.com/"
        );
        assert_eq!(
            BrowserBackend::normalize_url("http://example.com/path".into()).unwrap(),
            "http://example.com/path"
        );
        assert_eq!(
            BrowserBackend::normalize_url("https://localhost:8443".into()).unwrap(),
            "https://localhost:8443/"
        );
        assert!(BrowserBackend::normalize_url("file:///etc/passwd".into()).is_err());
        assert!(BrowserBackend::normalize_url("javascript:alert(1)".into()).is_err());
        assert!(BrowserBackend::normalize_url("https://user:pass@example.com".into()).is_err());
    }
}
