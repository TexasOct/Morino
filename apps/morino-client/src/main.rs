//! The single client entry point for every supported OS.
//!
//! `main` calls `morino_client::platform::run`, whose `cfg(target_os)` arms select
//! the platform host:
//!
//! - macOS: the NSH AppKit host by default, the GPUI Fast host with `gpui`,
//! - iOS: NSH's UIKit runner around the same `App` root.
//!
//! `gpui` wins when both desktop features are on, so the workspace
//! `--all-features` gate still builds one host; build one host explicitly:
//!
//! ```sh
//! cargo run -p morino-client --bin morino                                       # AppKit
//! cargo run -p morino-client --bin morino --no-default-features --features gpui  # GPUI Fast
//! cargo build -p morino-client --bin morino --target aarch64-apple-ios-sim --no-default-features
//! ```
//!
//! Platform adapters live behind `morino_client::platform`; only the
//! platform layer and its input pipeline differ, so nothing here may own app
//! state.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::process::ExitCode;
#[cfg(all(target_os = "macos", not(any(feature = "appkit", feature = "gpui"))))]
compile_error!("enable a client host feature: `appkit` (default) or `gpui`");

fn main() -> ExitCode {
    if let Err(error) = morino_bootstrap::layout::ensure_current_layout() {
        eprintln!("morino layout upgrade failed: {error}");
        return ExitCode::FAILURE;
    }
    morino_client::platform::run()
}
