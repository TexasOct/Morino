//! Manual-only visible GPUI/AppKit diagnostic. Automated runs skip it.
#[cfg(target_os = "macos")]
#[path = "fixture.rs"]
mod fixture;

#[cfg(target_os = "macos")]
fn main() {
    if std::env::var("OCTARIUM_TEST_VISIBLE_WINDOWS").as_deref() != Ok("1") {
        eprintln!(
            "Skipping visible-window diagnostic; use gpui_native_navigation for offscreen regression"
        );
        return;
    }
    fixture::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}
