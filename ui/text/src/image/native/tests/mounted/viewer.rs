//! Mounted full-overlay viewer geometry, portal, and input integration.
use tokio::runtime::{Builder, Runtime};

use super::{super::super::super::tests::TEST_LOCK, *};

#[component]
fn CompactInPortal() -> impl IntoElement {
    let host = ImageOverlayHost::install();
    view()
        .relative()
        .w_full()
        .h_full()
        .child(compact_body())
        .child(host.view())
}

#[test]
fn compact_viewer_uses_full_overlay_zoom_pan_resize_and_portal_focus_restore() {
    let _lock = TEST_LOCK.lock().unwrap();
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (mut core, mut m) = core::<CompactInPortal>(&runtime);
    core.set_viewport(nsh_core::Size::new(Points(1280.0), Points(900.0)));
    m.collect(&mut core);
    m.pump(&mut core, |m| m.images.len() == 1);
    let input = m.ids["retained-viewer-input"];
    assert_eq!(m.inputs[&input], "unchanged draft");
    let thumb = *m.images.keys().next().unwrap();
    let trigger = *m
        .labels
        .iter()
        .find(|(_, s)| s.contains("Open image · real image"))
        .unwrap()
        .0;
    m.press(&mut core, trigger);
    m.pump(&mut core, |m| {
        m.images.len() == 2 && m.ids.contains_key("image-viewer-canvas")
    });
    // Portal mounts directly inside the window tree instead of a Modal node.
    assert_eq!(m.modals.len(), 0);
    assert!(!m.ids.contains_key("image-viewer-card"));
    assert!(!m.ids.contains_key("image-viewer-header"));
    assert!(!m.ids.contains_key("image-viewer-footer"));

    let full = *m.images.keys().find(|id| **id != thumb).unwrap();
    let canvas = m.ids["image-viewer-canvas"];
    assert_eq!(
        m.frames[&canvas].size,
        nsh_core::Size::new(Points(1280.0), Points(900.0))
    );
    // Initial size stays moderate (<= 880x640 and <= 72% viewport).
    let initial_width = m.frames[&full].size.width.0;
    assert!(
        (initial_width - 880.0).abs() < 1.0,
        "width: {initial_width}"
    );
    assert!(m.frames[&full].origin.x.0 > 100.0);

    // Zooming expands freely into the full 1280x900 overlay without card clipping.
    m.key(&mut core, "plus");
    assert!((m.frames[&full].size.width.0 - initial_width * 1.25).abs() < 1.0);
    m.key(&mut core, "minus");
    assert!((m.frames[&full].size.width.0 - initial_width).abs() < 1.0);
    m.key(&mut core, "plus");
    assert!(
        m.images.contains_key(&full),
        "zoom changes layout, not decoded image owner"
    );

    // Wheel anchor zooms at cursor position.
    let event = WheelEvent::new(
        point(px(200.0), px(100.0)),
        point(px(200.0), px(100.0)),
        WheelDelta::Lines(point(0.0, -1.0)),
        Default::default(),
    );
    assert!(core.component_event(
        canvas,
        nsh_core::EventKind::Wheel,
        &nsh_core::EventPayload::Wheel(event)
    ));
    m.collect(&mut core);
    let after_wheel = m.frames[&full].size.width.0;
    assert!(after_wheel > initial_width * 1.25);

    // Trackpad two-finger pinch zooms smoothly in and out around the pointer.
    let pinch_in = nsh_core::PinchEvent::new(
        point(px(300.0), px(200.0)),
        point(px(300.0), px(200.0)),
        nsh_core::geometry::Percentage(0.2),
        nsh_core::PinchPhase::Move,
        Default::default(),
    );
    assert!(core.component_event(
        canvas,
        nsh_core::EventKind::Pinch,
        &nsh_core::EventPayload::Pinch(pinch_in)
    ));
    m.collect(&mut core);
    let after_pinch_in = m.frames[&full].size.width.0;
    assert!(
        (after_pinch_in - after_wheel * 1.2).abs() < 2.0,
        "after_wheel={after_wheel} after_pinch_in={after_pinch_in}"
    );
    let pinch_out = nsh_core::PinchEvent::new(
        point(px(300.0), px(200.0)),
        point(px(300.0), px(200.0)),
        nsh_core::geometry::Percentage(-0.2),
        nsh_core::PinchPhase::Move,
        Default::default(),
    );
    assert!(core.component_event(
        canvas,
        nsh_core::EventKind::Pinch,
        &nsh_core::EventPayload::Pinch(pinch_out)
    ));
    m.collect(&mut core);
    assert!(m.frames[&full].size.width.0 < after_pinch_in);

    // Two-finger touchscreen pinch zooms without triggering single-finger drag.
    let before_touch_pinch = m.frames[&full].size.width.0;
    let two_finger = |phase, t, a: (f32, f32), b: (f32, f32)| {
        nsh_core::EventPayload::Touch(Box::new(TouchEvent {
            phase,
            timestamp: t,
            activated: None,
            modifiers: Default::default(),
            points: vec![
                TouchPoint {
                    id: 11,
                    target: canvas,
                    path: if phase == TouchPhase::Start {
                        vec![canvas]
                    } else {
                        vec![]
                    },
                    page: point(px(a.0), px(a.1)),
                    location: point(px(a.0), px(a.1)),
                    changed: true,
                    pointer_type: PointerType::Touch,
                    pressure: if matches!(phase, TouchPhase::Start | TouchPhase::Move) {
                        0.5
                    } else {
                        0.0
                    },
                    tilt_x: 0.0,
                    tilt_y: 0.0,
                    coalesced: Vec::new(),
                    eraser: false,
                    barrel: false,
                },
                TouchPoint {
                    id: 12,
                    target: canvas,
                    path: if phase == TouchPhase::Start {
                        vec![canvas]
                    } else {
                        vec![]
                    },
                    page: point(px(b.0), px(b.1)),
                    location: point(px(b.0), px(b.1)),
                    changed: true,
                    pointer_type: PointerType::Touch,
                    pressure: if matches!(phase, TouchPhase::Start | TouchPhase::Move) {
                        0.5
                    } else {
                        0.0
                    },
                    tilt_x: 0.0,
                    tilt_y: 0.0,
                    coalesced: Vec::new(),
                    eraser: false,
                    barrel: false,
                },
            ],
        }))
    };
    core.component_event(
        nsh_core::ROOT_ID,
        nsh_core::EventKind::Touch,
        &two_finger(TouchPhase::Start, 100.0, (200.0, 200.0), (300.0, 200.0)),
    );
    core.component_event(
        nsh_core::ROOT_ID,
        nsh_core::EventKind::Touch,
        &two_finger(TouchPhase::Move, 116.0, (175.0, 200.0), (325.0, 200.0)),
    );
    core.component_event(
        nsh_core::ROOT_ID,
        nsh_core::EventKind::Touch,
        &two_finger(TouchPhase::End, 132.0, (175.0, 200.0), (325.0, 200.0)),
    );
    m.collect(&mut core);
    assert!(
        m.frames[&full].size.width.0 > before_touch_pinch * 1.4,
        "two-finger touch pinch scales up from {before_touch_pinch} to {}",
        m.frames[&full].size.width.0
    );

    // 100% actual size can span up to source width without any card box clip.
    m.key(&mut core, "1");
    assert_eq!(m.frames[&full].size.width.0, 1024.0);

    // Narrow layout preserves explicit 100% scale and supports drag + arrow panning.
    core.set_viewport(nsh_core::Size::new(Points(320.0), Points(480.0)));
    m.collect(&mut core);
    assert_eq!(
        m.frames[&canvas].size,
        nsh_core::Size::new(Points(320.0), Points(480.0))
    );
    assert_eq!(m.frames[&full].size.width.0, 1024.0);

    let centered = m.frames[&full].origin.x.0;
    m.key(&mut core, "left");
    assert_eq!(m.frames[&full].origin.x.0, centered + 40.0);
    m.key(&mut core, "right");
    assert_eq!(m.frames[&full].origin.x.0, centered);

    let before = m.frames[&full].origin.x.0;
    m.touch(&mut core, canvas, TouchPhase::Start, 0.0, 100.0, 100.0);
    m.touch(&mut core, canvas, TouchPhase::Move, 16.0, 110.0, 100.0);
    m.touch(&mut core, canvas, TouchPhase::Move, 32.0, 170.0, 100.0);
    m.touch(&mut core, canvas, TouchPhase::End, 48.0, 170.0, 100.0);
    assert!(
        m.frames[&full].origin.x.0 > before,
        "drag pans the full image"
    );

    // Reset back to moderate initial sizing via `0`.
    m.key(&mut core, "0");
    assert!((m.frames[&full].size.width.0 - (320.0 * 0.72)).abs() < 1.0);
    core.set_viewport(nsh_core::Size::new(Points(1280.0), Points(900.0)));
    m.collect(&mut core);
    assert!((m.frames[&full].size.width.0 - 880.0).abs() < 1.0);

    // Escape closes the portal overlay and restores focus to trigger.
    m.key(&mut core, "escape");
    m.collect(&mut core);
    assert!(!m.ids.contains_key("image-viewer-canvas"));
    assert_eq!(m.images.len(), 1);
    assert_eq!(m.focus.last(), Some(&trigger), "exact focus restore");
    assert_eq!(m.ids["retained-viewer-input"], input);
    assert_eq!(m.inputs[&input], "unchanged draft");
    for key in [
        "escape", "mod+c", "plus", "minus", "0", "1", "left", "right", "up", "down",
    ] {
        assert!(m.command(key).is_none(), "{key} retires with viewer owner");
    }
}

