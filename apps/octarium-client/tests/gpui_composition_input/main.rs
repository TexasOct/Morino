//! Opt-in real-window GPUI composition and input regressions on macOS.
//! Each mode owns its own probe window; some modes can take desktop focus.
#[cfg(target_os = "macos")]
#[path = "../support/terminal.rs"]
mod terminal_fixture;

#[cfg(target_os = "macos")]
#[path = "nsh.rs"]
mod nsh;
#[cfg(target_os = "macos")]
fn main() {
    if std::env::var("OCTARIUM_TEST_REAL_GPUI_WINDOWS").as_deref() != Ok("1") {
        println!(
            "skipped real GPUI window regression; requires explicit OCTARIUM_TEST_REAL_GPUI_WINDOWS=1 opt-in"
        );
        return;
    }
    if let Some(mode) = std::env::args().nth(1) {
        nsh::run(&mode);
    } else {
        for mode in ["basic", "nsh", "terminal"] {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .arg(mode)
                .status()
                .unwrap();
            assert!(
                status.success(),
                "{mode} composition regression failed: {status}"
            );
        }
    }
}
#[cfg(not(target_os = "macos"))]
fn main() {}
