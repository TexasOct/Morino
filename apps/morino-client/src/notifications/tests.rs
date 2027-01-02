use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use morino_api::{
    BackendId, ServiceId, SessionKey, WorkspaceKey,
    notifications::{NotificationBaseline, NotificationDelta},
};
use morino_domain::{
    SessionId,
    notification::{
        NotificationArgs, NotificationDisposition, NotificationId, NotificationKey,
        NotificationProducer, NotificationRecord, NotificationResolution, NotificationResource,
        NotificationSeverity, NotificationTarget, NotificationTemplate,
    },
    settings::notifications::NotificationPreferences,
    workspace::WorkspaceId,
};
use morino_ui_core::runtime::activity::ClientActivityMode;
use morino_ui_surface::plugin::ResourceKey;
use morino_ui_workspace::snapshot::{DaemonEndpointSummary, DaemonRow, MemberFeedState, SequencedNotificationDelta, Snapshot};

use super::{
    model::{IncomingNotificationEvent, NotificationAggregator, RoutingNotice},
    policy::{DeliveryTracker, desired_badge_count, evaluate_delivery},
    router::{ActivationAction, NotificationRouter, PENDING_ACTIVATION_TTL},
};
use crate::platform::notifications::NotifierAvailability;

fn make_record(
    id: &str,
    disposition: NotificationDisposition,
    severity: NotificationSeverity,
    revision: u64,
    updated_at_ms: u64,
) -> NotificationRecord {
    NotificationRecord {
        id: NotificationId::parse(id).unwrap(),
        key: NotificationKey::new(NotificationProducer::sessions(), format!("k-{id}")).unwrap(),
        template: NotificationTemplate::SessionTurnCompleted,
        args: NotificationArgs {
            workspace_label: Some("Alpha".into()),
            session_label: Some("Build".into()),
            summary: None,
            detail_code: None,
        },
        severity,
        disposition,
        target: NotificationTarget {
            workspace_id: WorkspaceId::parse("ws-1").unwrap(),
            resource: NotificationResource::Session {
                session_id: SessionId::new("s-1"),
            },
            focus: None,
        },
        service_epoch: 1,
        created_at_ms: updated_at_ms,
        updated_at_ms,
        revision,
        read_at_ms: None,
        resolved_at_ms: None,
        resolution: None,
    }
}

fn daemon_row(backend: &str, connected: bool) -> DaemonRow {
    let b = BackendId::parse(backend).unwrap();
    DaemonRow {
        id: None,
        key: backend.into(),
        label: backend.into(),
        primary: false,
        endpoint: DaemonEndpointSummary::Remote {
            host: "127.0.0.1".into(),
            port: 9000,
        },
        service: Some(ServiceId {
            backend: b.clone(),
            epoch: 1,
        }),
        hostname: Some(format!("{backend}.local")),
        verified_backend: Some(b),
        connecting: false,
        connected,
        connect_supported: true,
        can_manage_host: false,
        can_manage_pairing: false,
        member_feed: MemberFeedState::Live,
        link_health: None,
        reconnect: Default::default(),
        error: None,
        color: None,
        app_version: None,
        install_mode: None,
        can_upgrade: false,
        update_channel: None,
        upstream_auth_endpoint_id: None,
        upstream_auth_label: None,
        upstream_auth_url: None,
        registry_version: None,
        projects: Vec::new(),
        workspaces: Vec::new(),
    }
}

