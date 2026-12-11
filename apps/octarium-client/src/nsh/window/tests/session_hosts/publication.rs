//! Accepted-publication regressions: never reselect/ensure after publication.
use crate::nsh::window::feature_states;

use super::*;
use nsh_core::element::reactive::{Runtime, create_root};
use octarium_ui_window::dock::tiling::Axis;

#[test]
fn same_host_publication_refreshes_exact_close_identity_without_reopening() {
    use crate::nsh::window::pane::projection::Pane;

    for (generation, revision) in [(Some(1), 11), (Some(2), 12), (None, 13)] {
        reactive(|state| {
            let old = fixture_session(&state, LeafId(0));
            let tree = state.topology.get();
            let selected = state.selected.get();
            let old_resource = state
                .placements
                .with(|p| p.resources.keys().next().unwrap().clone());
            let next = state.model.get_untracked();
            if let Some(signal) = feature_states().sessions_store() {
                signal.update(|store| {
                    store.rows[0].generation = generation;
                    store.rows[0].revision = revision;
                });
            }
            state.publish_accepted_model(next);
            let mut expected = old_resource.clone();
            let mut identity =
                octarium_ui_sessions::window::identity::decode_resource(&expected.resource)
                    .unwrap();
            identity.generation = generation;
            identity.revision = revision;
            expected.resource = octarium_ui_sessions::window::identity::resource(&identity);
            assert_eq!(
                state
                    .placements
                    .with(|p| p.resources.get(&expected).copied()),
                Some(LeafId(0)),
                "accepted same-host publication must refresh the exact resource identity"
            );
            assert!(
                state
                    .placements
                    .with(|p| !p.resources.contains_key(&old_resource))
            );
            assert_eq!(state.topology.get(), tree);
            assert_eq!(state.selected.get(), selected);
            assert_eq!(state.selected_host().unwrap().id, old.id);
            assert_eq!(
                state.session_hosts().len(),
                1,
                "an observation refresh cannot remount the native host"
            );
            Pane::new(&state).close_with(
                &octarium_ui_sessions::window::identity::item(&old.id.key),
                crate::nsh::window::closing::CloseKind::Confirm(Default::default()),
            );
            let queue = state.closes.get();
            assert_eq!(
                queue.requests.len(),
                1,
                "fresh publication must admit the ordinary close confirmation"
            );
            assert_eq!(
                queue.requests[0].phase,
                crate::nsh::window::closing::ClosePhase::Confirming
            );
            assert_eq!(queue.requests[0].capture.resources[0].1, expected.resource);
        });
    }
}

#[test]
fn same_host_observation_refresh_preserves_every_original_close_capture() {
    use crate::nsh::window::{closing::ClosePhase, pane::projection::Pane};

    for phase in [
        ClosePhase::Confirming,
        ClosePhase::Pending,
        ClosePhase::Unknown("original outcome unknown".into()),
        ClosePhase::Failed("original failure".into()),
    ] {
        reactive(|state| {
            let old = fixture_session(&state, LeafId(0));
            Pane::new(&state).close(&octarium_ui_sessions::window::identity::item(
                &old.id.key.clone(),
            ));
            state.closes.update(|q| q.requests[0].phase = phase);
            let captured = state.closes.get();
            let placed = state.placements.get();
            let next = state.model.get_untracked();
            if let Some(signal) = feature_states().sessions_store() {
                signal.update(|store| {
                    store.rows[0].revision = 11;
                });
            }
            state.publish_accepted_model(next);
            assert!(
                state.closes.get() == captured,
                "publication must not rewrite the original close authority"
            );
            assert!(
                state.placements.get() == placed,
                "capture reservations fence observational refresh too"
            );
            let request = captured.requests[0].clone();
            if matches!(request.phase, ClosePhase::Pending | ClosePhase::Unknown(_)) {
                state.closes.update(|q| {
                    assert!(q.fail(
                        request.id,
                        &request.capture,
                        "definitive original failure".into(),
                        false
                    ))
                });
            }
            Pane::new(&state).cancel_close(request.id);
            state.poll_connection();
            Pane::new(&state).close(&octarium_ui_sessions::window::identity::item(&old.id.key));
            let next = state.closes.get();
            assert_eq!(
                next.requests.len(),
                1,
                "releasing the old capture permits a freshly observed confirmation"
            );
            assert!(
                octarium_ui_sessions::window::identity::decode_resource(
                    &next.requests[0].capture.resources[0].1
                )
                .is_some_and(|identity| identity.revision == 11)
            );
        });
    }
}

