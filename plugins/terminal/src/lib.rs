//! The Terminal feature: VT emulator observation of daemon PTYs, its launch/
//! attach/close custody, input encoding, frames and the NSH terminal leaf.
//!
//! iOS runs the in-tree terminal body only: the AppKit grid's paint and copy
//! helpers are macOS's, so the iOS build compiles a subset of this crate.
//!
//! [`controller`] is the worker-owned custody for one terminal observation:
//! the parser, every blocking PTY call, launch/attach/close receipts fenced by
//! generation, pointer custody and applied-input completions. [`pty`] is the one
//! PTY I/O seam implemented over a captured daemon lane by [`daemon`]. [`input_protocol`]
//! encodes keys and mouse reports, [`frame`] captures bounded grid snapshots,
//! [`palette`] holds emulator colors, [`settlement`] owns original launch
//! results and [`runtime`] the shared size/start-error values and the runtime
//! traits the settlement is generic over. [`focus`] owns the one-shot handoff
//! to an authorized terminal host. On macOS, [`view`] is the terminal leaf with
//! its retained AppKit grid. The daemon owns the process: dropping an
//! observation detaches, and only an explicit close ends it.
#![cfg_attr(
    not(any(target_os = "macos", target_os = "ios")),
    allow(dead_code, unused_imports)
)]
mod capture;
mod clear;
mod executor;
pub use executor::install_background_runtime;

pub mod binding;
pub mod controller;
pub mod daemon;
pub mod focus;
pub mod frame;
pub mod hybrid;
pub mod image_paste;
pub mod images;
pub mod input;
pub mod link;
pub mod memory;
pub mod palette;
pub mod perf;
pub mod plugin;
pub mod pty;
pub mod runtime;
pub mod settlement;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod snapshot;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod surface;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod termini;
#[cfg(any(target_os = "macos", target_os = "ios"))]
// The PTY fixture stays available to the crate's tests.
#[cfg(test)]
#[path = "../tests/support/test_support.rs"]
pub mod test_support;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod view;

pub use hybrid::rust_plugin;

// Legacy GPUI brand chrome, lifecycle view, panel (grid/input/mouse/paint)
// and panel registration reference sources have been removed;
// Git history retains them.
