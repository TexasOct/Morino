//! Native-body custody across the soft host limit.
//!
//! Bodies are mounted through the same keyed UI path as the application. A
//! merely constructed `ensure_session_host` body has not adopted its editor
//! binding yet, so retention pins it until the frame runs; the mounted fixture
//! is the honest way to exercise ordinary inactive bodies.
use crate::nsh::window::feature_states;

use super::*;
use octarium_ui_window::dock::tiling::Axis;

use crate::nsh::window::{closing::ClosePhase, pane::projection::Pane};

fn split_leaf(core: &mut nsh_core::Core<nsh_core::ApproxTextEngine>) -> LeafId {
    let leaf = run(core, || {
        probe()
            .state
            .active()
            .split_leaf(Axis::Vertical)
            .expect("split within layout limit")
    });
    core.commit();
    leaf
}

#[test]
fn soft_limit_reclaims_least_recent_inactive_body_and_keeps_logical_tab() {
    let mut core = core();
    let mut keys = Vec::new();
    for index in 0..=HOST_SOFT_LIMIT {
        let key = fixture_key(&format!("soft-{index}"));
        keys.push(key.clone());
        mounted_session(&mut core, LeafId(0), key);
    }
    run(&mut core, move || {
        let state = probe().state;
        assert_eq!(state.session_hosts().len(), HOST_SOFT_LIMIT);
        assert!(
            !state
                .session_hosts()
                .iter()
                .any(|host| host.id.key == keys[0]),
            "the oldest inactive body is deterministically reclaimed"
        );
        assert!(state.session_hosts().iter().all(SessionHost::live));
        assert_eq!(state.selected_host().unwrap().id.key, keys[HOST_SOFT_LIMIT]);
        assert!(
            state
                .placements
                .with(|p| p.resources.keys().any(|resource| {
                    octarium_ui_sessions::window::identity::decode_resource(&resource.resource)
                        .is_some_and(|identity| identity.key == keys[0])
                })),
            "eviction cannot remove the logical placement"
        );
        assert!(
            state.placements.with(|p| {
                p.destinations[&(keys[0].workspace.clone(), LeafId(0))]
                    .items
                    .contains(&octarium_ui_sessions::window::identity::item(
                        &keys[0].clone(),
                    ))
            }),
            "eviction cannot remove the retained tab"
        );
    });
}

#[test]
fn leaf_selected_bodies_are_pinned_while_inactive_bodies_reclaim() {
    let mut core = core();
    let left = mounted_fixture_session(&mut core, LeafId(0));
    let right_leaf = split_leaf(&mut core);
    let right = mounted_fixture_session(&mut core, right_leaf);
    for index in 0..(HOST_SOFT_LIMIT - 2) {
        let key = fixture_key(&format!("left-fill-{index}"));
        mounted_session(&mut core, LeafId(0), key);
    }
    let next = fixture_key("left-overflow");
    mounted_session(&mut core, LeafId(0), next.clone());

    run(&mut core, move || {
        let state = probe().state;
        assert_eq!(state.session_hosts().len(), HOST_SOFT_LIMIT);
        assert!(
            !state.session_hosts().iter().any(|host| host.id == left.id),
            "the inactive oldest body is reclaimed"
        );
        assert!(
            state.session_hosts().iter().any(|host| host.id == right.id),
            "another leaf's selected body is not reclaimed"
        );
        assert!(state.for_leaf(right_leaf.0).selected_host().is_some());
        assert_eq!(state.selected_host().unwrap().id.key, next);
    });
}

#[test]
fn all_selected_bodies_safely_exceed_soft_limit_then_poll_converges() {
    let mut core = core();
    let mut leaves = vec![LeafId(0)];
    for _ in 1..=HOST_SOFT_LIMIT {
        leaves.push(split_leaf(&mut core));
    }
    let mut hosts = Vec::new();
    for leaf in leaves {
        hosts.push(mounted_fixture_session(&mut core, leaf));
    }
    run(&mut core, || {
        let state = probe().state;
        assert_eq!(state.session_hosts().len(), HOST_SOFT_LIMIT + 1);
        state.reconcile_session_hosts();
        assert_eq!(
            state.session_hosts().len(),
            HOST_SOFT_LIMIT + 1,
            "every body is selected, so none is an eviction candidate"
        );
    });
    run(&mut core, || {
        let state = probe().state;
        state.for_leaf(0).selected.set(None);
        state.reconcile_session_hosts();
    });
    core.commit();
    run(&mut core, move || {
        let state = probe().state;
        assert_eq!(state.session_hosts().len(), HOST_SOFT_LIMIT);
        assert!(
            !state
                .session_hosts()
                .iter()
                .any(|host| host.id == hosts[0].id),
            "the released body converges on the next collection"
        );
    });
}

