#[cfg(test)]
mod tests {
    use nsh_platform_gpui::gpui::{Bounds, point, px, size};

    use crate::nsh::framework::gpui::native::placement::Placement;

    #[test]
    fn repeated_placement_is_noop_but_scale_and_size_changes_apply() {
        let logical = Bounds::new(point(px(10.), px(20.)), size(px(300.), px(200.)));
        let mut p = Placement::default();
        assert!(p.bounds_changed(logical.to_device_pixels(1.)));
        assert!(p.size_changed([300., 200.]));
        for _ in 0..1000 {
            assert!(!p.bounds_changed(logical.to_device_pixels(1.)));
            assert!(!p.size_changed([300., 200.]));
        }
        assert!(p.bounds_changed(logical.to_device_pixels(2.)));
        assert!(
            p.size_changed([300., 200.]),
            "parent update requires child-frame correction"
        );
        assert!(!p.size_changed([300., 200.]));
        assert!(p.size_changed([301., 200.]));
    }

    #[test]
    fn fractional_scale_transition_reapplies_child_frame_even_while_hidden() {
        let logical = Bounds::new(point(px(0.), px(0.)), size(px(300.3), px(200.3)));
        let requested = [300.3, 200.3];
        let mut p = Placement::default();
        // Mirrors Host ordering: parent bounds first, then child frame, then
        // visibility. Parent autoresizing can mutate the child in between.
        for scale in [1., 2., 1.] {
            assert!(p.bounds_changed(logical.to_device_pixels(scale)));
            assert!(p.size_changed(requested));
            assert!(!p.bounds_changed(logical.to_device_pixels(scale)));
            assert!(!p.size_changed(requested));
        }
        assert!(p.visibility_changed(true));
        assert!(p.visibility_changed(false));
        assert!(p.bounds_changed(logical.to_device_pixels(2.)));
        assert!(p.size_changed(requested));
        assert!(p.visibility_changed(true));
        assert!(!p.bounds_changed(logical.to_device_pixels(2.)));
        assert!(!p.size_changed(requested));
    }

    #[test]
    fn lifecycle_ledger_distinguishes_wrapper_drop_from_deferred_removal() {
        use crate::nsh::framework::gpui::native::lifecycle::{Event, Ledger};
        let ledger = Ledger::default();
        for event in [
            Event::HostCreated,
            Event::SurfaceCreated,
            Event::HostDropped,
            Event::SurfaceDropped,
            Event::RemovalScheduled,
        ] {
            ledger.record(event);
        }
        assert_eq!(ledger.snapshot(), [1, 1, 1, 1, 1, 0, 0, 0]);
        ledger.record(Event::Removed);
        assert_eq!(ledger.snapshot(), [1, 1, 1, 1, 1, 1, 0, 0]);
        ledger.record(Event::RemoveFailed);
        ledger.record(Event::WindowUnavailable);
        assert_eq!(ledger.snapshot(), [1, 1, 1, 1, 1, 1, 1, 1]);
    }

    #[test]
    fn visibility_transitions_do_not_destroy_placement() {
        let mut p = Placement::default();
        assert!(!p.visibility_changed(false)); // New surfaces start hidden.
        assert!(p.visibility_changed(true));
        assert!(!p.visibility_changed(true));
        assert!(p.visibility_changed(false));
        assert!(!p.visibility_changed(false));
        assert!(p.visibility_changed(true));
    }
}
