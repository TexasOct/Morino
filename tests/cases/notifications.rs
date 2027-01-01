//! Real-daemon multi-client E2E coverage for `notifications.v1`.
#![cfg(unix)]

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use morino_api::{
    BackendId, ErrorCode, ServiceId,
    notifications::NotificationBaseline,
    observe::{Baseline, Interest, Status},
};
use morino_client::{LocalDaemon, RemoteClient, RemoteError};
use morino_domain::{
    notification::{
        NotificationArgs, NotificationDisposition, NotificationId, NotificationKey,
        NotificationProducer, NotificationRecord, NotificationResolution, NotificationResource,
        NotificationSeverity, NotificationTarget, NotificationTemplate,
    },
    workspace::WorkspaceId,
};
use morino_service_tests::process::SpawnedDaemon;
use morino_store::notifications::{NotificationJournal, NotificationJournalDocument};
use morino_ui_core::ipc::{
    inbound::SubscriptionFrame, observe::PreparedOpen, subscription::BoundSubscription,
};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    ids::{WireBackendId, WireServiceId},
    lifecycle::WireSubscriptionEventBody,
    notifications::{
        FEATURE_NOTIFICATIONS, OPERATION_NOTIFICATIONS_COMMAND, OPERATION_OBSERVE_NOTIFICATIONS,
        WireNotificationCommand, WireNotificationCommandReply, WireNotificationCommandRequest,
    },
    observe::{Receiver, WireChange, WireDelivery},
};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

struct DaemonFixture {
    dir: tempfile::TempDir,
    socket: PathBuf,
    data: PathBuf,
    daemon: Option<SpawnedDaemon>,
}

impl DaemonFixture {
    fn start(prefix: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in("/tmp")
            .unwrap();
        let socket = dir.path().join("d.sock");
        let data = dir.path().join("data");
        let daemon = Self::spawn(dir.path(), &socket, &data);
        Self {
            dir,
            socket,
            data,
            daemon: Some(daemon),
        }
    }

    fn spawn(home: &Path, socket: &Path, data: &Path) -> SpawnedDaemon {
        let program = std::env::var_os("MORINO_TEST_DAEMON")
            .expect("run through scripts/test_client_daemon.py -- <test command>");
        SpawnedDaemon::from_local(
            LocalDaemon::start_with_environment(
                program,
                socket,
                data,
                None,
                "notifications-e2e",
                "test",
                &[
                    ("SHELL", "/bin/sh"),
                    ("HOME", home.to_str().expect("UTF-8 home path")),
                ],
            )
            .unwrap(),
        )
    }