#[test]
fn clicking_backdrop_closes_fallback_modal_viewer() {
    let _lock = TEST_LOCK.lock().unwrap();
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (mut core, mut m) = core::<Compact>(&runtime);
    core.set_viewport(nsh_core::Size::new(Points(1280.0), Points(900.0)));
    m.collect(&mut core);
    m.pump(&mut core, |m| m.images.len() == 1);
    let trigger = *m
        .labels
        .iter()
        .find(|(_, s)| s.contains("Open image · real image"))
        .unwrap()
        .0;
    m.press(&mut core, trigger);
    m.pump(&mut core, |m| {
        m.images.len() == 2 && m.ids.contains_key("image-viewer-backdrop")
    });
    assert_eq!(m.modals.len(), 1);
    let backdrop = m.ids["image-viewer-backdrop"];
    m.press(&mut core, backdrop);
    m.collect(&mut core);
    assert!(m.modals.is_empty());
    assert_eq!(m.images.len(), 1);
}

#[component]
fn WideScreenshot() -> impl IntoElement {
    preview(1564, 122)
}
#[component]
fn Portrait() -> impl IntoElement {
    preview(300, 1200)
}
#[component]
fn Tiny() -> impl IntoElement {
    preview(24, 16)
}
#[component]
fn Oriented() -> impl IntoElement {
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode_image(&image::RgbImage::from_pixel(
            1200,
            300,
            image::Rgb([10, 20, 30]),
        ))
        .unwrap();
    // Encoded landscape, EXIF orientation 6: admitted pixels are portrait.
    let exif = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
    let mut bytes = jpeg[..2].to_vec();
    bytes.extend_from_slice(&[0xff, 0xe1]);
    bytes.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
    bytes.extend_from_slice(exif);
    bytes.extend_from_slice(&jpeg[2..]);
    mount_viewer(
        "oriented-size-test",
        ImageRequest::new(bytes.into(), "image/jpeg", "oriented image"),
        labels,
        || {},
    )
}
fn preview(width: u32, height: u32) -> AnyElement {
    mount_viewer(
        "source-size-test",
        ImageRequest::new(
            super::super::super::super::tests::png(width, height).into(),
            "image/png",
            "source-size image",
        ),
        labels,
        || {},
    )
}

