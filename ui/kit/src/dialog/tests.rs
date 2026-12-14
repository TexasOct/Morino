//! A dialog card is capped by the window it is drawn in. A host that draws it in
//! a window of its own reports *that* window instead, and a share of it is no cap.
use std::collections::HashMap;

use nsh_core::{
    ApproxTextEngine, Core, MountItem, NodeId, Size,
    element::{Root, component},
};

use super::*;

#[component]
fn CardFixture() -> impl IntoElement {
    card(400.0).label("dialog card").child(text("A dialog"))
}

/// Mounts the card with `window` as the platform's report of the window the app
/// is drawn in, and returns the card's frame.
fn card_frame(window: Size<Points>) -> nsh_core::Bounds<Points> {
    let mut core = Core::new(ApproxTextEngine, Size::new(px(800.0), px(600.0)));
    core.set_environment(nsh_core::element::Environment {
        window,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<CardFixture>(|| ()));
    let mut card = None;
    let mut frames = HashMap::<NodeId, nsh_core::Bounds<Points>>::new();
    for _ in 0..8 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            match item {
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some("dialog card") =>
                {
                    card = Some(id);
                }
                MountItem::Frame { id, frame } => {
                    frames.insert(id, frame);
                }
                _ => {}
            }
        }
    }
    frames[&card.expect("the card mounts")]
}

#[test]
fn a_dialog_card_keeps_its_width_when_the_host_reports_a_runner_window() {
    let window = card_frame(Size::new(px(800.0), px(600.0)));
    assert!(
        (window.size.width.0 - 400.0).abs() <= 0.5,
        "the card takes its own width in a real window: {window:?}"
    );
    // The GPUI Fast host draws the app in a window root of its own and reports
    // its invisible 1 × 1 point runner window as the viewport instead.
    let runner = card_frame(Size::new(px(1.0), px(1.0)));
    assert!(
        (runner.size.width.0 - 400.0).abs() <= 0.5,
        "a report that cannot hold the card must not squeeze it: {runner:?}"
    );
}
