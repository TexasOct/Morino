//! Cross-platform WebView engine boundary and platform dispatcher.
//!
//! Each target platform plugs in its own native backend module (macOS
//! `WKWebView` today; iOS `WKWebView`, Windows `WebView2`, and Linux
//! `WebKitGTK` can drop in under `src/engine/<os>.rs` using
//! [`policy::BrowserEngineConfig`] and `morino_plugin_sdk::native::PluginNativeView`).

pub mod policy;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(target_os = "macos"))]
mod unsupported;

use morino_plugin_sdk::NativeComponentRegistrar;

/// Active WebView engine backend compiled for the current target.
pub fn engine_kind() -> policy::EngineKind {
    #[cfg(target_os = "macos")]
    {
        macos::engine_kind()
    }
    #[cfg(not(target_os = "macos"))]
    {
        unsupported::engine_kind()
    }
}

/// Whether the native WebView backend is available at runtime on this host.
pub fn available() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::available()
    }
    #[cfg(not(target_os = "macos"))]
    {
        unsupported::available()
    }
}

/// Returns the default dev-server-ready engine configuration for this target.
pub fn default_config() -> policy::BrowserEngineConfig {
    #[cfg(target_os = "macos")]
    {
        macos::default_config()
    }
    #[cfg(not(target_os = "macos"))]
    {
        policy::BrowserEngineConfig::for_platform(policy::TargetPlatform::current(), None)
    }
}

/// Registers the plugin's native WebView component through the host's
/// platform-neutral [`NativeComponentRegistrar`].
pub fn register_native_views(registrar: &mut NativeComponentRegistrar<'_>) {
    #[cfg(target_os = "macos")]
    {
        macos::register_native_views(registrar);
    }
    #[cfg(not(target_os = "macos"))]
    {
        unsupported::register_native_views(registrar);
    }
}
