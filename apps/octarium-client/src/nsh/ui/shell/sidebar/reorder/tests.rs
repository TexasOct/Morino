use std::{cell::RefCell, path::Path};

use nsh_core::{ApproxTextEngine, Core, element::Root};
use octarium_ui_store::ClientStore;

use super::*;
use crate::nsh::window::feature_states;
use crate::nsh::window::model::{Model, ProjectRow as RegistryProject};

fn project_id(path: &str) -> ProjectId {
    ProjectId::from_persisted_path(Path::new(path)).unwrap()
}

fn row_for(service: &ServiceId, request: u64, target: Target, title: &str) -> Row {
    Row {
        service: Some(service.clone()),
        request,
        target,
        occurrence: 0,
        title: title.into(),
        diagnostic: None,
        expanded: true,
        selected: false,
        summary: None,
        section_start: false,
    }
}

fn setup_state_with_projects() -> (
    tempfile::TempDir,
    ViewState,
    ServiceId,
    Vec<ProjectId>,
    Vec<Row>,
) {
    let dir = tempfile::tempdir().unwrap();
    let store = ClientStore::open_on(dir.path(), crate::async_runtime::runtime()).unwrap();
    let state = ViewState::fixture_unavailable();
    let _ = state.presentation.set(store);

    let (mut snapshot, _) = crate::runtime::tests::rename::model();
    let ws_a = snapshot.workspaces.pop().unwrap();
    let p_a = ws_a.project_id.clone();
    let p_b = project_id("/project-b");
    let p_c = project_id("/project-c");
    snapshot.projects = vec![
        RegistryProject {
            archived: false,
            id: p_a.clone(),
            title: "Project A".into(),
            version: None,
        },
        RegistryProject {
            archived: false,
            id: p_b.clone(),
            title: "Project B".into(),
            version: None,
        },
        RegistryProject {
            archived: false,
            id: p_c.clone(),
            title: "Project C".into(),
            version: None,
        },
    ];
    let mut ws_b = ws_a.clone();
    ws_b.project_id = p_b.clone();
    ws_b.key.workspace = octarium_domain::workspace::WorkspaceId::parse("ws-b").unwrap();
    snapshot.workspaces = vec![ws_a.clone(), ws_b.clone()];
    snapshot.connected = true;
    snapshot.registry_request = Some(snapshot.request);
    let service = snapshot.registry_service.clone().unwrap();
    let request = snapshot.request;
    state.model.set(Model::from(snapshot));

    let rows = vec![
        row_for(&service, request, Target::Project(p_a.clone()), "Project A"),
        row_for(
            &service,
            request,
            Target::Workspace(p_a.clone(), ws_a.key.clone()),
            "WS A",
        ),
        row_for(&service, request, Target::Project(p_b.clone()), "Project B"),
        row_for(
            &service,
            request,
            Target::Workspace(p_b.clone(), ws_b.key.clone()),
            "WS B",
        ),
        row_for(&service, request, Target::Project(p_c.clone()), "Project C"),
    ];

    (dir, state, service, vec![p_a, p_b, p_c], rows)
}