#[test]
fn delivery_matrix_covers_visibility_activity_severity_permissions_and_prefs() {
    let prefs = NotificationPreferences::default();
    let task = make_record(
        "t1",
        NotificationDisposition::Task,
        NotificationSeverity::Warning,
        1,
        10,
    );
    let error = make_record(
        "e1",
        NotificationDisposition::Event,
        NotificationSeverity::Error,
        1,
        10,
    );
    let done = make_record(
        "c1",
        NotificationDisposition::Event,
        NotificationSeverity::Success,
        1,
        10,
    );

    // Foreground + visible suppresses banner and auto-marks read for all kinds.
    for rec in [&task, &error, &done] {
        let d = evaluate_delivery(
            rec,
            true,
            ClientActivityMode::ForegroundActive,
            true,
            &prefs,
            NotifierAvailability::Authorized,
            false,
        );
        assert!(!d.show_banner);
        assert!(d.auto_mark_read);
    }

    // Foreground + not visible: banner for Task & Error only, center-only for completion.
    assert!(
        evaluate_delivery(
            &task,
            true,
            ClientActivityMode::ForegroundActive,
            false,
            &prefs,
            NotifierAvailability::Authorized,
            false,
        )
        .show_banner
    );
    assert!(
        evaluate_delivery(
            &error,
            true,
            ClientActivityMode::ForegroundActive,
            false,
            &prefs,
            NotifierAvailability::Authorized,
            false,
        )
        .show_banner
    );
    assert!(
        !evaluate_delivery(
            &done,
            true,
            ClientActivityMode::ForegroundActive,
            false,
            &prefs,
            NotifierAvailability::Authorized,
            false,
        )
        .show_banner
    );

    // Background / VisibleUnfocused: completion depends on notify_on_completion.
    assert!(
        evaluate_delivery(
            &done,
            true,
            ClientActivityMode::Background,
            false,
            &prefs,
            NotifierAvailability::Authorized,
            false,
        )
        .show_banner
    );
    let mut no_completion = prefs;
    no_completion.notify_on_completion = false;
    assert!(
        !evaluate_delivery(
            &done,
            true,
            ClientActivityMode::VisibleUnfocused,
            false,
            &no_completion,
            NotifierAvailability::Authorized,
            false,
        )
        .show_banner
    );
    assert!(
        evaluate_delivery(
            &task,
            true,
            ClientActivityMode::Background,
            false,
            &no_completion,
            NotifierAvailability::Authorized,
            false,
        )
        .show_banner
    );

    // Background with remote push registered suppresses local Task banners (remote wins)
    // while keeping Event banners eligible.
    assert!(
        !evaluate_delivery(
            &task,
            true,
            ClientActivityMode::Background,
            false,
            &prefs,
            NotifierAvailability::Authorized,
            true,
        )
        .show_banner
    );
    assert!(
        !evaluate_delivery(
            &task,
            true,
            ClientActivityMode::SystemSuspended,
            false,
            &prefs,
            NotifierAvailability::Authorized,
            true,
        )
        .show_banner
    );
    assert!(
        evaluate_delivery(
            &done,
            true,
            ClientActivityMode::Background,
            false,
            &prefs,
            NotifierAvailability::Authorized,
            true,
        )
        .show_banner
    );
    assert!(
        evaluate_delivery(
            &task,
            true,
            ClientActivityMode::VisibleUnfocused,
            false,
            &prefs,
            NotifierAvailability::Authorized,
            true,
        )
        .show_banner
    );

    // Non-deliverable baseline never shows banners.
    assert!(
        !evaluate_delivery(
            &task,
            false,
            ClientActivityMode::Background,
            false,
            &prefs,
            NotifierAvailability::Authorized,
            false,
        )
        .show_banner
    );

    // Denied / NeedsBundle / Unsupported / disabled always stay center-only.
    for availability in [
        NotifierAvailability::Denied,
        NotifierAvailability::NeedsBundle,
        NotifierAvailability::Unsupported,
        NotifierAvailability::NotDetermined,
    ] {
        assert!(
            !evaluate_delivery(
                &task,
                true,
                ClientActivityMode::Background,
                false,
                &prefs,
                availability,
                false,
            )
            .show_banner
        );
    }
    let mut disabled = prefs;
    disabled.system_enabled = false;
    assert!(
        !evaluate_delivery(
            &task,
            true,
            ClientActivityMode::Background,
            false,
            &disabled,
            NotifierAvailability::Authorized,
            false,
        )
        .show_banner
    );

    // Badge preference gates unread count.
    assert_eq!(desired_badge_count(5, &prefs), 5);
    let mut no_badge = prefs;
    no_badge.badge_enabled = false;
    assert_eq!(desired_badge_count(5, &no_badge), 0);
}

