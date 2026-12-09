use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use super::{Handoff, PopupStatus, READY_TIMEOUT};

#[test]
fn popup_waits_unbounded_then_starts_ready_timeout_on_unblocked_exit() {
    let start = Instant::now();
    let exit = Cell::new(PopupStatus::Waiting);
    let status = |_: &u64| exit.get();
    let mut handoff = Handoff::after_popup(42, status).unwrap();
    let later = start + Duration::from_secs(60);
    handoff.update_blockers(true, || false, status);
    assert!(!handoff.poll(later, false, true, status));
    assert!(
        handoff.pending(),
        "its own popup is allowed to cover the host"
    );
    exit.set(PopupStatus::Released);
    assert!(!handoff.poll(later, true, true, status));
    assert!(handoff.pending(), "release waits for the blocker to clear");
    let ready = later + Duration::from_secs(1);
    assert!(handoff.poll(ready, true, false, status));
    let no_popup = |_: &u64| panic!("ready handoff must no longer consult the popup");
    assert!(handoff.poll(ready + READY_TIMEOUT, true, false, no_popup));
    assert!(!handoff.poll(
        ready + READY_TIMEOUT + Duration::from_nanos(1),
        true,
        false,
        no_popup
    ));
    assert!(!handoff.pending());
}

#[test]
fn canceled_witness_or_other_blocker_retires_popup_handoff() {
    let now = Instant::now();
    let waiting = |_: &()| PopupStatus::Waiting;
    let canceled = |_: &()| PopupStatus::Canceled;
    assert!(Handoff::after_popup((), canceled).is_none());

    let mut polling = Handoff::after_popup((), waiting).unwrap();
    assert!(!polling.poll(now, true, false, canceled));
    assert!(!polling.pending());

    let mut reactive = Handoff::after_popup((), waiting).unwrap();
    reactive.update_blockers(false, || false, canceled);
    assert!(!reactive.pending());

    let mut overlay = Handoff::after_popup((), waiting).unwrap();
    overlay.update_blockers(true, || true, waiting);
    assert!(!overlay.pending());
    assert!(!overlay.poll(now, true, false, |_| PopupStatus::Released));
}

#[test]
fn ready_retries_without_acknowledgement_and_finishes_once_observed() {
    let now = Instant::now();
    let no_popup = |_: &()| panic!("direct handoff has no popup");
    let mut handoff = Handoff::ready(now);
    assert!(handoff.poll(now, true, false, no_popup));
    handoff.acknowledge(false);
    assert!(handoff.pending());
    assert!(handoff.poll(now + Duration::from_secs(1), true, false, no_popup));
    handoff.acknowledge(true);
    assert!(!handoff.pending());
    assert!(!handoff.poll(now + Duration::from_secs(2), true, false, no_popup));
}

#[test]
fn ready_cancels_when_hidden_blocked_or_expired() {
    let now = Instant::now();
    let no_popup = |_: &()| panic!("direct handoff has no popup");
    for (at, visible, blocked) in [
        (now, false, false),
        (now, true, true),
        (now + READY_TIMEOUT + Duration::from_nanos(1), true, false),
    ] {
        let mut handoff = Handoff::ready(now);
        assert!(!handoff.poll(at, visible, blocked, no_popup));
        assert!(!handoff.pending());
    }
    let mut handoff = Handoff::ready(now);
    handoff.update_blockers(true, || panic!("only observed for popup"), no_popup);
    assert!(!handoff.pending());
}

mod revalidation {
    use octarium_api::{BackendId, ServiceId};
    use octarium_domain::workspace::WorkspaceId;
    use octarium_ui_window::{dock::tiling::LeafId, placement::ResourceIdentity};

    use super::super::*;

    fn workspace() -> WorkspaceKey {
        WorkspaceKey {
            backend: BackendId::parse("focus-test").unwrap(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        }
    }

    fn service() -> ServiceId {
        ServiceId {
            backend: workspace().backend,
            epoch: 3,
        }
    }

    fn capture(resource: bool) -> Capture {
        Capture {
            workspace: workspace(),
            authority: 7,
            service: Some(service()),
            leaf: LeafId(0),
            resource: resource.then(|| ResourcePlacementId {
                workspace: workspace(),
                identity: ResourceIdentity::Terminal {
                    binding_request: 42,
                },
            }),
        }
    }

    /// One conjunct flipped away from the agreeing baseline.
    type Flip = fn(&mut Facts);

    fn facts() -> Facts {
        Facts {
            selected: Some(workspace()),
            request: 7,
            service: Some(service()),
            primary_surface: false,
            leaf_active: true,
            tab_selected: true,
            mount_current: true,
            retained_live: true,
            same_owner: true,
            workspace_page: true,
            unblocked: true,
            closes_clear: true,
        }
    }

    #[test]
    fn a_capture_is_current_only_while_every_window_fact_agrees() {
        let capture = capture(false);
        assert!(capture.current(&facts()));

        for flip in [
            (|facts: &mut Facts| facts.selected = None) as Flip,
            |facts| facts.request += 1,
            |facts| facts.service = None,
            |facts| facts.primary_surface = true,
            |facts| facts.leaf_active = false,
            |facts| facts.tab_selected = false,
            |facts| facts.workspace_page = false,
            |facts| facts.unblocked = false,
            |facts| facts.closes_clear = false,
        ] {
            let mut facts = facts();
            flip(&mut facts);
            assert!(
                !capture.current(&facts),
                "a changed window fact must retire the capture"
            );
        }
    }

    #[test]
    fn a_popup_capture_also_pins_the_projected_resource() {
        let plain = capture(false);
        let mut without_mount = facts();
        without_mount.mount_current = false;
        assert!(
            plain.current(&without_mount),
            "a command with no resource does not read the projection"
        );

        let pinned = capture(true);
        assert!(pinned.current(&facts()));
        for flip in [
            (|facts: &mut Facts| facts.mount_current = false) as Flip,
            |facts| facts.retained_live = false,
            |facts| facts.same_owner = false,
        ] {
            let mut facts = facts();
            flip(&mut facts);
            assert!(
                !pinned.current(&facts),
                "a pinned resource must stay mounted, retained and owned"
            );
        }
    }

    #[test]
    fn a_capture_restores_the_terminal_focus_of_its_own_leaf() {
        let focus = capture(false).target();
        assert_eq!(focus.leaf, 0);
        assert_eq!(
            focus.target,
            octarium_domain::workspace::FocusTarget::Terminal
        );
    }
}
