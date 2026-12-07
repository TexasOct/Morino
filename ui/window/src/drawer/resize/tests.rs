use nsh_core::{
    ApproxTextEngine, Core, MountItem, Size, element::Root, platform::InputModality,
    tailwind::state::FOCUSED,
};

use super::*;

const LEFT: ResizeLimits = ResizeLimits::new(180.0, 360.0);
const RIGHT: ResizeLimits = ResizeLimits::new(210.0, 480.0);

#[test]
fn live_drag_is_relative_to_press_and_commits_only_on_end() {
    let mut resize = ResizeState::default();
    resize.begin(240.0);
    resize.moved(20.0, DrawerSide::Left, LEFT);
    resize.moved(30.0, DrawerSide::Left, LEFT);
    assert_eq!(resize.wanted(), Some(270.0));
    assert_eq!(resize.desired, None);
    resize.finish(30.0, DrawerSide::Left, LEFT, true);
    assert_eq!(resize.desired, Some(270.0));
    assert_eq!(resize.origin, None);
    assert_eq!(resize.live, None);
}
#[test]
fn composition_starting_mid_drag_freezes_the_last_admitted_width() {
    for (side, limits) in [(DrawerSide::Left, LEFT), (DrawerSide::Right, RIGHT)] {
        let mut resize = ResizeState::default();
        resize.begin(260.0);
        resize.moved(20.0, side, limits);
        let before = resize.wanted();
        resize.finish(120.0, side, limits, false);
        assert_eq!(resize.wanted(), before);
        assert_eq!(resize.desired, before);
        assert_eq!(resize.origin, None);
    }
}

#[test]
fn right_drawer_reverses_offset_and_rejects_invalid_geometry() {
    let mut resize = ResizeState::default();
    resize.begin(285.0);
    resize.moved(-40.0, DrawerSide::Right, RIGHT);
    assert_eq!(resize.wanted(), Some(325.0));
    resize.moved(f32::NAN, DrawerSide::Right, RIGHT);
    assert_eq!(resize.wanted(), Some(325.0));
    resize.finish(-1000.0, DrawerSide::Right, RIGHT, true);
    assert_eq!(resize.desired, Some(RIGHT.max()));
    resize.step(210.0, -10.0, RIGHT);
    assert_eq!(resize.desired, Some(RIGHT.min()));
}

#[component]
fn FocusFixture() -> impl IntoElement {
    view()
        .relative()
        .w(px(240.0))
        .h(px(320.0))
        .child(resize_grip(
            DrawerSide::Left,
            signal(ResizeState::default()),
            computed(|| 240.0),
            LEFT,
            computed(|| false),
            || "Resize drawer".into(),
        ))
}

#[test]
fn keyboard_focus_outlines_only_the_short_grip_and_pointer_focus_has_no_ring() {
    let mut core = Core::new(ApproxTextEngine, Size::new(px(280.0), px(340.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<FocusFixture>(|| ()));
    let mut host = None;
    for _ in 0..8 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            if let MountItem::ViewProps { id, props } = item
                && props.accessibility.label.as_deref() == Some("Resize drawer")
            {
                host = Some(id);
            }
        }
    }
    let host = host.expect("adjustable drawer target");
    let target = core.measure(host).unwrap();
    assert_eq!(target.frame.size.height, px(320.0));
    assert_eq!(target.frame.size.width, px(dimension::DRAWER_RESIZE_TARGET));

    core.set_input_modality(InputModality::Pointer);
    core.set_states(host, FOCUSED);
    assert!(
        core.commit()
            .into_iter()
            .flat_map(|batch| batch.items)
            .all(|item| {
                !matches!(item, MountItem::ViewStyle { style, .. } if style.outline.width.0 > 0.0)
            })
    );

    core.set_input_modality(InputModality::Keyboard);
    let batch = core
        .commit()
        .expect("keyboard focus changes the short grip");
    let outlined: Vec<_> = batch
        .items
        .into_iter()
        .filter_map(|item| match item {
            MountItem::ViewStyle { id, style } if style.outline.width.0 > 0.0 => Some(id),
            _ => None,
        })
        .collect();
    assert_eq!(outlined.len(), 1);
    assert_ne!(
        outlined[0], host,
        "the full-height target must not get a ring"
    );
    let grip = core.measure(outlined[0]).unwrap();
    assert_eq!(grip.frame.size.height, px(24.0));
    assert!((grip.page.y.0 + 12.0 - (target.page.y.0 + 160.0)).abs() <= 0.5);
}
