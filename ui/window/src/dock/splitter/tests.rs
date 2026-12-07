use std::collections::HashMap;

use nsh_core::{
    AccessibilityRole, ApproxTextEngine, Bounds, Core, MountItem, NodeId, Points, Size,
    element::Root,
};

use super::*;

#[test]
fn gesture_uses_total_offset_without_jump_and_freezes_on_ime() {
    let mut g = Gesture::default();
    g.begin(0.5, 1000.0);
    assert_eq!(g.moved(100.0, true), Some(0.6));
    assert_eq!(g.moved(200.0, true), Some(0.7));
    assert_eq!(g.moved(300.0, false), Some(0.7));
    // Clearing IME before native drag-end must not resume the old gesture.
    assert_eq!(g.moved(350.0, true), Some(0.7));
    assert_eq!(g.finish(400.0, true), Some(0.7));
    assert_eq!(g.moved(100.0, true), None);
}

#[component]
fn HorizontalTileSplitter() -> impl IntoElement {
    let layout = computed(|| SplitterLayout {
        bounds: [240.0, 0.0, dimension::BORDER, 1000.0],
        ratio: 0.5,
        available: 1598.0,
    });
    let blocked = computed(|| false);
    view().relative().w_full().h_full().child(splitter(
        Axis::Horizontal,
        layout,
        blocked,
        || "Tiled columns".to_string(),
        |_| {},
    ))
}

#[component]
fn VerticalTileSplitter() -> impl IntoElement {
    let layout = computed(|| SplitterLayout {
        bounds: [0.0, 400.0, 1600.0, dimension::BORDER],
        ratio: 0.5,
        available: 998.0,
    });
    let blocked = computed(|| false);
    view().relative().w_full().h_full().child(splitter(
        Axis::Vertical,
        layout,
        blocked,
        || "Tiled rows".to_string(),
        |_| {},
    ))
}

#[test]
fn stroke_thickens_to_a_few_points_only_while_the_divider_is_live() {
    assert_eq!(stroke_extent(false, false), dimension::BORDER);
    let active = stroke_extent(true, false);
    assert_eq!(active, TILE_DIVIDER_ACTIVE_STROKE);
    assert_eq!(stroke_extent(false, true), TILE_DIVIDER_ACTIVE_STROKE);
    assert!(
        active <= 4.0 && active > dimension::BORDER,
        "live feedback stays a thin line, never the whole reach"
    );
    assert!(active < TILE_DIVIDER_HIT_PADDING);
    assert_eq!(stroke_role(false), ColorRole::SoftBorder);
    assert_eq!(stroke_role(true), ColorRole::Accent);
}

/// The divider keeps a one-point stroke, and the grip the pointer must find
/// is a band centered on it: aiming at the line is not a requirement. The
/// band itself paints nothing, so hover never fills the reach.
#[test]
fn tiled_dividers_mount_a_grip_wider_than_their_stroke() {
    let pad = TILE_DIVIDER_HIT_PADDING;
    let band = dimension::BORDER + 2.0 * pad;

    for (root, along_width, start) in [
        (Root::new::<HorizontalTileSplitter>(|| ()), true, 240.0),
        (Root::new::<VerticalTileSplitter>(|| ()), false, 400.0),
    ] {
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(1600.0), Points(1000.0)));
        core.set_components(nsh_base::registry());
        core.mount_root(&root);

        let mut adjustable = Vec::<(NodeId, Option<String>)>::new();
        let mut frames = HashMap::<NodeId, Bounds<Points>>::new();
        let mut painted = Vec::<NodeId>::new();
        for item in core.commit().unwrap().items {
            match item {
                MountItem::ViewProps { id, props }
                    if props.accessibility.role == AccessibilityRole::Adjustable =>
                {
                    adjustable.push((id, props.accessibility.label.map(|l| l.to_string())))
                }
                MountItem::Frame { id, frame } => {
                    frames.insert(id, frame);
                }
                MountItem::ViewStyle { id, style }
                    if style.background_color != nsh_core::Color::TRANSPARENT =>
                {
                    painted.push(id)
                }
                _ => {}
            }
        }

        let extent = |frame: &Bounds<Points>| {
            if along_width {
                f32::from(frame.size.width)
            } else {
                f32::from(frame.size.height)
            }
        };
        let origin = |frame: &Bounds<Points>| {
            if along_width {
                f32::from(frame.origin.x)
            } else {
                f32::from(frame.origin.y)
            }
        };

        // The grip holds the whole band in layout, so the pointer never has to
        // land on a stroke thinner than a pixel of hit testing tolerance.
        let grip = adjustable
            .iter()
            .find(|(_, label)| label.is_some())
            .and_then(|(id, _)| frames.get(id))
            .copied()
            .expect("mounted grip");
        assert_eq!(extent(&grip), band, "the grip is the drag target itself");
        assert_eq!(
            origin(&grip),
            start - pad,
            "the grip is centered on the line"
        );

        // The native drag band fills that grip; NSH's own 9 pt straddle would
        // leave the outer points unpressable.
        let inner = adjustable
            .iter()
            .filter(|(_, label)| label.is_none())
            .find_map(|(id, _)| frames.get(id).copied())
            .expect("the respondent band fills the grip");
        assert_eq!(origin(&inner), 0.0);
        assert_eq!(extent(&inner), extent(&grip));

        // Paint stays a hairline: one stroke, centered in the band, and the
        // band around it stays clear.
        let strokes: Vec<Bounds<Points>> = painted
            .iter()
            .filter_map(|id| frames.get(id))
            .filter(|frame| extent(frame) == dimension::BORDER)
            .copied()
            .collect();
        assert_eq!(strokes.len(), 1, "exactly one painted stroke");
        assert_eq!(origin(&strokes[0]), (band - dimension::BORDER) / 2.0);
        for id in painted {
            let frame = frames[&id];
            assert!(
                extent(&frame) <= dimension::BORDER,
                "only the stroke is painted, never the reach"
            );
        }
    }
}