    fn stop(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            daemon.shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.socket.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn restart(&mut self) {
        self.stop();
        self.daemon = Some(Self::spawn(self.dir.path(), &self.socket, &self.data));
    }

    fn connect(&self, name: &str) -> (Arc<RemoteClient>, ServiceId) {
        let hello = morino_client::hello_for_socket(&self.socket, name, "test").unwrap();
        let transport = morino_transport::connect_unix(&self.socket).unwrap();
        let (client, bootstrap) =
            RemoteClient::connect_with_output(transport, &hello, None).unwrap();
        assert!(
            bootstrap
                .capabilities
                .features
                .iter()
                .any(|f| f == FEATURE_NOTIFICATIONS),
            "daemon must advertise {FEATURE_NOTIFICATIONS}"
        );
        (client, bootstrap.service.to_api().unwrap())
    }
}

struct TestStream {
    _client: Arc<RemoteClient>,
    stream: BoundSubscription,
    receiver: Receiver,
}

impl TestStream {
    fn open(client: Arc<RemoteClient>, service: &ServiceId) -> (Self, NotificationBaseline) {
        let open = PreparedOpen::new(
            client.requests(),
            service,
            Interest::Notifications {
                backend: service.backend.clone(),
            },
            OPERATION_OBSERVE_NOTIFICATIONS,
        )
        .unwrap();
        let stream = BoundSubscription::register(client.requests().clone(), open.subscription(), None);
        let (receiver, ack) = open.send(Some(thread::current())).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if ack.try_ack(client.requests()).unwrap().is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "timed out waiting for observe ack");
            thread::sleep(Duration::from_millis(10));
        }
        let mut this = Self {
            _client: client,
            stream,
            receiver,
        };
        let baseline = this.wait_for(|_| true);
        (this, baseline)
    }

    fn wait_for(
        &mut self,
        mut predicate: impl FnMut(&NotificationBaseline) -> bool,
    ) -> NotificationBaseline {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            while let Some(frame) = self.stream.queue().pop() {
                let SubscriptionFrame::Event(event) = frame else {
                    panic!("unexpected non-event frame on notifications stream: {frame:?}");
                };
                let WireSubscriptionEventBody::NotificationObservation { observation } =
                    event.event
                else {
                    panic!("unexpected event body on notifications stream");
                };
                if let WireDelivery::Change { value, .. } = &observation.delivery {
                    assert!(matches!(value.as_ref(), WireChange::Notifications(_)));
                }
                self.receiver.receive(*observation).unwrap();
                if let (Status::Observing(_), Some(Baseline::Notifications(snapshot))) =
                    (self.receiver.state().status(), self.receiver.value())
                    && predicate(snapshot)
                {
                    return snapshot.clone();
                }
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for notifications baseline/delta"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn next_read_changed(&mut self, id: &NotificationId, expect_read: bool) -> NotificationBaseline {
        let mut saw_read_delta = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            while let Some(frame) = self.stream.queue().pop() {
                let SubscriptionFrame::Event(event) = frame else {
                    panic!("unexpected non-event frame on notifications stream: {frame:?}");
                };
                let WireSubscriptionEventBody::NotificationObservation { observation } =
                    event.event
                else {
                    panic!("unexpected event body on notifications stream");
                };
                if let WireDelivery::Change { value, .. } = &observation.delivery
                    && let WireChange::Notifications(
                        morino_wire::notifications::WireNotificationDelta::ReadChanged {
                            id: delta_id,
                            read_at_ms,
                            ..
                        },
                    ) = value.as_ref()
                    && delta_id == id
                    && read_at_ms.is_some() == expect_read
                {
                    saw_read_delta = true;
                }
                self.receiver.receive(*observation).unwrap();
                if saw_read_delta
                    && let (Status::Observing(_), Some(Baseline::Notifications(snapshot))) =
                        (self.receiver.state().status(), self.receiver.value())
                {
                    return snapshot.clone();
                }
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for ReadChanged delta for {id}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn send_command(
    client: &RemoteClient,
    service: &ServiceId,
    command: WireNotificationCommand,
) -> Result<WireNotificationCommandReply, RemoteError> {
    let request = WireNotificationCommandRequest {
        schema: WIRE_SCHEMA_VERSION,
        service: WireServiceId::from(service),
        command,
    };
    client.call(
        OPERATION_NOTIFICATIONS_COMMAND,
        serde_json::to_value(request).unwrap(),
    )
}

#[test]
fn notifications_reconcile_persist_reject_wrong_backend_and_broadcast_read_state() {
    let mut fixture = DaemonFixture::start("morino-notif-e2e-");
    let (client_boot, service_boot) = fixture.connect("boot");
    let backend_id = service_boot.backend.clone();
    drop(client_boot);
    fixture.stop();

    // Seed one prior-epoch pending Task and one unread Event directly into the journal.
    let ts = now_ms();
    let stale_task_id = NotificationId::parse("seed-stale-task").unwrap();
    let event_id = NotificationId::parse("seed-unread-event").unwrap();
    let journal =
        NotificationJournal::open(fixture.data.join("notifications"), backend_id.as_str().into())
            .unwrap();
    let mut doc = NotificationJournalDocument::empty(backend_id.as_str().into());
    doc.next_seq = 10;
    doc.records.push(NotificationRecord {
        id: stale_task_id.clone(),
        key: NotificationKey::new(NotificationProducer::sessions(), "seed:perm:1").unwrap(),
        template: NotificationTemplate::SessionPermissionNeeded,
        args: NotificationArgs {
            workspace_label: Some("Alpha".into()),
            session_label: Some("Seeded".into()),
            summary: None,
            detail_code: None,
        },
        severity: NotificationSeverity::Warning,
        disposition: NotificationDisposition::Task,
        target: NotificationTarget {
            workspace_id: WorkspaceId::parse("ws-seed").unwrap(),
            resource: NotificationResource::Workspace,
            focus: None,
        },
        service_epoch: 0,
        created_at_ms: ts.saturating_sub(2_000),
        updated_at_ms: ts.saturating_sub(2_000),
        revision: 1,
        read_at_ms: None,
        resolved_at_ms: None,
        resolution: None,
    });
    doc.records.push(NotificationRecord {
        id: event_id.clone(),
        key: NotificationKey::new(NotificationProducer::sessions(), "seed:event:1").unwrap(),
        template: NotificationTemplate::SessionTurnCompleted,
        args: NotificationArgs {
            workspace_label: Some("Alpha".into()),
            session_label: Some("Build".into()),
            summary: Some("All checks passed.".into()),
            detail_code: None,
        },
        severity: NotificationSeverity::Success,
        disposition: NotificationDisposition::Event,
        target: NotificationTarget {
            workspace_id: WorkspaceId::parse("ws-seed").unwrap(),
            resource: NotificationResource::Workspace,
            focus: None,
        },
        service_epoch: 0,
        created_at_ms: ts.saturating_sub(1_000),
        updated_at_ms: ts.saturating_sub(1_000),
        revision: 1,
        read_at_ms: None,
        resolved_at_ms: None,
        resolution: None,
    });
    journal.save(&doc).unwrap();

    // Restart daemon: startup reconcile must retire the prior-epoch pending Task.
    fixture.restart();
    let (client_a, service_a) = fixture.connect("client-a");
    let (client_b, service_b) = fixture.connect("client-b");
    assert_eq!(service_a, service_b);

    let (_stream_a, baseline_a) = TestStream::open(client_a.clone(), &service_a);
    let (mut stream_b, baseline_b) = TestStream::open(client_b.clone(), &service_b);
    assert_eq!(baseline_a, baseline_b);
    assert_eq!(baseline_a.pending_count, 0);
    assert_eq!(baseline_a.unread_count, 1);

    let stale = baseline_a
        .records
        .iter()
        .find(|r| r.id == stale_task_id)
        .expect("reconciled task present in recent records");
    assert_eq!(stale.resolution, Some(NotificationResolution::ReconciledStale));
    assert!(!stale.is_pending_task());

    // Wrong backend must be rejected.
    let wrong_service = ServiceId {
        backend: BackendId::parse("other-backend").unwrap(),
        epoch: service_a.epoch,
    };
    let wrong_err = send_command(&client_a, &wrong_service, WireNotificationCommand::MarkAllRead)
        .expect_err("wrong backend must fail");
    match wrong_err {
        RemoteError::Operation(err) => assert_eq!(err.code, ErrorCode::WrongBackend),
        other => panic!("expected WrongBackend error, got {other:?}"),
    }
    let _ = WireBackendId::from_api(&wrong_service.backend);

    // MarkRead(true) broadcasts ReadChanged to client B.
    let reply = send_command(
        &client_a,
        &service_a,
        WireNotificationCommand::MarkRead {
            id: event_id.clone(),
            read: true,
        },
    )
    .unwrap();
    assert_eq!(reply.changed, 1);
    let after_read = stream_b.next_read_changed(&event_id, true);
    assert_eq!(after_read.unread_count, 0);

    // MarkRead(false) restores unread and broadcasts to client B.
    let reply = send_command(
        &client_a,
        &service_a,
        WireNotificationCommand::MarkRead {
            id: event_id.clone(),
            read: false,
        },
    )
    .unwrap();
    assert_eq!(reply.changed, 1);
    let after_unread = stream_b.next_read_changed(&event_id, false);
    assert_eq!(after_unread.unread_count, 1);

    // MarkAllRead clears unread and broadcasts to client B.
    let reply = send_command(&client_a, &service_a, WireNotificationCommand::MarkAllRead).unwrap();
    assert_eq!(reply.changed, 1);
    let after_all = stream_b.next_read_changed(&event_id, true);
    assert_eq!(after_all.unread_count, 0);

    // Restart daemon and verify persistence.
    fixture.restart();
    let (client_c, service_c) = fixture.connect("client-c");
    let (_stream_c, baseline_c) = TestStream::open(client_c, &service_c);
    assert_eq!(baseline_c.pending_count, 0);
    assert_eq!(baseline_c.unread_count, 0);
    let event_after = baseline_c
        .records
        .iter()
        .find(|r| r.id == event_id)
        .expect("event persisted across restart");
    assert!(event_after.is_read());
    let stale_after = baseline_c
        .records
        .iter()
        .find(|r| r.id == stale_task_id)
        .expect("stale task persisted across restart");
    assert_eq!(
        stale_after.resolution,
        Some(NotificationResolution::ReconciledStale)
    );
}
