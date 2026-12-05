use octarium_api::BackendId;
use octarium_domain::{SessionId, workspace::WorkspaceId};

use super::*;

#[test]
fn mounted_demand_does_not_publish_stale_or_stopped_requests() {
    let slot = DemandSlot::default();
    let request = AtomicU64::new(7);
    let stop = AtomicBool::new(false);
    let mounted = MountedDemand::register(&slot, &request, &stop);
    let service = ServiceId {
        backend: BackendId::parse("mounted-detail").unwrap(),
        epoch: 1,
    };

    assert!(mounted.publish(7, Some(service.clone()), HashSet::new(), None));
    assert!(!mounted.publish(7, Some(service.clone()), HashSet::new(), None));
    assert!(!mounted.publish(6, None, HashSet::new(), None));
    stop.store(true, Ordering::Release);
    assert!(!mounted.publish(7, None, HashSet::new(), None));
    assert!(
        slot.lock_or_recover()
            .as_ref()
            .unwrap()
            .matches(7, Some(&service))
    );
    stop.store(false, Ordering::Release);
    assert!(mounted.publish(7, None, HashSet::new(), None));
    assert!(slot.lock_or_recover().is_none());
}

#[test]
fn viewport_measurements_cannot_cross_a_hide_and_reveal_with_inspector_open() {
    let key = SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("detail-visibility").unwrap(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        },
        session: SessionId::new("session"),
    };
    let service = ServiceId {
        backend: key.workspace.backend.clone(),
        epoch: 1,
    };
    let start = Instant::now();
    let after = |millis| start + Duration::from_millis(millis);
    let visible = |previous, request, at| {
        Demand::replace(
            previous,
            request,
            service.clone(),
            HashSet::from([key.clone()]),
            Some(key.clone()),
            after(at),
        )
    };
    let first = visible(None, 1, 0);
    let same = visible(Some(&first), 1, 20);
    assert!(same.viewport_visible(1, Some(&service), &key, after(10)));
    let hidden = Demand::replace(
        Some(&same),
        1,
        service.clone(),
        HashSet::new(),
        Some(key.clone()),
        after(30),
    );
    assert!(!hidden.viewport_visible(1, Some(&service), &key, after(10)));
    let revealed = visible(Some(&hidden), 1, 40);
    assert!(!revealed.viewport_visible(1, Some(&service), &key, after(10)));
    assert!(revealed.viewport_visible(1, Some(&service), &key, after(41)));
    let next_request = visible(Some(&revealed), 2, 50);
    assert!(!next_request.viewport_visible(2, Some(&service), &key, after(41)));
    assert!(next_request.viewport_visible(2, Some(&service), &key, after(51)));
}

#[test]
fn lane_retry_starts_at_25ms_and_caps_at_800ms() {
    let start = Instant::now();
    let mut lane = Lane::default();
    for expected_ms in [25, 50, 100, 200, 400, 800, 800] {
        lane.retry(start);
        assert_eq!(
            lane.retry_at,
            Some(start + Duration::from_millis(expected_ms))
        );
    }
}