#[test]
fn native_composition_pins_a_body_until_its_end_callback() {
    let mut core = core();
    let mailbox = run(&mut core, || probe().mailbox.clone());
    let mut leaves = vec![LeafId(0)];
    for _ in 1..=HOST_SOFT_LIMIT {
        leaves.push(split_leaf(&mut core));
    }
    let mut hosts = Vec::new();
    for leaf in leaves.iter().copied().take(HOST_SOFT_LIMIT) {
        hosts.push(mounted_fixture_session(&mut core, leaf));
    }
    let overflow = mounted_fixture_session(&mut core, leaves[HOST_SOFT_LIMIT]);
    let compositing = hosts[0].clone();
    let composing = compositing.clone();
    run(&mut core, move || {
        adopt(&composing);
        event(
            &composing,
            octarium_ui_sessions::composer::protocol::EventKind::Changed,
            "composition",
            true,
            Default::default(),
        );
        assert!(composing.composer.composing().get());
    });
    core.commit();
    run(&mut core, || {
        let state = probe().state;
        state.for_leaf(0).selected.set(None);
        state.reconcile_session_hosts();
    });
    core.commit();
    run(&mut core, || {
        let state = probe().state;
        assert_eq!(
            state.session_hosts().len(),
            HOST_SOFT_LIMIT + 1,
            "marked IME composition pins an otherwise inactive body"
        );
    });
    emit(
        &mut core,
        &compositing,
        octarium_ui_sessions::composer::protocol::EventKind::Changed,
        "composition",
        false,
        Default::default(),
    );
    core.commit();
    run(&mut core, || probe().state.submit_session_hosts());
    core.commit();
    let settle = mailbox.clone();
    let settle_key = compositing.id.key.clone();
    run(&mut core, move || {
        settle.settle_editor_for(&probe().state, &settle_key)
    });
    core.commit();
    run(&mut core, || probe().state.drain_session_acknowledgements());
    core.commit();
    run(&mut core, || probe().state.poll_connection());
    core.commit();
    run(&mut core, move || {
        let state = probe().state;
        assert_eq!(state.session_hosts().len(), HOST_SOFT_LIMIT);
        assert!(
            !state
                .session_hosts()
                .iter()
                .any(|host| host.id == compositing.id)
        );
        assert!(
            state
                .session_hosts()
                .iter()
                .any(|host| host.id == overflow.id)
        );
    });
}

#[test]
fn unacknowledged_edits_pin_bodies_until_the_exact_receipt() {
    let mut core = core();
    let mailbox = run(&mut core, || probe().mailbox.clone());
    let mut leaves = vec![LeafId(0)];
    for _ in 1..=HOST_SOFT_LIMIT {
        leaves.push(split_leaf(&mut core));
    }
    let mut hosts = Vec::new();
    for leaf in leaves.iter().copied().take(HOST_SOFT_LIMIT) {
        hosts.push(mounted_fixture_session(&mut core, leaf));
    }
    let edited = hosts[0].clone();
    let editing = edited.clone();
    run(&mut core, move || {
        adopt(&editing);
        event(
            &editing,
            octarium_ui_sessions::composer::protocol::EventKind::Changed,
            "unacknowledged",
            false,
            Default::default(),
        );
        probe().state.submit_session_hosts();
        assert!(editing.composer.retention_pending());
    });
    core.commit();
    let overflow = mounted_fixture_session(&mut core, leaves[HOST_SOFT_LIMIT]);
    run(&mut core, || {
        let state = probe().state;
        state.for_leaf(0).selected.set(None);
        state.reconcile_session_hosts();
        assert_eq!(
            state.session_hosts().len(),
            HOST_SOFT_LIMIT + 1,
            "an unacknowledged edit pins its inactive body"
        );
    });
    let edited_retention = edited.clone();
    run(&mut core, move || {
        assert!(edited_retention.composer.retention_pending())
    });
    let settle = mailbox.clone();
    let settle_key = edited.id.key.clone();
    run(&mut core, move || {
        settle.settle_editor_for(&probe().state, &settle_key)
    });
    core.commit();
    run(&mut core, || probe().state.drain_session_acknowledgements());
    core.commit();
    run(&mut core, || probe().state.reconcile_session_hosts());
    core.commit();
    run(&mut core, move || {
        let state = probe().state;
        assert_eq!(state.session_hosts().len(), HOST_SOFT_LIMIT);
        assert!(
            !state
                .session_hosts()
                .iter()
                .any(|host| host.id == edited.id)
        );
        assert!(
            state
                .session_hosts()
                .iter()
                .any(|host| host.id == overflow.id)
        );
    });
}