#[test]
fn tracker_deduplicates_revision_and_withdraws_once() {
    let mut tracker = DeliveryTracker::default();
    let backend = BackendId::parse("b1").unwrap();
    let id = NotificationId::parse("n-1").unwrap();

    assert!(tracker.record_delivered(&backend, &id, 1));
    assert!(!tracker.record_delivered(&backend, &id, 1));
    assert!(tracker.record_delivered(&backend, &id, 2));
    assert!(!tracker.record_delivered(&backend, &id, 1));

    assert_eq!(
        tracker.take_withdrawal(&backend, &id).unwrap().as_str(),
        "morino:b1:n-1"
    );
    assert!(tracker.take_withdrawal(&backend, &id).is_none());
}

#[test]
fn aggregator_isolates_multi_host_ids_preserves_offline_and_sorts_pending_first() {
    let b1 = BackendId::parse("b1").unwrap();
    let b2 = BackendId::parse("b2").unwrap();
    let task_b1 = make_record(
        "shared-id",
        NotificationDisposition::Task,
        NotificationSeverity::Warning,
        1,
        10,
    );
    let mut event_b2 = make_record(
        "shared-id",
        NotificationDisposition::Event,
        NotificationSeverity::Success,
        1,
        50,
    );
    event_b2.read_at_ms = Some(50);

    let mut snap = Snapshot::connecting(1);
    snap.daemons = vec![daemon_row("b1", true), daemon_row("b2", true)];
    let mut baselines = HashMap::new();
    baselines.insert(
        b1.clone(),
        Arc::new(NotificationBaseline {
            backend: b1.clone(),
            service_epoch: 1,
            records: vec![task_b1.clone()],
            unread_count: 1,
            pending_count: 1,
        }),
    );
    baselines.insert(
        b2.clone(),
        Arc::new(NotificationBaseline {
            backend: b2.clone(),
            service_epoch: 1,
            records: vec![event_b2],
            unread_count: 0,
            pending_count: 0,
        }),
    );
    snap.notification_baselines = Arc::new(baselines);

    let mut agg = NotificationAggregator::default();
    let events = agg.sync_snapshot(&snap);
    assert!(events.is_empty(), "initial baseline produces no deliverable events");
    let view = agg.build_view(NotifierAvailability::Authorized, None, None, 0);
    assert_eq!(view.items.len(), 2);
    assert_eq!(view.items[0].backend, b1, "pending task sorts ahead of newer event");
    assert_eq!(view.unread_count, 1);
    assert_eq!(view.pending_count, 1);

    // Offline host b1 retains cached record marked offline.
    snap.daemons = vec![daemon_row("b1", false), daemon_row("b2", true)];
    snap.notification_baselines = Arc::new(
        snap.notification_baselines
            .iter()
            .filter(|(k, _)| *k == &b2)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    );
    agg.sync_snapshot(&snap);
    let view = agg.build_view(NotifierAvailability::Authorized, None, None, 0);
    assert_eq!(view.items.len(), 2);
    assert!(view.any_host_offline);
    assert!(!view.items.iter().find(|i| i.backend == b1).unwrap().host_online);

    // Sequenced delta on b2 emits once and ignores replays.
    let new_rec = make_record(
        "n-new",
        NotificationDisposition::Event,
        NotificationSeverity::Error,
        1,
        90,
    );
    snap.notification_deltas = Arc::new(vec![SequencedNotificationDelta {
        seq: 1,
        backend: b2.clone(),
        delta: NotificationDelta::Upsert {
            record: new_rec.clone(),
            deliverable: true,
        },
    }]);
    let evs = agg.sync_snapshot(&snap);
    assert_eq!(
        evs,
        vec![IncomingNotificationEvent::Upsert {
            backend: b2.clone(),
            record: new_rec,
            deliverable: true,
        }]
    );
    assert!(agg.sync_snapshot(&snap).is_empty());

    // ReadChanged on b1 resolves withdrawal tracking signal.
    snap.notification_deltas = Arc::new(vec![SequencedNotificationDelta {
        seq: 2,
        backend: b1.clone(),
        delta: NotificationDelta::Resolved {
            id: task_b1.id,
            revision: 2,
            resolved_at_ms: 100,
            resolution: NotificationResolution::SourceResolved,
        },
    }]);
    let evs = agg.sync_snapshot(&snap);
    assert_eq!(evs.len(), 1);
    assert!(matches!(evs[0], IncomingNotificationEvent::Resolved { .. }));
}

