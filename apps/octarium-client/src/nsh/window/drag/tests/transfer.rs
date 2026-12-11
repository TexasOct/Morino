use crate::nsh::window::drag::{tests::run, *};

#[test]
fn empty_leaf_cannot_start_a_pane_drag() {
    run(|state, a, _| {
        state.placements.update(|p| {
            p.destinations
                .remove(&(a.workspace.clone(), state.leaf_id()));
        });
        state.selected.set(None);
        assert!(state.capture_pane_drag().is_none());
    });
}

#[test]
fn merging_singleton_collapses_only_structure_and_preserves_native_hosts() {
    run(|state, a, b| {
        let capture = state
            .capture_tab_drag(octarium_ui_sessions::window::identity::item(&a.clone()))
            .unwrap();
        let target = state.drop_tab_at(&capture, LeafId(0), Edge::Right).unwrap();
        let capture = state
            .for_leaf(target.0)
            .capture_tab_drag(octarium_ui_sessions::window::identity::item(&a.clone()))
            .unwrap();
        assert_eq!(
            state.drop_tab_to(&capture, LeafId(0), None, Some(0)),
            Some(LeafId(0))
        );
        assert_eq!(state.topology.get().leaves(), vec![LeafId(0)]);
        assert_eq!(
            Pane::new(&state).items().get(),
            vec![
                octarium_ui_sessions::window::identity::item(&a),
                octarium_ui_sessions::window::identity::item(&b)
            ]
        );
        assert_eq!(state.session_hosts().len(), 2);
        assert!(state.closes.get().requests.is_empty());
    });
}

#[test]
fn same_header_reorder_preserves_selection_and_resource_identity() {
    run(|state, a, b| {
        let resources = state.placements.get().resources;
        let capture = state
            .capture_tab_drag(octarium_ui_sessions::window::identity::item(&b.clone()))
            .unwrap();
        state
            .drop_tab_to(&capture, LeafId(0), None, Some(0))
            .unwrap();
        assert_eq!(
            Pane::new(&state).items().get(),
            vec![
                octarium_ui_sessions::window::identity::item(&b.clone()),
                octarium_ui_sessions::window::identity::item(&a)
            ]
        );
        assert_eq!(
            Pane::new(&state).selected().get(),
            Some(octarium_ui_sessions::window::identity::item(&b))
        );
        assert_eq!(state.placements.get().resources, resources);
    });
}

#[test]
fn workspace_with_one_tab_cannot_split_at_any_edge() {
    run(|state, a, _| {
        state.placements.update(|p| {
            p.destinations.values_mut().for_each(|d| {
                d.items
                    .retain(|i| i == &octarium_ui_sessions::window::identity::item(&a.clone()));
                d.selected = Some(octarium_ui_sessions::window::identity::item(&a.clone()));
            })
        });
        state.selected.set(Some(a.clone()));
        let capture = state
            .capture_tab_drag(octarium_ui_sessions::window::identity::item(&a))
            .unwrap();
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            assert!(state.drop_tab_at(&capture, LeafId(0), edge).is_none());
        }
        assert_eq!(state.topology.get().leaves().len(), 1);
    });
}
