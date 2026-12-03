//! The single client entry point. Which platform host runs is chosen at build
//! time by the crate's host features:
//!
//! - `appkit` (default): the NSH macOS AppKit host,
//! - `gpui`: the GPUI Fast host running the same NSH app.
//!
//! `gpui` wins when both are on, so the workspace `--all-features` gate still
//! builds this binary; build one host explicitly instead:
//!
//! ```sh
//! cargo run -p octarium-client --bin octarium-ui                                       # AppKit
//! cargo run -p octarium-client --bin octarium-ui --no-default-features --features gpui  # GPUI Fast
//! ```
//!
//! Both hosts live behind `octarium_client::nsh`; only the platform layer and
//! its input pipeline differ, so nothing here may own app state.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(not(any(feature = "appkit", feature = "gpui")))]
compile_error!("enable a client host feature: `appkit` (default) or `gpui`");

fn main() -> std::process::ExitCode {
    #[cfg(feature = "gpui")]
    return octarium_client::nsh::run_gpui();

    #[cfg(all(feature = "appkit", not(feature = "gpui")))]
    return octarium_client::nsh::run();
}
