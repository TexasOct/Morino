//! Placement regressions; physical pointer/IME acceptance is separate.
use crate::nsh::window::feature_states;

mod owner_lifetime;
mod transfer;

use nsh_core::element::reactive::{Runtime, create_root};
use octarium_api::{BackendId, SessionKey, WorkspaceKey};
use octarium_domain::{SessionId, workspace::WorkspaceId};
use octarium_ui_git::{reader::GitScope, view::git::tiled::GitTile};
use octarium_ui_sessions::reading::row::{RowRecord, SessionRow};
use octarium_ui_window::dock::tiling::Axis;

use crate::nsh::window::{closing::ClosePhase, drag::*};

pub(super) fn run(test: impl FnOnce(ViewState, SessionKey, SessionKey)) {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, state) = create_root(|| {
        let state = ViewState::fixture_unavailable();
        crate::nsh::window::states::mount_test_window(&state);
        state
    });
    let (state, a, b) = populate(state);
    test(state, a, b);
    owner.dispose();
}

pub(in crate::nsh) fn populate(state: ViewState) -> (ViewState, SessionKey, SessionKey) {
    let workspace = WorkspaceKey {
        backend: BackendId::parse("tab-drag").unwrap(),
        workspace: WorkspaceId::parse("one").unwrap(),
    };
    let row = |name: &str| {
        SessionRow::from_record(RowRecord {
            reading_namespace: 0,
            key: SessionKey {
                workspace: workspace.clone(),
                session: SessionId::new(name),
            },
            title: name.into(),
            state: octarium_domain::RuntimeState::Dormant,
            revision: 1,
            generation: Some(1),
            incarnation: Some(1),
            transcript: Default::default(),
            composer: Default::default(),
            completion: Default::default(),
            agent: Default::default(),
            session_settings: Default::default(),
            subagents: Default::default(),
            stop: Default::default(),
            queue: Default::default(),
            recovery_status: String::new(),
            permissions: Vec::new(),
            permission_timeout: None,
            history_error: None,
        })
    };
    let (a, b) = (row("a"), row("b"));
    state.model.update(|model| model.selected = Some(workspace));
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| {
            store.rows = vec![a.clone(), b.clone()];
        });
    }
    state.for_leaf(0).select_session(a.key.clone());
    state.for_leaf(0).select_session(b.key.clone());
    (state, a.key.clone(), b.key.clone())
}

#[test]
fn tab_drop_moves_only_captured_session_and_preserves_host_and_sibling() {
    for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        for move_selected in [false, true] {
            run(|state, a, b| {
                let moved = if move_selected { b.clone() } else { a.clone() };
                let sibling = if move_selected { a } else { b };
                let host = state
                    .session_hosts()
                    .into_iter()
                    .find(|h| h.id.key == moved)
                    .unwrap();
                let capture = state
                    .for_leaf(0)
                    .capture_tab_drag(octarium_ui_sessions::window::identity::item(&moved.clone()))
                    .unwrap();
                let target = state
                    .drop_tab_at(&capture, LeafId(0), edge)
                    .expect("captured tab must move to a new leaf");
                assert_eq!(
                    Pane::new(&state.for_leaf(0)).items().get(),
                    vec![octarium_ui_sessions::window::identity::item(
                        &sibling.clone()
                    )]
                );
                assert_eq!(
                    Pane::new(&state.for_leaf(target.0)).items().get(),
                    vec![octarium_ui_sessions::window::identity::item(&moved.clone())]
                );
                assert_eq!(state.for_leaf(target.0).selected.get(), Some(moved));
                assert_eq!(
                    state.for_leaf(target.0).selected_host().unwrap().id,
                    host.id
                );
                assert!(host.live());
                assert_eq!(state.session_hosts().len(), 2);
                assert!(state.closes.get().requests.is_empty());
                assert_eq!(state.topology.get().leaves().len(), 2);
            });
        }
    }
}

#[test]
fn singleton_tab_moves_its_pane_without_leaving_an_empty_source() {
    run(|state, a, _| {
        let leaf = state.for_leaf(0);
        let capture = leaf
            .capture_tab_drag(octarium_ui_sessions::window::identity::item(&a))
            .unwrap();
        let target = state.drop_tab_at(&capture, LeafId(0), Edge::Right).unwrap();
        let last = Pane::new(&leaf).items().get()[0].clone();
        let capture = leaf.capture_tab_drag(last).unwrap();
        state.drop_tab_at(&capture, target, Edge::Bottom).unwrap();
        assert!(state.topology.get().contains(LeafId(0)));
        assert_eq!(Pane::new(&leaf).items().get().len(), 1);
        assert!(Pane::new(&leaf).selected().get().is_some());
        assert_eq!(state.topology.get().leaves().len(), 2);
        assert!(state.closes.get().requests.is_empty());
    });
}