#[test]
fn screenshot_portrait_tiny_and_small_viewport_start_moderate_and_stay_unclipped() {
    let _lock = TEST_LOCK.lock().unwrap();
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    check_source::<WideScreenshot>(&runtime, (1564.0, 122.0));
    check_source::<Portrait>(&runtime, (300.0, 1200.0));
    check_source::<Tiny>(&runtime, (24.0, 16.0));
    check_source::<Oriented>(&runtime, (300.0, 1200.0));
}

fn check_source<C: nsh_core::element::Component<Props = ()>>(
    runtime: &Runtime,
    source: (f32, f32),
) {
    let (mut core, mut m) = core::<C>(runtime);
    core.set_viewport(nsh_core::Size::new(Points(1280.0), Points(900.0)));
    m.collect(&mut core);
    m.pump(&mut core, |m| m.images.len() == 1);
    let full = *m.images.keys().next().unwrap();
    let canvas = m.ids["image-viewer-canvas"];
    let canvas_frame = m.frames[&canvas];
    let image_frame = m.frames[&full];
    assert_eq!(
        m.png(full).dimensions(),
        (source.0 as u32, source.1 as u32),
        "oriented pixel facts"
    );
    assert_eq!(
        canvas_frame.size,
        nsh_core::Size::new(Points(1280.0), Points(900.0))
    );
    assert!(image_frame.size.width.0 <= source.0 && image_frame.size.height.0 <= source.1);
    assert!(image_frame.size.width.0 <= 880.0 + 0.01 && image_frame.size.height.0 <= 640.0 + 0.01);
    if source.0 == 1564.0 {
        assert_eq!(image_frame.size.width.0, 880.0);
    } else if source.1 == 1200.0 {
        assert_eq!(image_frame.size.height.0, 640.0);
    } else {
        assert_eq!(
            (image_frame.size.width.0, image_frame.size.height.0),
            source
        );
    }
    m.key(&mut core, "plus");
    assert!(m.frames[&full].size.width.0 > image_frame.size.width.0);
    m.key(&mut core, "0");
    for viewport in [(320.0, 480.0), (240.0, 200.0)] {
        core.set_viewport(nsh_core::Size::new(Points(viewport.0), Points(viewport.1)));
        m.collect(&mut core);
        let canvas_frame = m.frames[&canvas];
        let resized = m.frames[&full];
        assert_eq!(
            canvas_frame.size,
            nsh_core::Size::new(Points(viewport.0), Points(viewport.1))
        );
        assert!(
            resized.size.width.0 <= viewport.0 * 0.72 + 1.0,
            "source={source:?} viewport={viewport:?} resized={resized:?}"
        );
        assert!(
            resized.size.height.0 <= viewport.1 * 0.72 + 1.0,
            "source={source:?} viewport={viewport:?} resized={resized:?}"
        );
        assert_eq!(m.images.len(), 1);
        assert!(m.images.contains_key(&full), "resize retains decoded node");
    }
    drop(core);
}
