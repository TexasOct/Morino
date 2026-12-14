//! Real AppKit/TextKit regression; harness=false runs on the process main thread.
//! Offscreen layout/marked-text evidence is NOT real-window IME/visual acceptance.
#[cfg(target_os = "macos")]
#[path = "composer_metrics/native.rs"]
mod native;

#[cfg(target_os = "macos")]
fn main() {
    native::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    panic!("composer_metrics requires real macOS AppKit");
}