thread_local! {
    static TEST_FN: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

#[component]
fn Host() -> impl IntoElement {
    TEST_FN.with(|slot| {
        if let Some(f) = slot.borrow_mut().take() {
            f();
        }
    });
    view()
}

fn with_core_env(f: impl FnOnce() + 'static) {
    TEST_FN.with(|slot| *slot.borrow_mut() = Some(Box::new(f)));
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(300.0), Points(600.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<Host>(|| ()));
    let _ = core.commit();
}

fn point(y: f32) -> Point<Points> {
    Point::new(px(20.0), px(y))
}

fn context(state: &ViewState, rows: &[Row], index: usize) -> TriggerContext {
    let projected = signal(rows.to_vec());
    TriggerContext {
        state: state.clone(),
        row: signal(rows[index].clone()).read_only(),
        mode: signal(Mode::Projects),
        rows: computed(move || projected.get()),
        changed: signal(0),
        visible: computed(|| true),
    }
}

#[test]
fn target_index_and_displacement_match_mixed_project_heights() {
    // P0: [0, 80), P1: [80, 120), P2: [120, 220)
    let tops = vec![0.0, 80.0, 120.0];
    let bottoms = vec![80.0, 120.0, 220.0];
    let keys = vec![
        Target::Project(project_id("/a")),
        Target::Project(project_id("/b")),
        Target::Project(project_id("/c")),
    ];
    let geom = compute_geometry(&keys, tops, bottoms, None).unwrap();
    assert_eq!(geom.strides, vec![80.0, 40.0, 100.0]);
    assert_eq!(geom.midpoints, vec![40.0, 100.0, 170.0]);

    // Dragging P0 downward from header (y=15).
    assert_eq!(compute_target_index(0, 15.0, &geom.midpoints), 0);
    assert_eq!(compute_target_index(0, 99.0, &geom.midpoints), 0);
    assert_eq!(compute_target_index(0, 100.0, &geom.midpoints), 1);
    assert_eq!(compute_target_index(0, 169.0, &geom.midpoints), 1);
    assert_eq!(compute_target_index(0, 170.0, &geom.midpoints), 2);

    // When P0 moves to slot 2, P1 and P2 both shift up by P0's stride (80).
    assert_eq!(displacement(0, 2, 80.0, 1), -80.0);
    assert_eq!(displacement(0, 2, 80.0, 2), -80.0);
    assert_eq!(new_slot_top(0, 1, &geom.tops, &geom.strides), 40.0);
    assert_eq!(new_slot_top(0, 2, &geom.tops, &geom.strides), 140.0);

    // Dragging P2 upward from header (y=135): P0 and P1 shift down by +100.
    assert_eq!(compute_target_index(2, 135.0, &geom.midpoints), 2);
    assert_eq!(compute_target_index(2, 100.0, &geom.midpoints), 1);
    assert_eq!(compute_target_index(2, 40.0, &geom.midpoints), 0);
    assert_eq!(displacement(2, 0, 100.0, 0), 100.0);
    assert_eq!(displacement(2, 0, 100.0, 1), 100.0);
    assert_eq!(new_slot_top(2, 0, &geom.tops, &geom.strides), 0.0);
    assert_eq!(new_slot_top(2, 1, &geom.tops, &geom.strides), 80.0);
}

#[test]
fn project_drag_displaces_siblings_animates_them_and_persists_drop() {
    with_core_env(|| {
        let (_dir, state, service, projects, rows) = setup_state_with_projects();
        let targets = Targets::default();
        let cx = context(&state, &rows, 0);
        let changed = cx.changed;
        let row_signals: Vec<_> = rows.iter().cloned().map(signal).collect();

        // Start dragging Project A (index 0) at y = 14.0.
        let flight =
            DragFlight::begin(1, &state, &rows[0], Mode::Projects, &rows, point(14.0)).unwrap();
        *targets.drag.flight.borrow_mut() = Some(flight);
        targets.drag.sequence.set(1);

        // Project A block: [0, 80), Project B block: [80, 160), Project C block: [160, 192).
        targets.measured(
            1,
            vec![0.0, 80.0, 160.0],
            vec![80.0, 160.0, 192.0],
            None,
            &cx,
        );

        // Move past Project B's midpoint (120.0), before Project C's midpoint (176.0).
        targets.move_drag(point(130.0));
        // Project A header and its child workspace both follow pointer delta (130 - 14 = 116).
        assert_eq!(targets.row_offset_y(row_signals[0].read_only()), 116.0);
        assert_eq!(targets.row_offset_y(row_signals[1].read_only()), 116.0);
        assert!(targets.is_dragged(row_signals[0].read_only()));
        assert!(targets.is_drag_handle(row_signals[0].read_only()));
        assert!(targets.is_dragged(row_signals[1].read_only()));
        assert!(!targets.is_drag_handle(row_signals[1].read_only()));
        assert!(!targets.animate_transform(row_signals[0].read_only()));

        // Project B header and its child workspace shift up by -80.0 with transform transition.
        assert_eq!(targets.row_offset_y(row_signals[2].read_only()), -80.0);
        assert_eq!(targets.row_offset_y(row_signals[3].read_only()), -80.0);
        assert!(targets.animate_transform(row_signals[2].read_only()));
        assert!(targets.animate_transform(row_signals[3].read_only()));

        // Project C stays at 0.0 until crossed.
        assert_eq!(targets.row_offset_y(row_signals[4].read_only()), 0.0);
        assert!(targets.animate_transform(row_signals[4].read_only()));

        // Drop at y = 130.0 -> Project A moves after Project B (index 1).
        targets.release_drag(point(130.0), &cx);
        assert_eq!(changed.get_untracked(), 1);
        assert_eq!(targets.drag.displacement.get_untracked(), None);

        // On the drop commit frame, Project B snapped cleanly to 0 without double-shift,
        // and Project A starts its settle from (0 + 116) - 80 = +36.0 with animating=false.
        assert_eq!(targets.row_offset_y(row_signals[2].read_only()), 0.0);
        assert!(!targets.animate_transform(row_signals[2].read_only()));
        assert_eq!(targets.row_offset_y(row_signals[0].read_only()), 36.0);
        assert!(!targets.animate_transform(row_signals[0].read_only()));

        // Persisted order in ClientStore is now [B, A, C].
        let saved = state
            .presentation
            .get()
            .unwrap()
            .read(&Selector::project_order(service.backend.clone()));
        assert_eq!(
            saved.value.projects,
            vec![
                projects[1].clone(),
                projects[0].clone(),
                projects[2].clone(),
            ]
        );

        // Next Binding projection reflects the persisted order [B, A, C].
        let mut binding = crate::nsh::ui::shell::sidebar::binding::Binding::default();
        let git = feature_states().git();
        let sessions = feature_states().sessions;
        let reordered_rows = state.model.with_untracked(|m| {
            binding.ordered_rows(
                m,
                git.as_ref(),
                sessions.as_ref(),
                Mode::Projects,
                &Default::default(),
                state.presentation.get(),
            )
        });
        let project_ids: Vec<_> = reordered_rows
            .iter()
            .filter_map(|r| match &r.target {
                Target::Project(p) => Some(p.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            project_ids,
            vec![
                projects[1].clone(),
                projects[0].clone(),
                projects[2].clone(),
            ]
        );
        targets.cancel();
    });
}

#[test]
fn delayed_release_and_obsolete_nonce_and_external_invalidation_behave_safely() {
    with_core_env(|| {
        let (_dir, state, service, projects, rows) = setup_state_with_projects();
        let targets = Targets::default();
        let cx = context(&state, &rows, 0);
        let changed = cx.changed;

        // Start drag #1 and release before measurement arrives.
        let flight1 =
            DragFlight::begin(1, &state, &rows[0], Mode::Projects, &rows, point(10.0)).unwrap();
        *targets.drag.flight.borrow_mut() = Some(flight1);
        targets.drag.sequence.set(1);
        targets.release_drag(point(185.0), &cx);

        // Start drag #2 (superseding drag #1); stale measurement #1 must be ignored.
        let flight2 =
            DragFlight::begin(2, &state, &rows[0], Mode::Projects, &rows, point(10.0)).unwrap();
        *targets.drag.flight.borrow_mut() = Some(flight2);
        targets.drag.sequence.set(2);
        targets.measured(
            1,
            vec![0.0, 80.0, 160.0],
            vec![80.0, 160.0, 192.0],
            None,
            &cx,
        );
        assert_eq!(changed.get_untracked(), 0);
        assert!(targets.drag.flight.borrow().is_some());

        // Resolve drag #2, displace B, then switch to Activity mode -> cancels cleanly.
        targets.measured(
            2,
            vec![0.0, 80.0, 160.0],
            vec![80.0, 160.0, 192.0],
            None,
            &cx,
        );
        targets.move_drag(point(130.0));
        assert!(targets.drag.displacement.get_untracked().is_some());
        targets.reconcile_active_drag(&state, Mode::Activity, &rows, false);
        assert!(targets.drag.flight.borrow().is_none());
        assert_eq!(targets.drag.displacement.get_untracked(), None);
        let settle = targets.drag.settle.get_untracked().unwrap();
        assert!(settle.animating);
        assert!(settle.settle_siblings);
        assert_eq!(settle.offset_y, 0.0);

        // Now test delayed release completing on measurement resolution.
        let flight3 =
            DragFlight::begin(3, &state, &rows[0], Mode::Projects, &rows, point(10.0)).unwrap();
        *targets.drag.flight.borrow_mut() = Some(flight3);
        targets.drag.sequence.set(3);
        targets.release_drag(point(185.0), &cx);
        targets.measured(
            3,
            vec![0.0, 80.0, 160.0],
            vec![80.0, 160.0, 192.0],
            None,
            &cx,
        );
        assert_eq!(changed.get_untracked(), 1);
        let saved = state
            .presentation
            .get()
            .unwrap()
            .read(&Selector::project_order(service.backend));
        assert_eq!(
            saved.value.projects,
            vec![
                projects[1].clone(),
                projects[2].clone(),
                projects[0].clone(),
            ]
        );
        targets.cancel();
    });
}
