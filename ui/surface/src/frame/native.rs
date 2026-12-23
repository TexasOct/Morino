//! Positioning for retained native bodies inside a tiled card.
//!
//! A native body is absolute inside its pane card, clipped by the card, and
//! hidden rather than unmounted when its tab is not selected.

use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_ui_kit::design::dimension;

/// The body rect under a pane header.
pub fn body_bounds([x, y, width, height]: [f32; 4]) -> [f32; 4] {
    [
        x,
        y + dimension::PANE_HEADER,
        width.max(0.0),
        (height - dimension::PANE_HEADER).max(0.0),
    ]
}

/// Position a retained body under the pane header and hide it when parked.
pub fn retained_tile_body(
    element: &ElementRef,
    bounds: impl Fn() -> [f32; 4] + 'static,
    visible: impl Fn() -> bool + 'static,
) -> View {
    retained_tile_body_with_header(element, bounds, || true, visible)
}

/// Position a retained body inside a tile, reserving the header only while
/// `header_visible` holds so a Compact screen can fill the full tile.
pub fn retained_tile_body_with_header(
    element: &ElementRef,
    bounds: impl Fn() -> [f32; 4] + 'static,
    header_visible: impl Fn() -> bool + 'static,
    visible: impl Fn() -> bool + 'static,
) -> View {
    let bounds = Rc::new(move || {
        let rect = bounds();
        if header_visible() {
            body_bounds(rect)
        } else {
            [rect[0], rect[1], rect[2].max(0.0), rect[3].max(0.0)]
        }
    });
    let x = bounds.clone();
    let y = bounds.clone();
    let width = bounds.clone();
    view()
        .element_ref(element)
        .absolute()
        .z_index(1)
        .overflow_hidden()
        .left(move || px(x()[0]))
        .top(move || px(y()[1]))
        .w(move || px(width()[2]))
        .h(move || px(bounds()[3]))
        .style_when(move || !visible(), |style| style.hidden())
}

#[cfg(test)]
mod tests {
    use octarium_ui_kit::design::dimension;

    use super::body_bounds;

    #[test]
    fn the_body_starts_under_the_header_and_never_goes_negative() {
        let bounds = body_bounds([10.0, 20.0, 300.0, 200.0]);
        assert_eq!(bounds[0], 10.0);
        assert_eq!(bounds[1], 20.0 + dimension::PANE_HEADER);
        assert_eq!(bounds[2], 300.0);
        assert_eq!(bounds[3], 200.0 - dimension::PANE_HEADER);

        let tiny = body_bounds([0.0, 0.0, 10.0, 1.0]);
        assert_eq!(tiny[3], 0.0);
    }
}
