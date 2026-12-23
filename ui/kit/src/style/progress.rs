use std::f64::consts::TAU;

use nsh_core::{element::ImageSrc, prelude::*};

use super::{ColorRole, color, surface::RING_TRACK};

/// Thin determinate ring with a quiet full track even before usage is known.
pub fn progress_ring(
    ratio: impl Fn() -> Option<f64> + 'static,
    size: f32,
    tone: impl Fn() -> ColorRole + 'static,
) -> View {
    view()
        .relative()
        .flex_none()
        .w(px(size))
        .h(px(size))
        .child(
            svg(ImageSrc::svg_markup(TRACK))
                .w_full()
                .h_full()
                .text_color(super::neutral(RING_TRACK)),
        )
        .child(
            svg(move || ImageSrc::svg_markup(&ring(ratio())))
                .absolute()
                .inset_0()
                .w_full()
                .h_full()
                .text_color(move || color(tone())),
        )
}

const TRACK: &str = r#"<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="2.2"/></svg>"#;
const EMPTY: &str = r#"<svg viewBox="0 0 24 24"/>"#;

fn ring(ratio: Option<f64>) -> String {
    match ratio {
        Some(ratio) if ratio >= 0.999 => TRACK.into(),
        Some(ratio) if ratio > 0.0 => {
            let angle = ratio * TAU;
            let (sin, cos) = angle.sin_cos();
            let (x, y) = (12.0 + 9.0 * sin, 12.0 - 9.0 * cos);
            let large = u8::from(ratio > 0.5);
            format!(
                r#"<svg viewBox="0 0 24 24"><path d="M 12 3 A 9 9 0 {large} 1 {x} {y}" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"/></svg>"#
            )
        }
        _ => EMPTY.into(),
    }
}

#[test]
fn progress_arc_has_stable_endpoints() {
    assert_eq!(ring(None), EMPTY);
    assert_eq!(ring(Some(0.0)), EMPTY);
    assert!(ring(Some(0.25)).contains("A 9 9 0 0 1 21 12"));
    assert!(ring(Some(0.75)).contains("A 9 9 0 1 1 3"));
    assert_eq!(ring(Some(1.25)), TRACK);
}
