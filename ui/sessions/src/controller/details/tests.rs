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

#[test]
fn warm_readings_evicts_lru_on_byte_budget_and_retains_single_oversized_entry() {
    use octarium_api::snapshots::ViewportSource;
    use octarium_domain::{
        TimelineItem,
        session::message::{ContentBlock, MessageRole, NormalizedMessage},
    };
    use serde_json::json;

    let service = ServiceId {
        backend: BackendId::parse("warm-budget").unwrap(),
        epoch: 1,
    };
    let workspace = WorkspaceKey {
        backend: service.backend.clone(),
        workspace: WorkspaceId::parse("workspace").unwrap(),
    };
    let make_snapshot = |name: &str, payload_len: usize| -> (SessionKey, Arc<SessionSnapshot>) {
        let key = SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new(name),
        };
        let mut snapshot = crate::controller::drafts::composer::test_snapshot(&key);
        let msg = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text("x".repeat(payload_len))],
            json!({}),
        );
        snapshot.conversation.timeline = vec![TimelineItem::Message(msg)];
        (key, Arc::new(snapshot))
    };

    let (ka, sa) = make_snapshot("a", 1_024);
    let (kb, sb) = make_snapshot("b", 1_024);
    let (kc, sc) = make_snapshot("c", 1_024);
    let (kd, sd) = make_snapshot("d", 1_024);
    let (ke, se) = make_snapshot("e", 10_240);

    let one_bytes = estimate_snapshot_bytes(&sa);
    let budget = one_bytes * 3 + 128;
    let source = ViewportSource {
        service: service.clone(),
        publication: std::num::NonZeroU64::new(1).unwrap(),
    };
    let now = Instant::now();
    let mut warm = WarmReadings::with_budget(8, budget);

    warm.remember(service.clone(), ka.clone(), sa, source.clone(), now);
    warm.remember(
        service.clone(),
        kb.clone(),
        sb,
        source.clone(),
        now + Duration::from_millis(1),
    );
    warm.remember(
        service.clone(),
        kc.clone(),
        sc,
        source.clone(),
        now + Duration::from_millis(2),
    );
    assert!(warm.total_bytes() <= budget);

    // Refresh A so B becomes the coldest entry before inserting D.
    assert!(
        warm.get(&service, &ka, now + Duration::from_millis(3))
            .is_some()
    );
    warm.remember(
        service.clone(),
        kd.clone(),
        sd,
        source.clone(),
        now + Duration::from_millis(4),
    );

    assert!(warm.get(&service, &kb, now + Duration::from_millis(5)).is_none());
    assert!(warm.get(&service, &ka, now + Duration::from_millis(5)).is_some());
    assert!(warm.get(&service, &kd, now + Duration::from_millis(5)).is_some());
    assert!(warm.total_bytes() <= budget);

    // Single oversized entry evicts all prior entries yet remains retained itself.
    warm.remember(
        service.clone(),
        ke.clone(),
        se,
        source,
        now + Duration::from_millis(6),
    );
    assert_eq!(warm.entries.len(), 1);
    assert!(warm.get(&service, &ke, now + Duration::from_millis(7)).is_some());
}
