//! Placeholder backend for targets without a native WebView implementation yet.
//!
//! Future backends (`ios.rs` for UIKit `WKWebView`, `windows.rs` for WebView2,
//! `linux.rs` for WebKitGTK) plug into `src/engine.rs` using the same
//! [`super::policy::BrowserEngineConfig`] and `PluginNativeView` contract.

use morino_plugin_sdk::NativeComponentRegistrar;

use super::policy::EngineKind;

pub(super) fn engine_kind() -> EngineKind {
    EngineKind::Unsupported
}

pub(super) fn available() -> bool {
    false
}

pub(super) fn register_native_views(_registrar: &mut NativeComponentRegistrar<'_>) {}