fn close_phase_pins_body(phase: ClosePhase) {
    let mut core = core();
    let captured = mounted_fixture_session(&mut core, LeafId(0));
    let fill_leaf = split_leaf(&mut core);
    for index in 0..(HOST_SOFT_LIMIT - 1) {
        let key = fixture_key(&format!("close-fill-{index}"));
        mounted_session(&mut core, fill_leaf, key);
    }
    let requested = phase.clone();
    run(&mut core, move || {
        let state = probe().state;
        Pane::new(&state.for_leaf(0)).close_leaf();
        state
            .closes
            .update(|queue| queue.requests[0].phase = requested);
    });
    core.commit();
    let extra = fixture_key("close-extra");
    mounted_session(&mut core, fill_leaf, extra);
    let captured_id = captured.id.clone();
    let first = captured_id.clone();
    run(&mut core, move || {
        let state = probe().state;
        assert!(
            state.session_hosts().iter().any(|host| host.id == first),
            "the close capture stays pinned while other inactive fillers are reclaimed"
        );
        assert_eq!(state.session_hosts().len(), HOST_SOFT_LIMIT);
        state.for_leaf(0).selected.set(None);
        state.reconcile_session_hosts();
        assert!(state.session_hosts().iter().any(|host| host.id == first));
    });
    core.commit();
    let request = run(&mut core, || {
        let state = probe().state;
        let request = state.closes.with(|queue| {
            assert_eq!(queue.requests.len(), 1);
            queue.requests[0].clone()
        });
        if matches!(request.phase, ClosePhase::Pending | ClosePhase::Unknown(_)) {
            state.closes.update(|queue| {
                assert!(queue.fail(
                    request.id,
                    &request.capture,
                    "definitive original failure".into(),
                    false
                ))
            });
        }
        Pane::new(&state.for_leaf(0)).cancel_close(request.id);
        request
    });
    core.commit();
    let next = fixture_key("close-after-release");
    mounted_session(&mut core, LeafId(0), next);
    let request_id = request.id;
    let pinned = captured_id.clone();
    run(&mut core, move || {
        let state = probe().state;
        assert!(
            state.closes.with(|queue| queue.requests.is_empty()),
            "the original capture is released exactly once"
        );
        assert!(
            !state.session_hosts().iter().any(|host| host.id == pinned),
            "after the reservation ends the inactive captured body is reclaimable"
        );
        assert!(
            state
                .closes
                .with(|queue| !queue.requests.iter().any(|r| r.id == request_id))
        );
    });
}

#[test]
fn close_capture_pins_an_inactive_body_through_confirming() {
    close_phase_pins_body(ClosePhase::Confirming);
}

#[test]
fn close_capture_pins_an_inactive_body_through_pending() {
    close_phase_pins_body(ClosePhase::Pending);
}

#[test]
fn close_capture_pins_an_inactive_body_through_unknown() {
    close_phase_pins_body(ClosePhase::Unknown("worker unavailable".into()));
}

#[test]
fn close_capture_pins_an_inactive_body_through_failed() {
    close_phase_pins_body(ClosePhase::Failed("close rejected".into()));
}

