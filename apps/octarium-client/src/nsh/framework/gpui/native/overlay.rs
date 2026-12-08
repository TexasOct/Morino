use std::sync::OnceLock;

use objc2::{rc::Retained, runtime::AnyClass};
use objc2_app_kit::NSView;
use objc2_quartz_core::CAMetalLayer;

fn double_buffered() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("OCTARIUM_GPUI_OVERLAY_DOUBLE_BUFFER").is_some_and(|v| v == "1")
    })
}

pub(super) fn configure(attachment: &NSView) {
    if double_buffered() {
        limit(layer(attachment));
    }
}

pub(crate) fn layer(attachment: &NSView) -> Option<Retained<CAMetalLayer>> {
    layer_of_class(attachment, AnyClass::get(c"GPUIOverlayView")?)
}

pub(super) fn limit(layer: Option<Retained<CAMetalLayer>>) {
    if let Some(layer) = layer
        && layer.maximumDrawableCount() > 2
    {
        layer.setMaximumDrawableCount(2);
    }
}

pub(super) fn layer_of_class(
    attachment: &NSView,
    class: &AnyClass,
) -> Option<Retained<CAMetalLayer>> {
    // SAFETY: GPUI provides a live attachment NSView on the AppKit thread.
    let compositor = unsafe { attachment.superview() }?;
    // gpui-fast 0.1.19 places the overlay beside the native attachment.
    compositor
        .subviews()
        .iter()
        .filter(|view| view.class() == class)
        .find_map(|view| view.layer()?.downcast::<CAMetalLayer>().ok())
}