#[test]
fn router_handles_same_ws_cross_ws_cold_start_and_offline_fallback() {
    let b1 = BackendId::parse("b1").unwrap();
    let ws1 = WorkspaceKey {
        backend: b1.clone(),
        workspace: WorkspaceId::parse("ws-1").unwrap(),
    };
    let ws2 = WorkspaceKey {
        backend: b1.clone(),
        workspace: WorkspaceId::parse("ws-2").unwrap(),
    };
    let rec = make_record(
        "n-1",
        NotificationDisposition::Task,
        NotificationSeverity::Warning,
        1,
        10,
    );
    let mut snap = Snapshot::connecting(1);
    snap.daemons = vec![daemon_row("b1", true)];
    snap.notification_baselines = Arc::new(
        [(
            b1.clone(),
            Arc::new(NotificationBaseline {
                backend: b1.clone(),
                service_epoch: 1,
                records: vec![rec.clone()],
                unread_count: 1,
                pending_count: 1,
            }),
        )]
        .into_iter()
        .collect(),
    );
    let mut agg = NotificationAggregator::default();
    agg.sync_snapshot(&snap);

    let mut router = NotificationRouter::default();
    let now = Instant::now();
    let expected_key = SessionKey {
        workspace: ws1.clone(),
        session: SessionId::new("s-1"),
    };
    let expected_resource =
        ResourceKey::new("session", serde_json::to_string(&expected_key).unwrap()).to_string();
    // Same workspace opens immediately with canonical JSON SessionKey resource and marks read.
    let actions = router.route_authoritative(
        b1.clone(),
        rec.id.clone(),
        &agg,
        Some(&ws1),
        Some(&ws1),
        now,
    );
    assert!(actions.contains(&ActivationAction::ActivateApp));
    assert!(actions.contains(&ActivationAction::MarkRead {
        backend: b1.clone(),
        id: rec.id.clone(),
    }));
    let opened_resource = actions.iter().find_map(|a| match a {
        ActivationAction::OpenPanel { kind, resource } if kind == "session" => Some(resource),
        _ => None,
    });
    assert_eq!(opened_resource, Some(&expected_resource));
    let (_, raw_key) = opened_resource.unwrap().split_once(':').unwrap();
    assert_eq!(
        serde_json::from_str::<SessionKey>(raw_key).unwrap(),
        expected_key
    );

    // Cross workspace switches first, waits for surface layout restore, then opens canonically.
    let actions = router.route_authoritative(
        b1.clone(),
        rec.id.clone(),
        &agg,
        Some(&ws2),
        Some(&ws2),
        now,
    );
    assert!(actions.iter().any(|a| matches!(a, ActivationAction::SwitchWorkspace(_))));
    assert!(router.poll_pending(&agg, Some(&ws1), Some(&ws2), now).is_empty());
    let deferred = router.poll_pending(&agg, Some(&ws1), Some(&ws1), now);
    assert_eq!(
        deferred,
        vec![ActivationAction::OpenPanel {
            kind: "session".to_owned(),
            resource: expected_resource.clone(),
        }]
    );

    // Active workspace matches target while surface layout restore is still in flight:
    // defer without emitting a redundant SwitchWorkspace.
    let in_flight = router.route_authoritative(
        b1.clone(),
        rec.id.clone(),
        &agg,
        Some(&ws1),
        Some(&ws2),
        now,
    );
    assert!(!in_flight.iter().any(|a| matches!(a, ActivationAction::SwitchWorkspace(_))));
    assert!(!in_flight.iter().any(|a| matches!(a, ActivationAction::OpenPanel { .. })));
    assert_eq!(
        router.poll_pending(&agg, Some(&ws1), Some(&ws1), now),
        vec![ActivationAction::OpenPanel {
            kind: "session".to_owned(),
            resource: expected_resource,
        }]
    );

    // Offline host falls back to Notification Center with HostOffline notice.
    snap.daemons = vec![daemon_row("b1", false)];
    snap.notification_baselines = Arc::default();
    agg.sync_snapshot(&snap);
    let offline = router.route_authoritative(
        b1.clone(),
        rec.id.clone(),
        &agg,
        Some(&ws1),
        Some(&ws1),
        now,
    );
    assert!(offline.contains(&ActivationAction::OpenNotificationCenter {
        highlight: Some((b1.clone(), rec.id.clone())),
        notice: Some(RoutingNotice::HostOffline),
    }));

    // Cold-start activation times out cleanly into Notification Center.
    let empty_agg = NotificationAggregator::default();
    let cold = router.route_authoritative(b1.clone(), rec.id.clone(), &empty_agg, None, None, now);
    assert_eq!(cold, vec![ActivationAction::ActivateApp]);
    let expired = router.poll_pending(
        &empty_agg,
        None,
        None,
        now + PENDING_ACTIVATION_TTL + Duration::from_secs(1),
    );
    assert_eq!(
        expired,
        vec![ActivationAction::OpenNotificationCenter {
            highlight: Some((b1, rec.id)),
            notice: Some(RoutingNotice::HostOffline),
        }]
    );
}

