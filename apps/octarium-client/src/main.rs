//! The single client entry point for every supported OS.
//!
//! `main` calls `octarium_client::nsh::run`, whose `cfg(target_os)` arms select
//! the platform host:
//!
//! - macOS: the NSH AppKit host by default, the GPUI Fast host with `gpui`,
//! - iOS: NSH's UIKit runner around the same `App` root.
//!
//! `gpui` wins when both desktop features are on, so the workspace
//! `--all-features` gate still builds one host; build one host explicitly:
//!
//! ```sh
//! cargo run -p octarium-client --bin octarium                                       # AppKit
//! cargo run -p octarium-client --bin octarium --no-default-features --features gpui  # GPUI Fast
//! cargo build -p octarium-client --bin octarium --target aarch64-apple-ios-sim --no-default-features
//! ```
//!
//! Platform adapters live behind `octarium_client::nsh::framework`; only the
//! platform layer and its input pipeline differ, so nothing here may own app
//! state.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::process::ExitCode;
#[cfg(all(target_os = "macos", not(any(feature = "appkit", feature = "gpui"))))]
compile_error!("enable a client host feature: `appkit` (default) or `gpui`");

fn main() -> ExitCode {
    octarium_client::nsh::run()
}