#[test]
fn accepted_publication_reclaims_inactive_bodies_at_the_soft_limit() {
    let mut core = core();
    let old = mounted_fixture_session(&mut core, LeafId(0));
    let old_key = old.id.key.clone();
    let mut fillers = Vec::new();
    for index in 1..HOST_SOFT_LIMIT {
        let mut key = old_key.clone();
        key.session = octarium_domain::SessionId::new(format!("soft-{index}"));
        fillers.push(key.clone());
        mounted_session(&mut core, LeafId(0), key);
    }
    let selected = mounted_session(&mut core, LeafId(0), old_key.clone());
    assert_eq!(selected.id, old.id);
    run(&mut core, || {
        let state = probe().state;
        assert_eq!(state.session_hosts().len(), HOST_SOFT_LIMIT);
    });
    let key = old_key.clone();
    run(&mut core, move || {
        let state = probe().state;
        let next = state.model.get_untracked();
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows[0] = row(key, 8);
            });
        }
        state.publish_accepted_model(next);
        assert!(state.session_transition().is_none());
    });
    core.commit();
    let first = fillers[0].clone();
    run(&mut core, move || {
        let state = probe().state;
        assert_eq!(
            state.selected_host().map(|host| host.id.incarnation),
            Some(Some(8)),
            "the selected body is recreated without a capacity wait"
        );
        assert!(state.session_hosts().len() <= HOST_SOFT_LIMIT);
        assert!(
            !state
                .session_hosts()
                .iter()
                .any(|host| host.id.key == first),
            "the oldest inactive body is reclaimed for the selected replacement"
        );
        let exact = ResourcePlacementId {
            workspace: old_key.workspace.clone(),
            resource: octarium_ui_sessions::window::identity::resource(
                &octarium_ui_sessions::window::identity::SessionIdentity {
                    key: old_key.clone(),
                    authority_request: state.model.with(|model| model.request),
                    service: state.model.with(|model| model.service.clone()),
                    incarnation: Some(8),
                    generation: Some(1),
                    revision: 1,
                },
            ),
        };
        assert_eq!(
            state
                .placements
                .with(|placements| placements.resources.get(&exact).copied()),
            Some(LeafId(0))
        );
        let current = state.selected_host().unwrap();
        assert!(state.ensure_session_host(&current.id.key));
        assert!(state.session_hosts().len() <= HOST_SOFT_LIMIT);
        assert!(current.live());
    });
}

fn reactive(test: impl FnOnce(ViewState)) {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, state) = create_root(|| {
        let state = ViewState::fixture_unavailable();
        crate::nsh::window::states::mount_test_window(&state);
        state
    });
    // Accepted publications run after construction, not inside create_root's
    // initial batch. The real poll is independently batched by its caller.
    test(state);
    owner.dispose();
}