#[test]
fn inactive_revision_advances_placement_without_resurrecting_its_body() {
    let mut core = core();
    let mut keys = Vec::new();
    for index in 0..=HOST_SOFT_LIMIT {
        let key = fixture_key(&format!("revision-{index}"));
        keys.push(key.clone());
        mounted_session(&mut core, LeafId(0), key);
    }
    let evicted = keys[0].clone();
    let first = evicted.clone();
    run(&mut core, move || {
        let state = probe().state;
        assert!(
            !state
                .session_hosts()
                .iter()
                .any(|host| host.id.key == first)
        );
    });
    let target = evicted.clone();
    run(&mut core, move || {
        let state = probe().state;
        let next = state.model.get_untracked();
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store
                    .rows
                    .iter_mut()
                    .find(|row| row.key == target)
                    .expect("the retained logical row")
                    .revision = 2;
            });
        }
        state.publish_accepted_model(next);
        state.reconcile_session_hosts();
    });
    core.commit();
    let captured = evicted.clone();
    run(&mut core, move || {
        let state = probe().state;
        assert!(
            !state
                .session_hosts()
                .iter()
                .any(|host| host.id.key == captured),
            "an inactive revision cannot recreate an evicted native body"
        );
        assert!(state.placements.with(|placements| {
            placements.resources.keys().any(|resource| {
                octarium_ui_sessions::window::identity::decode_resource(&resource.resource)
                    .is_some_and(|identity| identity.key == captured && identity.revision == 2)
            })
        }));
    });
    mounted_session(&mut core, LeafId(0), evicted.clone());
    let selected_key = evicted.clone();
    run(&mut core, move || {
        assert_eq!(probe().state.selected_host().unwrap().id.key, selected_key);
    });
}

#[test]
fn selected_body_is_recreated_even_when_the_placement_resource_is_unchanged() {
    let mut core = core();
    let selected = mounted_fixture_session(&mut core, LeafId(0));
    run(&mut core, move || {
        let state = probe().state;
        feature_states().sessions().reclaim_composers(0, |_| false);
        assert!(state.session_hosts().is_empty());
        state.reconcile_session_hosts();
    });
    core.commit();
    run(&mut core, move || {
        let state = probe().state;
        let recreated = state
            .selected_host()
            .expect("the selected logical placement still requires a body");
        assert_eq!(recreated.id, selected.id);
        assert!(recreated.live());
    });
}

#[test]
fn pending_submission_pins_a_body_until_its_processing_watermark() {
    let mut core = core();
    let mut leaves = vec![LeafId(0)];
    for _ in 1..=HOST_SOFT_LIMIT {
        leaves.push(split_leaf(&mut core));
    }
    let mut hosts = Vec::new();
    for leaf in leaves.iter().copied().take(HOST_SOFT_LIMIT) {
        hosts.push(mounted_fixture_session(&mut core, leaf));
    }
    let sending = hosts[0].clone();
    let key = sending.id.key.clone();
    let sending_for_send = sending.clone();
    run(&mut core, move || {
        let state = probe().state;
        let next = state.model.get_untracked();
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                let row = store
                    .rows
                    .iter_mut()
                    .find(|row| row.key == key)
                    .expect("the selected session row");
                row.composer.sendable = true;
                row.composer.mode = Some(octarium_api::commands::PromptMode::Prompt);
                row.composer.durable_revision = Some(1);
                row.composer.text = "send this draft".into();
            });
        }
        state.publish_accepted_model(next);
    });
    core.commit();
    run(&mut core, move || {
        adopt(&sending_for_send);
        probe().state.submit_session_hosts();
        sending_for_send.composer.send();
        assert!(sending_for_send.composer.retention_pending());
    });
    core.commit();
    let overflow = mounted_fixture_session(&mut core, leaves[HOST_SOFT_LIMIT]);
    run(&mut core, || {
        let state = probe().state;
        state.for_leaf(0).selected.set(None);
        state.reconcile_session_hosts();
        assert_eq!(
            state.session_hosts().len(),
            HOST_SOFT_LIMIT + 1,
            "an admitted submission pins its inactive body"
        );
    });
    core.commit();
    run(&mut core, || {
        probe().state.observe_session_hosts(
            octarium_ui_sessions::controller::mailbox::Watermarks {
                send: u64::MAX,
                ..Default::default()
            },
        );
        probe().state.reconcile_session_hosts();
    });
    core.commit();
    let pinned = sending.id.clone();
    let overflow_id = overflow.id.clone();
    run(&mut core, move || {
        let state = probe().state;
        assert_eq!(state.session_hosts().len(), HOST_SOFT_LIMIT);
        assert!(
            !state.session_hosts().iter().any(|host| host.id == pinned),
            "the released submission permits collection"
        );
        assert!(
            state
                .session_hosts()
                .iter()
                .any(|host| host.id == overflow_id)
        );
    });
}