#[test]
fn optimistic_clear_recent_keeps_pending_tasks_and_emits_pruned_events() {
    let b1 = BackendId::parse("b1").unwrap();
    let pending = make_record(
        "p1",
        NotificationDisposition::Task,
        NotificationSeverity::Warning,
        1,
        10,
    );
    let mut resolved = make_record(
        "r1",
        NotificationDisposition::Task,
        NotificationSeverity::Warning,
        2,
        20,
    );
    resolved.resolved_at_ms = Some(20);
    resolved.resolution = Some(NotificationResolution::SourceResolved);
    let event = make_record(
        "e1",
        NotificationDisposition::Event,
        NotificationSeverity::Success,
        1,
        30,
    );

    let mut snap = Snapshot::connecting(1);
    snap.daemons = vec![daemon_row("b1", true)];
    snap.notification_baselines = Arc::new(
        [(
            b1.clone(),
            Arc::new(NotificationBaseline {
                backend: b1.clone(),
                service_epoch: 1,
                records: vec![pending.clone(), resolved.clone(), event.clone()],
                unread_count: 2,
                pending_count: 1,
            }),
        )]
        .into_iter()
        .collect(),
    );

    let mut agg = NotificationAggregator::default();
    agg.sync_snapshot(&snap);

    let removed = agg.optimistic_clear_recent(&b1);
    assert_eq!(removed.len(), 2);
    assert!(removed.contains(&resolved.id));
    assert!(removed.contains(&event.id));
    assert!(!removed.contains(&pending.id));
    let view = agg.build_view(NotifierAvailability::Authorized, None, None, 0);
    assert_eq!(view.items.len(), 1);
    assert_eq!(view.items[0].record.id, pending.id);
    assert_eq!(view.pending_count, 1);
    assert_eq!(view.unread_count, 1);

    // Incoming Pruned delta from another client surfaces as IncomingNotificationEvent::Pruned.
    snap.notification_deltas = Arc::new(vec![SequencedNotificationDelta {
        seq: 1,
        backend: b1.clone(),
        delta: NotificationDelta::Pruned {
            ids: vec![event.id.clone()],
        },
    }]);
    let events = agg.sync_snapshot(&snap);
    assert!(events.contains(&IncomingNotificationEvent::Pruned {
        backend: b1,
        ids: vec![event.id],
    }));
}

