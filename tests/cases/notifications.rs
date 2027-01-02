//! Real-daemon multi-client E2E coverage for `notifications.v1`.
#![cfg(unix)]

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use morino_api::{
    BackendId, Command, CommandResult, ErrorCode, RequestPoll, ServiceId,
    commands::PromptMode,
    notifications::NotificationBaseline,
    observe::{Baseline, Interest, Status},
};
use morino_client::{
    LocalDaemon, RemoteClient, RemoteError, RemoteWorkspace,
    daemon::ProfileEndpoint,
    service_tests::{Connection, PairInput, pair_with_host},
};
use morino_domain::{
    notification::{
        NotificationArgs, NotificationDisposition, NotificationId, NotificationKey,
        NotificationProducer, NotificationRecord, NotificationResolution, NotificationResource,
        NotificationSeverity, NotificationTarget, NotificationTemplate, PushClientActivity,
        PushPlatform,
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
    catalog::WireWorkspaceDefinition,
    ids::{WireBackendId, WirePath, WireServiceId},
    lifecycle::WireSubscriptionEventBody,
    notifications::{
        FEATURE_NOTIFICATIONS, FEATURE_NOTIFICATIONS_PUSH, OPERATION_NOTIFICATIONS_COMMAND,
        OPERATION_OBSERVE_NOTIFICATIONS, WireNotificationCommand, WireNotificationCommandReply,
        WireNotificationCommandRequest,
    },
    observe::{Receiver, WireChange, WireDelivery},
    pairing::{OPERATION_PAIRING_REVOKE, WirePairingRevoke, WirePairingRevokeResult},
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

    fn next_pruned(&mut self, expected_ids: &[NotificationId]) -> NotificationBaseline {
        let mut saw_pruned_delta = false;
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
                        morino_wire::notifications::WireNotificationDelta::Pruned { ids },
                    ) = value.as_ref()
                    && expected_ids.iter().all(|id| ids.contains(id))
                {
                    saw_pruned_delta = true;
                }
                self.receiver.receive(*observation).unwrap();
                if saw_pruned_delta
                    && let (Status::Observing(_), Some(Baseline::Notifications(snapshot))) =
                        (self.receiver.state().status(), self.receiver.value())
                {
                    return snapshot.clone();
                }
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for Pruned delta containing {expected_ids:?}"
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
    let (mut stream_c, baseline_c) = TestStream::open(client_c.clone(), &service_c);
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

    // ClearRecent removes both non-pending records, broadcasts Pruned to subscribers,
    // and persists across daemon restart.
    let (client_d, service_d) = fixture.connect("client-d");
    assert_eq!(service_c, service_d);
    let reply = send_command(&client_d, &service_d, WireNotificationCommand::ClearRecent).unwrap();
    assert_eq!(reply.changed, 2);
    let after_clear = stream_c.next_pruned(&[stale_task_id, event_id]);
    assert!(after_clear.records.is_empty());
    assert_eq!(after_clear.unread_count, 0);
    assert_eq!(after_clear.pending_count, 0);
    drop(stream_c);
    drop(client_c);
    drop(client_d);

    fixture.restart();
    let (client_e, service_e) = fixture.connect("client-e");
    let (_stream_e, baseline_e) = TestStream::open(client_e, &service_e);
    assert!(baseline_e.records.is_empty());
    assert_eq!(baseline_e.unread_count, 0);
    assert_eq!(baseline_e.pending_count, 0);
}

#[test]
fn paired_device_push_registration_outbox_410_pruning_and_revocation() {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{
            Mutex,
            atomic::{AtomicBool, AtomicU16, Ordering},
        },
    };

    let program = std::env::var_os("MORINO_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let dir = tempfile::Builder::new()
        .prefix("morino-push-e2e-")
        .tempdir_in("/tmp")
        .unwrap();
    let project_dir = dir.path().join("push-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project_root = project_dir.canonicalize().unwrap();
    std::fs::write(project_root.join("README.md"), "# Push Demo\n").unwrap();

    // Local mock push gateway returning configurable HTTP status.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let gateway_url = format!("http://{}", listener.local_addr().unwrap());
    let next_status = Arc::new(AtomicU16::new(200));
    let stop_gateway = Arc::new(AtomicBool::new(false));
    let captured: Arc<Mutex<Vec<(String, Option<String>, serde_json::Value)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let gateway_thread = thread::spawn({
        let next_status = Arc::clone(&next_status);
        let stop_gateway = Arc::clone(&stop_gateway);
        let captured = Arc::clone(&captured);
        move || {
            while !stop_gateway.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = vec![0u8; 8192];
                let mut total = 0usize;
                let mut header_end = None;
                let mut content_length = 0usize;
                loop {
                    let Ok(n) = stream.read(&mut buf[total..]) else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    total += n;
                    if header_end.is_none()
                        && let Some(pos) = buf[..total].windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&buf[..pos]);
                        for line in headers.lines().skip(1) {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_length = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && total >= end + content_length
                    {
                        break;
                    }
                }
                if let Some(end) = header_end {
                    let header_str = String::from_utf8_lossy(&buf[..end - 4]);
                    let mut lines = header_str.lines();
                    let request_line = lines.next().unwrap_or_default().to_owned();
                    let authorization = lines.find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("authorization")
                            .then(|| v.trim().to_owned())
                    });
                    let body = serde_json::from_slice(&buf[end..end + content_length])
                        .unwrap_or(serde_json::Value::Null);
                    captured
                        .lock()
                        .unwrap()
                        .push((request_line, authorization, body));
                    let status = next_status.load(Ordering::Acquire);
                    let resp = format!(
                        "HTTP/1.1 {status} Mock\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            }
        }
    });

    let socket_a = dir.path().join("a.sock");
    let socket_b = dir.path().join("b.sock");
    let data_b = dir.path().join("data-b");
    let _daemon_a = SpawnedDaemon::from_local(
        LocalDaemon::start(
            program.clone(),
            &socket_a,
            dir.path().join("data-a"),
            None,
            "push-e2e-a",
            "test",
        )
        .unwrap(),
    );
    let daemon_b = SpawnedDaemon::from_local(
        LocalDaemon::start_with_environment(
            program,
            &socket_b,
            &data_b,
            None,
            "push-e2e-b",
            "test",
            &[
                ("MORINO_DAEMON_FIXTURE_AGENT", "1"),
                ("MORINO_PUSH_ALLOW_LOOPBACK_HTTP", "1"),
                ("HOME", dir.path().to_str().unwrap()),
            ],
        )
        .unwrap(),
    );

    // 1. Daemon advertises notifications.push.v1; local Unix client is rejected for push registration.
    let hello_b = morino_client::hello_for_socket(&socket_b, "local-check", "test").unwrap();
    let (local_b, boot_b) =
        RemoteClient::connect_with_output(morino_transport::connect_unix(&socket_b).unwrap(), &hello_b, None)
            .unwrap();
    assert!(
        boot_b
            .capabilities
            .features
            .iter()
            .any(|f| f == FEATURE_NOTIFICATIONS_PUSH),
        "daemon must advertise {FEATURE_NOTIFICATIONS_PUSH}"
    );
    let service_b = boot_b.service.to_api().unwrap();
    for rejected_cmd in [
        WireNotificationCommand::RegisterPush {
            platform: PushPlatform::Apns,
            gateway_url: gateway_url.clone(),
            send_token: "tok-local".into(),
        },
        WireNotificationCommand::UnregisterPush,
    ] {
        let err = send_command(&local_b, &service_b, rejected_cmd)
            .expect_err("unix client must not register/unregister device push");
        match err {
            RemoteError::Operation(e) => assert_eq!(e.code, ErrorCode::Rejected),
            other => panic!("expected Rejected, got {other:?}"),
        }
    }
    drop(local_b);

    let control_b = daemon_b.control();
    control_b
        .register_project(&project_root, "Secret Push Project", None)
        .unwrap();
    control_b
        .select_project_agent(&project_root, "fixture")
        .unwrap();
    let ws = control_b
        .register_workspace(WireWorkspaceDefinition {
            id: "ws-push".into(),
            project: WirePath::from_path(&project_root).unwrap(),
            checkout: None,
            name: "Secret Workspace Title".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();

    // 2. Pair a real mTLS device against daemon_b.
    let pairing = control_b.pairing_begin(&service_b).unwrap();
    let client_dir = dir.path().join("client");
    std::fs::create_dir_all(&client_dir).unwrap();
    let pair_dir = client_dir.join("paired-credentials");
    let pair_input = PairInput {
        endpoints: vec!["127.0.0.1".into()],
        port: pairing.port,
        pin: pairing.pin.clone(),
        code: Some(pairing.code.clone()),
        token: None,
        device_name: "Push Phone".into(),
        user_override: None,
    };
    let pair_thread = thread::spawn(move || pair_with_host(pair_input, &pair_dir));
    let deadline = Instant::now() + Duration::from_secs(10);
    let request_id = loop {
        let status = control_b.pairing_status(&service_b).unwrap();
        if let Some(pending) = status
            .pending
            .iter()
            .find(|p| p.device_name == "Push Phone")
        {
            break pending.request_id.clone();
        }
        assert!(Instant::now() < deadline, "pairing approval timed out");
        thread::sleep(Duration::from_millis(25));
    };
    control_b
        .pairing_decide(&service_b, request_id, true)
        .unwrap();
    let completed = pair_thread.join().unwrap().unwrap();
    let device_id = match &completed.draft.endpoint {
        ProfileEndpoint::PairedTls { device_id, .. } => device_id.clone(),
        other => panic!("expected PairedTls, got {other:?}"),
    };

    let connection = Connection::start_isolated(socket_a, client_dir).unwrap();
    let wait_snapshot =
        |predicate: &dyn Fn(&morino_ui_workspace::snapshot::Snapshot) -> bool, label: &str| {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                if let Some(model) = connection.take() {
                    assert!(model.error.is_none(), "worker failed at {label}: {:?}", model.error);
                    if predicate(&model) {
                        return model;
                    }
                }
                assert!(Instant::now() < deadline, "snapshot deadline: {label}");
                thread::sleep(Duration::from_millis(10));
            }
        };
    wait_snapshot(&|m| m.connected, "daemon_a connected");
    connection
        .add_paired_and_connect(completed.draft, completed.expected_backend)
        .unwrap()
        .recv_timeout(Duration::from_secs(15))
        .unwrap()
        .unwrap();
    wait_snapshot(
        &|m| {
            m.daemon_for_backend(&ws.backend)
                .is_some_and(|row| row.connected && row.workspaces.iter().any(|w| w.key == ws))
        },
        "paired host connected",
    );
    let select_req = connection.select(ws.clone()).unwrap();
    wait_snapshot(
        &|m| {
            m.request == select_req
                && m.status == morino_ui_workspace::snapshot::Status::Observing
                && m.selected.as_ref() == Some(&ws)
        },
        "paired workspace observing",
    );
    let lane = connection.workspace_lane(&ws).expect("paired lane");

    // 3. Register push on paired lane and mark client Parked.
    let reg_reply = send_command(
        lane.client(),
        &service_b,
        WireNotificationCommand::RegisterPush {
            platform: PushPlatform::Apns,
            gateway_url: gateway_url.clone(),
            send_token: "tok-e2e-1".into(),
        },
    )
    .unwrap();
    assert_eq!(reg_reply.changed, 1);
    let presence_reply = send_command(
        lane.client(),
        &service_b,
        WireNotificationCommand::ReportPresence {
            activity: PushClientActivity::Parked,
        },
    )
    .unwrap();
    assert_eq!(presence_reply.changed, 1);

    // Trigger a real fixture permission Task via a separate local Unix workspace client.
    let complete = |handle: morino_api::RequestHandle<CommandResult>| -> CommandResult {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match handle.try_poll() {
                Ok(RequestPoll::Ready(res)) => return res.expect("command outcome"),
                Err(err) => panic!("command failed: {err:?}"),
                Ok(RequestPoll::Pending) => {
                    assert!(Instant::now() < deadline, "command deadline");
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    };
    let unix_ws = RemoteWorkspace::open_key(
        &socket_b,
        ws.clone(),
        morino_protocol::ClientIdentity {
            name: "trigger".into(),
            version: "test".into(),
        },
    )
    .unwrap();
    let backend = unix_ws.backend();
    let CommandResult::SessionCreated(session_1) = complete(
        backend
            .command(Command::CreateSession {
                workspace: ws.clone(),
            })
            .unwrap(),
    ) else {
        panic!("expected SessionCreated");
    };
    complete(
        backend
            .command(Command::OpenSession {
                session: session_1.clone(),
            })
            .unwrap(),
    );
    complete(
        backend
            .command(Command::Prompt {
                session: session_1,
                text: "Ask for permission".into(),
                mode: PromptMode::Prompt,
            })
            .unwrap(),
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    while captured.lock().unwrap().is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    {
        let reqs = captured.lock().unwrap();
        assert_eq!(reqs.len(), 1, "expected 1 push delivery");
        let (line, auth, body) = &reqs[0];
        assert_eq!(line, "POST /v1/push/send HTTP/1.1");
        assert_eq!(auth.as_deref(), Some("Bearer tok-e2e-1"));
        let obj = body.as_object().unwrap();
        assert_eq!(
            obj.get("template").and_then(|v| v.as_str()),
            Some("session_permission_needed")
        );
        assert_eq!(
            obj.get("disposition").and_then(|v| v.as_str()),
            Some("task")
        );
        for forbidden in [
            "workspace_label",
            "session_label",
            "summary",
            "detail_code",
            "send_token",
            "device_id",
        ] {
            assert!(!obj.contains_key(forbidden), "leaked field {forbidden}");
        }
    }

    // 4. Switch mock gateway to 410 Gone, trigger second permission Task, verify CAS pruning.
    next_status.store(410, Ordering::Release);
    let CommandResult::SessionCreated(session_2) = complete(
        backend
            .command(Command::CreateSession {
                workspace: ws.clone(),
            })
            .unwrap(),
    ) else {
        panic!("expected second SessionCreated");
    };
    complete(
        backend
            .command(Command::OpenSession {
                session: session_2.clone(),
            })
            .unwrap(),
    );
    complete(
        backend
            .command(Command::Prompt {
                session: session_2,
                text: "Ask for permission".into(),
                mode: PromptMode::Prompt,
            })
            .unwrap(),
    );
    let journal =
        NotificationJournal::open(data_b.join("notifications"), service_b.backend.as_str().into())
            .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if captured.lock().unwrap().len() >= 2
            && let Ok(Some(doc)) = journal.load()
            && !doc.push_registrations.iter().any(|r| r.device_id == device_id)
        {
            break;
        }
        assert!(Instant::now() < deadline, "expected 410 Gone to prune push registration");
        thread::sleep(Duration::from_millis(30));
    }

    // 5. Re-register, revoke paired device, and confirm push registration is immediately cleared.
    let rereg = send_command(
        lane.client(),
        &service_b,
        WireNotificationCommand::RegisterPush {
            platform: PushPlatform::Fcm,
            gateway_url,
            send_token: "tok-e2e-2".into(),
        },
    )
    .unwrap();
    assert_eq!(rereg.changed, 1);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(Some(doc)) = journal.load()
            && doc
                .push_registrations
                .iter()
                .any(|r| r.device_id == device_id && r.send_token == "tok-e2e-2")
        {
            break;
        }
        assert!(Instant::now() < deadline, "re-registration did not persist");
        thread::sleep(Duration::from_millis(30));
    }

    let revoked: WirePairingRevokeResult = control_b
        .client()
        .call(
            OPERATION_PAIRING_REVOKE,
            serde_json::to_value(WirePairingRevoke {
                schema: WIRE_SCHEMA_VERSION,
                service: (&service_b).into(),
                device_id: device_id.clone(),
            })
            .unwrap(),
        )
        .unwrap();
    assert!(revoked.revoked);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(Some(doc)) = journal.load()
            && doc.push_registrations.is_empty()
        {
            break;
        }
        assert!(Instant::now() < deadline, "revoke did not clear push registration");
        thread::sleep(Duration::from_millis(30));
    }

    unix_ws.shutdown().unwrap();
    connection.stop();
    stop_gateway.store(true, Ordering::Release);
    let _ = gateway_thread.join();
}