#[test]
fn stale_or_locked_tab_drop_does_not_split_or_move_anything() {
    for mode in 0..8 {
        run(|state, a, _| {
            let leaf = state.for_leaf(0);
            let capture = leaf
                .capture_tab_drag(octarium_ui_sessions::window::identity::item(&a.clone()))
                .unwrap();
            match mode {
                0 => {
                    state.split_leaf(Axis::Vertical);
                }
                1 => {
                    state.model.update(|m| m.request += 1);
                }
                2 => {
                    if let Some(signal) = feature_states().sessions_store() {
                        signal.update(|store| {
                            store.rows[0].incarnation = Some(2);
                        });
                    }
                }
                3 => {
                    feature_states().files().window().composing.set(true);
                }
                _ => {
                    Pane::new(&leaf).close(&octarium_ui_sessions::window::identity::item(&a));
                    state.closes.update(|q| {
                        q.requests[0].phase = match mode {
                            4 => ClosePhase::Confirming,
                            5 => ClosePhase::Pending,
                            6 => ClosePhase::Unknown("original outcome".into()),
                            _ => ClosePhase::Failed("refused".into()),
                        }
                    });
                }
            }
            let tree = state.topology.get();
            let placements = state.placements.get();
            assert_eq!(state.drop_tab_at(&capture, LeafId(0), Edge::Right), None);
            assert_eq!(state.topology.get(), tree);
            assert!(state.placements.get() == placements);
        });
    }
}

#[test]
fn whole_pane_capture_rejects_a_changed_unselected_session() {
    run(|state, _, _| {
        let target = state.split_leaf(Axis::Horizontal).unwrap();
        let capture = state.for_leaf(0).capture_pane_drag().unwrap();
        let tree = state.topology.get();
        let placements = state.placements.get();
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows[0].generation = Some(2);
            });
        }
        assert_eq!(state.drop_tab_at(&capture, target, Edge::Bottom), None);
        assert_eq!(state.topology.get(), tree);
        assert!(state.placements.get() == placements);
    });
}

#[test]
fn moving_a_whole_pane_preserves_all_tabs_and_leaf_ids() {
    run(|state, a, b| {
        let other = state.split_leaf(Axis::Horizontal).unwrap();
        let before = state.placements.get();
        let source = state.for_leaf(0);
        let capture = source.capture_pane_drag().unwrap();
        assert_eq!(
            state.drop_tab_at(&capture, other, Edge::Bottom),
            Some(LeafId(0))
        );
        assert!(state.placements.get() == before);
        assert_eq!(
            Pane::new(&source).items().get(),
            vec![
                octarium_ui_sessions::window::identity::item(&a),
                octarium_ui_sessions::window::identity::item(&b)
            ]
        );
        assert_eq!(state.topology.get().leaves(), vec![other, LeafId(0)]);
    });
}

#[test]
fn a_git_window_tab_is_a_draggable_dock_resource() {
    run(|state, _, _| {
        let workspace = state.model.with_untracked(|m| m.selected.clone().unwrap());
        let request = state.model.with_untracked(|m| m.request);
        let item = octarium_ui_git::kernel::item(
            GitTile {
                scope: GitScope {
                    workspace,
                    request,
                    incarnation: 1,
                },
                target: None,
            }
            .into(),
        );
        let neighbour = state.split_leaf(Axis::Horizontal).unwrap();
        let pane = Pane::new(&state.for_leaf(0));
        pane.open(item.clone());
        assert!(pane.items().with(|items| items.contains(&item)));
        // A Git window owns no backend resource, but it is placed like any other
        // dock tab: capture, split and drop carry the same tab.
        let capture = state
            .for_leaf(0)
            .capture_tab_drag(item.clone())
            .expect("a Git tab is a draggable dock resource");
        let destination = state
            .drop_tab_at(&capture, neighbour, Edge::Bottom)
            .expect("a captured Git tab splits the target pane");
        eprintln!(
            "destination={:?} source={:?} sel0={:?} seldest={:?}",
            destination,
            capture.source,
            state.for_leaf(0).selected.get_untracked(),
            state.for_leaf(destination.0).selected.get_untracked()
        );
        assert_eq!(
            Pane::new(&state.for_leaf(destination.0)).items().get(),
            vec![item.clone()]
        );
        assert!(
            !Pane::new(&state.for_leaf(0))
                .items()
                .with(|items| items.contains(&item))
        );
    });
}