#[test]
fn optimistic_clear_recent_and_mark_all_read_survive_unchanged_snapshot_resyncs() {
    let b1 = BackendId::parse("b1").unwrap();
    let pending = make_record(
        "p1",
        NotificationDisposition::Task,
        NotificationSeverity::Warning,
        1,
        10,
    );
    let mut resolved = make_record(
        "r1",
        NotificationDisposition::Task,
        NotificationSeverity::Warning,
        2,
        20,
    );
    resolved.resolved_at_ms = Some(20);
    resolved.resolution = Some(NotificationResolution::SourceResolved);
    let event = make_record(
        "e1",
        NotificationDisposition::Event,
        NotificationSeverity::Success,
        1,
        30,
    );

    let mut snap = Snapshot::connecting(1);
    snap.daemons = vec![daemon_row("b1", true)];
    snap.notification_baselines = Arc::new(
        [(
            b1.clone(),
            Arc::new(NotificationBaseline {
                backend: b1.clone(),
                service_epoch: 1,
                records: vec![pending.clone(), resolved.clone(), event.clone()],
                unread_count: 2,
                pending_count: 1,
            }),
        )]
        .into_iter()
        .collect(),
    );

    let mut agg = NotificationAggregator::default();
    agg.sync_snapshot(&snap);

    let removed = agg.optimistic_clear_recent(&b1);
    assert_eq!(removed.len(), 2);
    // Repeated sync with the exact same Arc baseline must not clobber optimistic clear.
    agg.sync_snapshot(&snap);
    let view = agg.build_view(NotifierAvailability::Authorized, None, None, 0);
    assert_eq!(view.items.len(), 1);
    assert_eq!(view.items[0].record.id, pending.id);
    assert_eq!(view.unread_count, 1);

    let marked = agg.optimistic_mark_all_read(&b1, 200);
    assert_eq!(marked, vec![pending.id.clone()]);
    // Repeated sync with the exact same Arc baseline must not clobber optimistic mark-all-read.
    agg.sync_snapshot(&snap);
    let view = agg.build_view(NotifierAvailability::Authorized, None, None, 0);
    assert_eq!(view.unread_count, 0);

    // A new baseline Arc replaces local state cleanly.
    snap.notification_baselines = Arc::new(
        [(
            b1.clone(),
            Arc::new(NotificationBaseline {
                backend: b1.clone(),
                service_epoch: 1,
                records: vec![pending.clone(), event.clone()],
                unread_count: 2,
                pending_count: 1,
            }),
        )]
        .into_iter()
        .collect(),
    );
    agg.sync_snapshot(&snap);
    let view = agg.build_view(NotifierAvailability::Authorized, None, None, 0);
    assert_eq!(view.items.len(), 2);
    assert_eq!(view.unread_count, 2);

    // Dropping the baseline offline resets synced_baseline so reconnect resyncs cleanly.
    let saved = snap.notification_baselines.clone();
    snap.daemons = vec![daemon_row("b1", false)];
    snap.notification_baselines = Arc::default();
    agg.sync_snapshot(&snap);
    let _ = agg.optimistic_clear_recent(&b1);
    assert_eq!(
        agg.build_view(NotifierAvailability::Authorized, None, None, 0)
            .items
            .len(),
        1
    );

    snap.daemons = vec![daemon_row("b1", true)];
    snap.notification_baselines = saved;
    agg.sync_snapshot(&snap);
    let view = agg.build_view(NotifierAvailability::Authorized, None, None, 0);
    assert_eq!(view.items.len(), 2);
    assert_eq!(view.unread_count, 2);
}
