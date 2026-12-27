//! Client-owned WebView browser tab plugin, window URL state, and dock views.

mod component;
pub mod engine;
pub mod hybrid;
pub mod i18n;
pub mod ipc;
mod surface;
mod tab;
mod view;
mod window;

pub use hybrid::{BrowserBackend, rust_plugin};
pub use surface::{BROWSER_KIND, BrowserPlugin};
pub use tab::{resource, tab_id};

/// Typed Browser native bridge exported as `morino-ui-browser/native`.
#[nsh_core::prelude::native_module("morino-ui-browser/native")]
pub fn native(registry: &mut nsh_core::element::Registry) {
    registry.module::<BrowserBackend>();
}
