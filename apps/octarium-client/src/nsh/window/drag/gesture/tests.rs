//! Candidate rectangles, not guessed halves, determine native drop previews.

mod mounted;

use octarium_ui_window::dock::tiling::Axis;

use crate::nsh::window::drag::{gesture::*, tests::run};

fn capture_with_geometry(state: &ViewState, item: TabItem, size: (f32, f32)) -> Capture {
    let mut capture = state.capture_tab_drag(item).unwrap();
    capture.geometry = Some(Geometry {
        projection: capture
            .topology
            .display(size.0, size.1, 6.0, dimension::SPLIT_PANE_MIN),
        size,
        gap: 6.0,
    });
    capture
}

#[test]
fn every_edge_preview_is_the_exact_admitted_candidate_rectangle() {
    run(|state, a, _| {
        let capture = capture_with_geometry(
            &state,
            octarium_ui_sessions::window::identity::item(&a),
            (1600.0, 1200.0),
        );
        for (edge, point) in [
            (Edge::Left, (1.0, 600.0)),
            (Edge::Right, (1599.0, 600.0)),
            (Edge::Top, (800.0, 39.0)),
            (Edge::Bottom, (800.0, 1199.0)),
        ] {
            let preview = target_at(&capture, point, &MeasuredTabs::default())
                .expect("visible edge must offer a split");
            assert_eq!(preview.edge, Some(edge));
            let (tree, moved) = capture.proposal(LeafId(0), edge).unwrap();
            let projection = tree.project(1600.0, 1200.0, 6.0, dimension::SPLIT_PANE_MIN);
            assert_eq!(
                preview.rect,
                projection
                    .leaves
                    .iter()
                    .find(|(id, _)| *id == moved)
                    .unwrap()
                    .1
            );
            assert!(capture.can_drop(LeafId(0), edge));
        }
        for point in [(800.0, 600.0), (-1.0, 600.0), (1601.0, 600.0)] {
            assert!(
                target_at(&capture, point, &MeasuredTabs::default()).is_none(),
                "same-pane centre and outside must cancel"
            );
        }
    });
}

#[test]
fn minimum_extent_is_enforced_in_both_axes_without_changing_the_tree() {
    for (size, edge) in [((725.0, 1200.0), Edge::Left), ((1600.0, 725.0), Edge::Top)] {
        run(|state, a, _| {
            let before = state.topology.get_untracked();
            let capture = capture_with_geometry(
                &state,
                octarium_ui_sessions::window::identity::item(&a),
                size,
            );
            assert!(!capture.can_drop(LeafId(0), edge));
            assert!(capture.proposal(LeafId(0), edge).is_none());
            assert_eq!(state.topology.get_untracked(), before);
        });
    }
}

#[test]
fn collapsed_projection_and_nonfinite_extent_never_admit_a_hidden_desktop_split() {
    run(|state, a, _| {
        state.split_leaf(Axis::Horizontal).unwrap();
        for size in [(500.0, 800.0), (f32::NAN, 800.0), (1600.0, f32::INFINITY)] {
            let capture = capture_with_geometry(
                &state.for_leaf(0),
                octarium_ui_sessions::window::identity::item(&a.clone()),
                size,
            );
            assert!(!capture.can_drop(LeafId(0), Edge::Top));
        }
    });
}

#[test]
fn relocating_a_pane_previews_its_expanded_candidate_not_half_the_old_target() {
    run(|state, _, _| {
        let target = state.split_leaf(Axis::Horizontal).unwrap();
        let mut capture = state.for_leaf(0).capture_pane_drag().unwrap();
        capture.geometry = Some(Geometry {
            projection: capture
                .topology
                .display(1600.0, 1200.0, 6.0, dimension::SPLIT_PANE_MIN),
            size: (1600.0, 1200.0),
            gap: 6.0,
        });
        let preview = target_at(&capture, (1200.0, 39.0), &MeasuredTabs::default()).unwrap();
        assert_eq!((preview.target, preview.edge), (target, Some(Edge::Top)));
        assert_eq!(preview.rect.width, 1600.0);
        assert_eq!(preview.rect.height, 597.0);
        assert_eq!(capture.topology.leaves().len(), 2);
    });
}
