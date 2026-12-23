use std::collections::HashMap;

use nsh_core::{EventKind, EventPayload, Point, Size, element::Scrollable};

use super::*;

#[component]
fn QuietScrollFixture() -> impl IntoElement {
    let offset = signal(0.0);
    view()
        .flex_col()
        .w(px(240.0))
        .h(px(140.0))
        .child(text(move || format!("offset:{}", offset.get())))
        .child(
            quiet_scroll()
                .h(px(100.0))
                .w_full()
                .on_scroll(move |event: &nsh_core::element::ScrollEvent| {
                    offset.set(event.offset.y.0)
                })
                .child(
                    view().flex_col().h(px(600.0)).flex_shrink_0().child(
                        nsh_base::button()
                            .accessibility_label("scroll target")
                            .child(text("Retained target")),
                    ),
                ),
        )
}
#[test]
fn quiet_scroll_hides_only_chrome_and_retains_scroll_focus_stops_and_accessibility() {
    let mut core = Core::new(ApproxTextEngine, Size::new(Points(240.0), Points(140.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<QuietScrollFixture>(|| ()));
    let mut scroll = None;
    let mut target = None;
    let mut target_props = None;
    let mut event_masks = HashMap::new();
    for item in core.commit().unwrap().items {
        match item {
            MountItem::ScrollConfig {
                id,
                scrollbar_visible,
                horizontal,
                ..
            } => {
                assert!(!scrollbar_visible);
                assert!(!horizontal);
                scroll = Some(id);
            }
            MountItem::ViewProps { id, props }
                if props.accessibility.label.as_deref() == Some("scroll target") =>
            {
                assert_eq!(
                    props.accessibility.role,
                    nsh_core::AccessibilityRole::Button
                );
                target = Some(id);
                target_props = Some(props);
            }
            MountItem::Events { id, events } => {
                event_masks.insert(id, events);
            }
            _ => {}
        }
    }
    let scroll = scroll.unwrap();
    let target = target.unwrap();
    assert!(
        target_props
            .unwrap()
            .focus_stop(event_masks[&target].contains(EventKind::Press)),
        "button remains a real keyboard focus stop"
    );
    let (_, content, viewport, _) = core.scroll_listener(scroll).unwrap();
    assert!(
        content.height.0 > viewport.height.0,
        "content remains scrollable"
    );
    let before = core.measure(target).unwrap().page.y.0;
    let offset = Point::new(Points(0.0), Points(80.0));
    core.set_scroll_offset(scroll, offset, 0);
    assert!(core.component_event(scroll, EventKind::Scroll, &EventPayload::Scroll(offset)));
    let after = core.measure(target).unwrap().page.y.0;
    assert_eq!(
        before - after,
        80.0,
        "real scroll host applies native offset"
    );
    assert!(
        core.commit()
            .unwrap()
            .items
            .into_iter()
            .any(|item| matches!(item, MountItem::Text { text, .. } if text.text == "offset:80"))
    );
    assert!(
        core.measure(target).is_some(),
        "scrolling never replaces accessible content"
    );
}
