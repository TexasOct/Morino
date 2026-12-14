//! Isolated native routing regressions. By default only detached coverage runs.
#[cfg(target_os = "macos")]
mod edit {
    pub use octarium_client::nsh::framework::gpui::probes::install_edit_in as install_in;
}
#[cfg(target_os = "macos")]
mod keyboard {
    pub use octarium_client::nsh::framework::gpui::probes::{
        ProbeKeyboard as Keyboard, keyboard_route as route,
    };
}

#[cfg(target_os = "macos")]
#[path = "fixture.rs"]
mod fixture;

#[cfg(target_os = "macos")]
mod coverage;
#[cfg(target_os = "macos")]
mod native_coverage {
    pub use octarium_client::nsh::framework::gpui::probes::Coverage;
}
#[cfg(target_os = "macos")]
mod native_overlay {
    pub use octarium_client::nsh::framework::gpui::probes::{
        overlay_layer_of_class as layer_of_class, overlay_limit as limit,
    };
}
#[cfg(target_os = "macos")]
mod terminal;
#[cfg(target_os = "macos")]
#[path = "../support/terminal.rs"]
mod terminal_fixture;

#[cfg(target_os = "macos")]
fn main() {
    assert_detached_overlay();
    if std::env::args().nth(1).as_deref() == Some("overlay") {
        return;
    }
    coverage::run();
    if std::env::var("OCTARIUM_TEST_REAL_GPUI_WINDOWS").as_deref() == Ok("1") {
        fixture::run();
        terminal::run();
    }
}

#[cfg(target_os = "macos")]
fn assert_detached_overlay() {
    use objc2::{ClassType, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSTextView, NSView};
    use objc2_foundation::NSRect;
    use objc2_quartz_core::CAMetalLayer;

    let mtm = MainThreadMarker::new().unwrap();
    let root = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
    let attachment = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
    let overlay = NSTextView::initWithFrame(NSTextView::alloc(mtm), NSRect::ZERO);
    let base_layer = CAMetalLayer::new();
    let overlay_layer = CAMetalLayer::new();
    base_layer.setMaximumDrawableCount(3);
    overlay_layer.setMaximumDrawableCount(3);
    root.setLayer(Some(&base_layer));
    overlay.setLayer(Some(&overlay_layer));

    assert!(native_overlay::layer_of_class(&attachment, NSTextView::class()).is_none());
    root.addSubview(&attachment);
    assert!(native_overlay::layer_of_class(&attachment, NSTextView::class()).is_none());
    root.addSubview(&overlay);
    native_overlay::limit(native_overlay::layer_of_class(
        &attachment,
        NSTextView::class(),
    ));
    assert_eq!(overlay_layer.maximumDrawableCount(), 2);
    assert_eq!(base_layer.maximumDrawableCount(), 3);
}

#[cfg(not(target_os = "macos"))]
fn main() {}
