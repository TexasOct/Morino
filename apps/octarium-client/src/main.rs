//! The single client entry point. Both desktop hosts run the same NSH app and
//! start through `octarium_client::nsh::run`; the crate's host features select
//! which platform adapter that entry reaches:
//!
//! - `appkit` (default): the NSH macOS AppKit host,
//! - `gpui`: the GPUI Fast host.
//!
//! `gpui` wins when both are on, so the workspace `--all-features` gate still
//! builds this binary; build one host explicitly instead:
//!
//! ```sh
//! cargo run -p octarium-client --bin octarium                                       # AppKit
//! cargo run -p octarium-client --bin octarium --no-default-features --features gpui  # GPUI Fast
//! ```
//!
//! Both adapters live behind `octarium_client::nsh::framework`; only the
//! platform layer and its input pipeline differ, so nothing here may own app
//! state.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(not(any(feature = "appkit", feature = "gpui")))]
compile_error!("enable a client host feature: `appkit` (default) or `gpui`");

fn main() -> std::process::ExitCode {
    octarium_client::nsh::run()
}
