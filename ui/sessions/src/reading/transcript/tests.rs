use std::time::Instant;

use octarium_ui_kit::style::MobileSurface;

use super::scroll::{TailScroll, disclosure_scroll_target, should_pause_follow_on_upward_move};

#[test]
fn upward_reveal_compensation_follows_pending_growth_and_yields_to_user_scroll() {
    // First frame: no pending target yet.
    assert_eq!(disclosure_scroll_target(0.0, f32::NAN, 12.0), 12.0);
    // The layout ran ahead of the Scroll callback; keep accumulating.
    assert_eq!(disclosure_scroll_target(0.0, 12.0, 12.0), 24.0);
    // A user scroll below the pending target restarts from what they see.
    assert_eq!(disclosure_scroll_target(90.0, 12.0, 6.0), 96.0);
    // A large upward move cancels the pending assumption.
    assert_eq!(disclosure_scroll_target(0.0, 90.0, 6.0), 6.0);
    // A frame may lead the live range; the platform clamps and the pending
    // target catches up when the taller layout arrives.
    assert_eq!(disclosure_scroll_target(290.0, 290.0, 20.0), 310.0);
}

#[test]
fn tail_scroll_retries_shrink_clamps_without_user_input_and_yields_to_user_input() {
    // Requested tail scroll hit a negative clamp without user input: stay auto and retry.
    let (state, auto, retry) =
        TailScroll::Requested.report(Instant::now(), 48.0, -32.0, false, false);
    assert!(auto);
    assert!(retry);
    assert!(matches!(state, TailScroll::Settling { retries: 1, .. }));

    // Up to 4 retries are permitted inside the 250ms settling window.
    let mut cur = state;
    for expected_retries in 2..=4 {
        let (next, auto, retry) = cur.report(Instant::now(), 36.0, -12.0, false, false);
        assert!(auto);
        assert!(retry);
        assert!(matches!(
            next,
            TailScroll::Settling { retries, .. } if retries == expected_retries
        ));
        cur = next;
    }
    let (capped, auto, retry) = cur.report(Instant::now(), 36.0, -4.0, false, false);
    assert!(auto);
    assert!(!retry);
    assert!(matches!(capped, TailScroll::Settling { retries: 4, .. }));

    // Explicit user input immediately aborts tail settling.
    let (aborted, auto, retry) = capped.report(Instant::now(), 36.0, -10.0, false, true);
    assert!(!auto);
    assert!(!retry);
    assert!(matches!(aborted, TailScroll::Idle));
}

#[test]
fn upward_user_move_pauses_follow_only_outside_programmatic_scrolls() {
    assert!(should_pause_follow_on_upward_move(true, 0));
    assert!(!should_pause_follow_on_upward_move(true, 1));
    assert!(!should_pause_follow_on_upward_move(false, 0));
}

#[test]
fn mobile_transcript_adds_4pt_horizontal_padding_inside_composer_column() {
    use std::collections::HashMap;

    use nsh_core::{ApproxTextEngine, Core, MountItem, element::Root, prelude::*};

    #[component]
    fn MobileColumns() -> impl IntoElement {
        provide_context(MobileSurface(computed(|| true)));
        view()
            .flex_col()
            .w_full()
            .child(super::transcript_column().child(view().w_full().h(px(20.0)).test_id("stream")))
            .child(
                crate::composer::view::composer_column()
                    .child(view().w_full().h(px(20.0)).test_id("composer")),
            )
    }

    for width in [390.0, 820.0] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(width), Points(900.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<MobileColumns>(|| ()));
        let mut ids = HashMap::new();
        let mut frames = HashMap::new();
        for _ in 0..4 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            if let Some(name) = props.test_id.as_deref() {
                                ids.insert(name.to_owned(), id);
                            }
                        }
                        MountItem::Frame { id, frame } => {
                            frames.insert(id, frame);
                        }
                        _ => {}
                    }
                }
            }
        }
        let stream = frames[&ids["stream"]];
        let composer = frames[&ids["composer"]];
        assert_eq!(stream.origin.x.0, composer.origin.x.0 + 4.0);
        assert_eq!(stream.size.width.0, composer.size.width.0 - 8.0);
        assert_eq!(
            stream.size.width.0,
            width.min(crate::style::dimension::COMPOSER_MAX)
                - 2.0 * crate::style::space::MOBILE_TRANSCRIPT_X
        );
    }
}