#[test]
fn accepted_publication_replaces_selected_incarnation_without_reopening() {
    reactive(|state| {
        let initial = fixture_session(&state, LeafId(0));
        // The leaf state must exist before the topology names it: effects
        // observe the topology synchronously.
        state.append_leaf(LeafId(1));
        state.topology.update(|tree| {
            tree.split(LeafId(0), Axis::Horizontal, usize::MAX);
        });
        let key = initial.id.key.clone();
        // Establish a normally admitted cold row, then use ONLY production publication.
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows[0].incarnation = None;
            });
        }
        let old_placement = state
            .placements
            .with(|p| p.resources.keys().next().unwrap().clone());
        state
            .placements
            .update(|p| p.place_resource(old_placement, LeafId(1)));
        let owner = state.for_leaf(1);
        owner.select_session(key.clone());
        let cold = owner.selected_host().unwrap();
        assert_eq!(cold.id.incarnation, None);
        let active = state.topology.with(|tree| tree.active());
        let revision = owner.selection_revision.get();
        let tabs = state.placements.with(|p| p.destinations.clone());
        for incarnation in [7, 8] {
            let next = state.model.get_untracked();
            if let Some(signal) = feature_states().sessions_store() {
                signal.update(|store| {
                    store.rows[0] = row(key.clone(), incarnation);
                });
            }
            batch(|| state.publish_accepted_model(next));
            let host = owner
                .selected_host()
                .expect("accepted publication must admit current host");
            assert_eq!(host.id.incarnation, Some(incarnation));
            assert_eq!(state.host_leaf(&host.id), Some(LeafId(1)));
            assert!(
                state.selected_host().is_none(),
                "the non-owner cannot render the new host"
            );
            let exact = ResourcePlacementId {
                workspace: key.workspace.clone(),
                resource: octarium_ui_sessions::window::identity::resource(
                    &octarium_ui_sessions::window::identity::SessionIdentity {
                        key: key.clone(),
                        authority_request: state.model.with(|model| model.request),
                        service: state.model.with(|model| model.service.clone()),
                        incarnation: Some(incarnation),
                        generation: Some(1),
                        revision: 1,
                    },
                ),
            };
            assert_eq!(
                state.placements.with(|p| p.resources.get(&exact).copied()),
                Some(LeafId(1))
            );
            assert_eq!(
                state.placements.with(|p| p
                    .resources
                    .iter()
                    .filter(
                        |(r, _)| octarium_ui_sessions::window::identity::decode_resource(
                            &r.resource
                        )
                        .is_some_and(|identity| identity.key == key)
                    )
                    .count()),
                1
            );
            assert_eq!(state.topology.with(|tree| tree.active()), active);
            assert_eq!(owner.selection_revision.get(), revision);
            assert!(state.placements.with(|p| p.destinations == tabs));
            assert!(state.placements.with(|p| {
                p.destinations[&(key.workspace.clone(), LeafId(1))]
                    .items
                    .contains(&octarium_ui_sessions::window::identity::item(&key.clone()))
            }));
        }
    });
}

#[test]
fn accepted_publication_defers_every_close_phase_and_recovers_on_poll() {
    use octarium_i18n::message::MessageId;

    use crate::nsh::window::{closing::ClosePhase, pane::projection::Pane};
    for phase in [
        ClosePhase::Confirming,
        ClosePhase::Pending,
        ClosePhase::Unknown("original outcome unknown".into()),
        ClosePhase::Failed("original failure".into()),
    ] {
        reactive(|state| {
            let old = fixture_session(&state, LeafId(0));
            Pane::new(&state).close(&octarium_ui_sessions::window::identity::item(
                &old.id.key.clone(),
            ));
            assert_eq!(state.closes.with(|q| q.requests.len()), 1);
            state.closes.update(|q| q.requests[0].phase = phase);
            let capture = state.closes.get();
            let placement = state.placements.get();
            let next = state.model.get_untracked();
            if let Some(signal) = feature_states().sessions_store() {
                signal.update(|store| {
                    store.rows[0] = row(old.id.key.clone(), 8);
                });
            }
            state.publish_accepted_model(next);
            assert!(state.selected_host().is_none());
            assert_eq!(
                state.session_transition(),
                Some(MessageId::SessionPreparingClose)
            );
            assert!(state.host_leaf(&old.id).is_none());
            assert!(state.placements.get() == placement);
            assert!(
                state.closes.get() == capture,
                "publication cannot rewrite a capture"
            );
            assert_eq!(state.session_hosts().len(), 1);
            // Unknown/Pending are not cancelled. Simulate their definitive
            // failure receipt, then exercise the real cancel/release boundary.
            let id = state.closes.with(|q| q.requests[0].id);
            if state.closes.with(|q| {
                matches!(
                    q.requests[0].phase,
                    ClosePhase::Pending | ClosePhase::Unknown(_)
                )
            }) {
                let original = state.closes.with(|q| q.requests[0].capture.clone());
                state
                    .closes
                    .update(|q| assert!(q.fail(id, &original, "definitive failure".into(), false)));
            }
            Pane::new(&state).cancel_close(id);
            assert!(state.closes.with(|q| q.requests.is_empty()));
            state.poll_connection(); // no second publication, user click or Open
            assert_eq!(state.selected_host().unwrap().id.incarnation, Some(8));
            assert_eq!(state.session_transition(), None);
            assert_eq!(state.selected.get(), Some(old.id.key));
        });
    }
}

