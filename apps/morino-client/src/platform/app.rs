//! Minimal NSH `App` root placeholder for the Rust desktop/iOS entrypoints.
//!
//! The active shell UI lives in `apps/morino-client/views`; this module keeps
//! the shared window options, storage path, and `App` component exported so
//! `bin morino` (AppKit/GPUI) and iOS builds remain intact.

use std::path::PathBuf;

use nsh_core::prelude::*;

use crate::persistence::preferences::client_directory;

const MAIN_WINDOW_WIDTH: f32 = 1180.0;
const MAIN_WINDOW_HEIGHT: f32 = 780.0;

pub(crate) fn main_window_default_size() -> Size<Points> {
    size(px(MAIN_WINDOW_WIDTH), px(MAIN_WINDOW_HEIGHT))
}

pub(crate) fn main_window_options() -> nsh_core::desktop::MainWindowOptions {
    let mut options = nsh_core::desktop::MainWindowOptions::default();
    options.default_size = Some(main_window_default_size());
    options.restore_bounds = true;
    options
}

pub(crate) fn shell_storage_directory() -> PathBuf {
    client_directory().join("shell")
}

#[component]
pub fn App() -> impl IntoElement {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    morino_ui_kit::fonts::register_embedded_mobile_fonts();
    app_view()
}

pub(crate) fn app_view() -> impl IntoElement {
    view()
}
