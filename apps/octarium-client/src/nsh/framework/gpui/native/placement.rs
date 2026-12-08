//! Applied placement state only; never owns a view, responder or draft.
use nsh_platform_gpui::gpui::{Bounds, DevicePixels};

#[derive(Default)]
pub(crate) struct Placement {
    bounds: Option<Bounds<DevicePixels>>,
    size: Option<[f32; 2]>,
    visible: bool,
}

impl Placement {
    pub(crate) fn bounds_changed(&mut self, bounds: Bounds<DevicePixels>) -> bool {
        if self.bounds == Some(bounds) {
            return false;
        }
        self.bounds = Some(bounds);
        // Moving/resizing the platform parent may autoresize the AppKit child,
        // including fractional rounding on a scale change. Reapply the logical
        // child frame after any parent-bounds update, not just a new request.
        self.size = None;
        true
    }

    pub(crate) fn size_changed(&mut self, size: [f32; 2]) -> bool {
        if self.size == Some(size) {
            return false;
        }
        self.size = Some(size);
        true
    }

    pub(crate) fn visibility_changed(&mut self, visible: bool) -> bool {
        if self.visible == visible {
            return false;
        }
        self.visible = visible;
        true
    }
}