#[test]
fn accepted_publication_respects_duplicate_tab_and_selection_close_reservations() {
    use octarium_i18n::message::MessageId;

    use crate::nsh::window::{closing::ClosePhase, pane::projection::Pane};
    for selected_reservation in [false, true] {
        for phase in [
            ClosePhase::Confirming,
            ClosePhase::Pending,
            ClosePhase::Unknown("original outcome unknown".into()),
            ClosePhase::Failed("original failure".into()),
        ] {
            reactive(|state| {
                let old = fixture_session(&state, LeafId(0));
                state.topology.update(|tree| {
                    tree.split(LeafId(0), Axis::Horizontal, usize::MAX);
                });
                state.append_leaf(LeafId(1));
                let other = state.for_leaf(1);
                let unrelated = fixture_session(&state, LeafId(1));
                Pane::new(&other).close(&octarium_ui_sessions::window::identity::item(
                    &unrelated.id.key,
                ));
                assert_eq!(state.closes.with(|q| q.requests.len()), 1);
                state.closes.update(|q| q.requests[0].phase = phase);
                // An already retained duplicate reservation must participate in
                // the full preflight even though the capture is for another key.
                if selected_reservation {
                    other.selected.set(Some(old.id.key.clone()));
                } else {
                    state.placements.update(|p| {
                        p.destinations
                            .get_mut(&(old.id.key.workspace.clone(), LeafId(1)))
                            .unwrap()
                            .items
                            .push(octarium_ui_sessions::window::identity::item(
                                &old.id.key.clone(),
                            ))
                    });
                }
                let capture = state.closes.get();
                let placement = state.placements.get();
                let next = state.model.get_untracked();
                if let Some(signal) = feature_states().sessions_store() {
                    signal.update(|store| {
                        store.rows[0] = row(old.id.key.clone(), 8);
                    });
                }
                state.publish_accepted_model(next);
                assert!(state.selected_host().is_none());
                assert_eq!(
                    state.session_transition(),
                    Some(MessageId::SessionPreparingClose)
                );
                assert!(state.placements.get() == placement);
                assert!(state.closes.get() == capture);
                assert_eq!(state.session_hosts().len(), 2);
                let request = state.closes.with(|q| q.requests[0].clone());
                if matches!(request.phase, ClosePhase::Pending | ClosePhase::Unknown(_)) {
                    state.closes.update(|q| {
                        assert!(q.fail(
                            request.id,
                            &request.capture,
                            "definitive failure".into(),
                            false
                        ))
                    });
                }
                Pane::new(&other).cancel_close(request.id);
                state.poll_connection();
                assert_eq!(state.selected_host().unwrap().id.incarnation, Some(8));
                assert_eq!(
                    state.host_leaf(&state.selected_host().unwrap().id),
                    Some(LeafId(0))
                );
                assert!(
                    other
                        .selected_host()
                        .is_none_or(|host| host.id.key != old.id.key)
                );
            });
        }
    }
}
