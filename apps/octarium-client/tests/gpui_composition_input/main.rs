//! Opt-in real-window GPUI composition and input regressions on macOS.
//! Each mode owns its own probe window; some modes can take desktop focus.
#[cfg(target_os = "macos")]
#[path = "../support/terminal.rs"]
mod terminal_fixture;

#[cfg(target_os = "macos")]
#[path = "../../src/nsh/framework/gpui"]
mod nsh {
    mod native;
    #[path = "../../../../tests/gpui_composition_input/native_view_composer.rs"]
    mod native_view_composer;
    #[path = "../../../../tests/gpui_composition_input/native_view_probe.rs"]
    mod native_view_probe;
    #[path = "../../../../tests/gpui_composition_input/nsh_probe.rs"]
    mod nsh_probe;
    #[allow(
        dead_code,
        reason = "This standalone probe does not mount deferred dock rows"
    )]
    mod presentation;
    #[path = "../../../../tests/gpui_composition_input/probe.rs"]
    mod probe;
    #[path = "../../../../tests/gpui_composition_input/terminal_probe.rs"]
    mod terminal_probe;
    pub(super) fn run(mode: &str) {
        match mode {
            "basic" => probe::run(),
            "nsh" => nsh_probe::run(),
            "terminal" => terminal_probe::run(),
            "native-view-bare" => native_view_probe::run(false),
            "native-view-nsh" => native_view_probe::run(true),
            "native-view-composer" => native_view_composer::run(),
            _ => panic!("unknown GPUI composition probe: {mode}"),
        }
    }
}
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
