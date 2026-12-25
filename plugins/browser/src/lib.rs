//! Client-owned Chromium browser tab plugin, window URL state, and dock views.

mod component;
pub mod hybrid;
pub mod ipc;
mod surface;
mod tab;
mod view;
mod window;

pub use hybrid::{BrowserBackend, rust_plugin};
pub use surface::{BROWSER_KIND, BrowserPlugin};
pub use tab::{resource, tab_id};

#[cfg(all(feature = "chromium", target_os = "macos", target_arch = "aarch64"))]
pub mod chromium;
