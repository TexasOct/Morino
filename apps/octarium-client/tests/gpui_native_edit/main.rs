//! Manual-only visible GPUI/AppKit diagnostic. Automated runs skip it.
#[cfg(target_os = "macos")]
#[path = "../../src/nsh/framework/gpui"]
mod gpui {
    #[path = "../../../../tests/gpui_native_edit/fixture.rs"]
    mod fixture;
    mod native;

    pub(super) fn run() {
        fixture::run();
    }
}

#[cfg(target_os = "macos")]
fn main() {
    if std::env::var("OCTARIUM_TEST_VISIBLE_WINDOWS").as_deref() != Ok("1") {
        eprintln!(
            "Skipping visible-window diagnostic; use gpui_native_navigation for offscreen regression"
        );
        return;
    }
    gpui::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}
