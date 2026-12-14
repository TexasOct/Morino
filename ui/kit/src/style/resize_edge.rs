use nsh_core::{element::ImageSrc, prelude::*};

use super::{ColorRole, dimension, role_hex_rgba, shape, surface, tint};

/// Highlight the left border of a rounded canvas without taking pointer input.
/// The straight section keeps its contrast; each quarter arc fades to zero.
pub fn canvas_resize_edge(dragging: impl Fn() -> bool + Copy + 'static) -> View {
    let opacity = move || {
        if dragging() {
            surface::CANVAS_RESIZE_DRAG
        } else {
            surface::CANVAS_RESIZE_HOVER
        }
    };
    let corner = move |bottom| {
        svg(move || {
            ImageSrc::svg_markup(&corner_svg(
                bottom,
                &role_hex_rgba(ColorRole::Accent, opacity()),
            ))
        })
        .absolute()
        .left(px(0.0))
        .size(px(shape::CARD))
        .map(move |s| {
            if bottom {
                s.bottom(px(0.0))
            } else {
                s.top(px(0.0))
            }
        })
    };
    view()
        .absolute()
        .left(px(-dimension::BORDER))
        .top(px(-dimension::BORDER))
        .bottom(px(-dimension::BORDER))
        .w(px(shape::CARD))
        .z_index(4)
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
        .child(
            view()
                .absolute()
                .left(px(0.0))
                .top(px(shape::CARD))
                .bottom(px(shape::CARD))
                .w(px(dimension::BORDER))
                .bg(move || tint(ColorRole::Accent, opacity())),
        )
        .child(corner(false))
        .child(corner(true))
}

fn corner_svg(bottom: bool, rgba: &str) -> String {
    let size = shape::CARD;
    let half = dimension::BORDER / 2.0;
    let radius = size - half;
    let (start_y, end_y, sweep) = if bottom {
        (0.0, radius, 0)
    } else {
        (size, half, 1)
    };
    let color = &rgba[..7];
    let alpha = f32::from(u8::from_str_radix(&rgba[7..], 16).unwrap_or_default()) / 255.0;
    // A user-space gradient is fully opaque at the vertical tangent. Only
    // the arc changes alpha, and its geometry is never stretched with height.
    format!(
        r##"<svg viewBox="0 0 {size} {size}"><defs><linearGradient id="fade" gradientUnits="userSpaceOnUse" x1="{half}" y1="{start_y}" x2="{half}" y2="{end_y}"><stop stop-color="{color}" stop-opacity="{alpha}"/><stop offset="1" stop-color="{color}" stop-opacity="0"/></linearGradient></defs><path d="M {half} {start_y} A {radius} {radius} 0 0 {sweep} {size} {end_y}" fill="none" stroke="url(#fade)" stroke-width="{}"/></svg>"##,
        dimension::BORDER
    )
}

#[test]
fn corners_have_mirrored_tangents_and_fade() {
    let top = corner_svg(false, "#12345680");
    let bottom = corner_svg(true, "#12345680");
    assert!(top.contains("M 0.5 11 A 10.5 10.5 0 0 1 11 0.5"));
    assert!(bottom.contains("M 0.5 0 A 10.5 10.5 0 0 0 11 10.5"));
    for arc in [top, bottom] {
        assert!(arc.contains("offset=\"1\" stop-color=\"#123456\" stop-opacity=\"0\""));
    }
}
