use std::{
    any::Any,
    collections::HashSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64},
    },
    time::{Duration, Instant},
};

use morino_api::{BackendError, BackendHandle, BackendId, ErrorCode, ServiceId, WorkspaceKey};
use morino_domain::{RuntimeState, SessionId, SessionSummary, workspace::WorkspaceId};
use morino_transport::{Transport, TransportError};
use morino_ui_core::{
    ipc::{
        control_lane::ControlLane,
        outbound::Outbound,
        request::{RequestError, Requests},
    },
    runtime::{
        scope::{ScopeAttachment, ScopeStamp},
        tasks::{FeatureTasks, TaskRunner},
        worker::{RuntimeEnv, WorkerEvent, WorkerHost, WorkerPlugin},
    },
};
use tokio::{runtime::Builder, sync::Notify};

use super::*;
use crate::{
    controller::details::DetailWorkspace, plugin::SessionsWorkspaceOwner,
    window::SessionsWindowState,
};

fn publication(name: &str) -> SessionsPublication {
    SessionsPublication {
        error: Some(name.into()),
        ..Default::default()
    }
}

fn scope(request: u64) -> ScopeStamp {
    ScopeStamp {
        request,
        service: None,
        workspace: None,
    }
}

#[test]
fn the_slot_hands_out_the_newest_publication_once() {
    let slot = SessionsSlot::new(Arc::new(Notify::new()));
    slot.publish(scope(1), publication("first"));
    slot.publish(scope(1), publication("second"));
    let taken = slot.try_take().expect("a pending publication");
    assert_eq!(taken.scope.request, 1);
    assert_eq!(taken.value.error.as_deref(), Some("second"));
    assert!(
        slot.try_take().is_none(),
        "a take consumes the publication it hands out"
    );
}

#[test]
fn an_accepted_worker_frame_takes_the_publication_without_reading_it() {
    let slot = SessionsSlot::new(Arc::new(Notify::new()));
    slot.publish(scope(1), publication("snapshot"));
    let taken = slot.take_for_snapshot();
    assert_eq!(taken.value.error.as_deref(), Some("snapshot"));
    assert!(slot.try_take().is_none(), "the accepted frame consumed it");

    slot.publish(scope(2), publication("frame"));
    assert_eq!(
        slot.snapshot().value.error.as_deref(),
        Some("frame"),
        "a snapshot read sees the newest publication"
    );
    assert_eq!(
        slot.snapshot().value.error.as_deref(),
        Some("frame"),
        "a snapshot read does not consume it"
    );
    assert_eq!(
        slot.try_take().map(|taken| taken.scope.request),
        Some(2),
        "the frame is still pending"
    );
}

#[test]
fn sessions_window_state_starts_without_port_and_an_empty_store() {
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = nsh_core::element::reactive::create_root(|| {
        let state = SessionsWindowState::new(None);
        assert!(state.port().is_none());
        state.store.with(|store| assert!(store.rows.is_empty()));
    });
    owner.dispose();
}

struct UnusedOwner {
    key: WorkspaceKey,
}

impl SessionsWorkspaceOwner for UnusedOwner {
    fn key(&self) -> &WorkspaceKey {
        &self.key
    }

    fn backend(&self) -> BackendHandle {
        unreachable!("unused in lifecycle smoke test")
    }

    fn detail_workspace(&self) -> DetailWorkspace<'_> {
        unreachable!("unused in lifecycle smoke test")
    }

    fn is_invalidated(&self) -> bool {
        false
    }
}

#[derive(Default)]
struct Host {
    request: u64,
    stopping: bool,
    tasks: TaskRunner,
    wakes: u32,
}

impl WorkerHost for Host {
    fn request(&self) -> u64 {
        self.request
    }
    fn stopping(&self) -> bool {
        self.stopping
    }
    fn tasks(&mut self) -> &mut dyn FeatureTasks {
        &mut self.tasks
    }
    fn wake_ui(&self) {
        // The host is shared by the test; waking is observed by the count.
        let _ = &self.wakes;
    }
    fn advance(
        &mut self,
        next: u64,
        commit: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        commit()?;
        self.request = next;
        Ok(())
    }
}

#[test]
fn the_worker_answers_a_selection_and_settles_on_shutdown() {
    let rt = Builder::new_current_thread().enable_time().build().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(3)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: PathBuf::from(temp.path()),
    };
    let workspace = WorkspaceKey {
        backend: BackendId::parse("sessions-plugin").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let (handle, mut feature) = build::<UnusedOwner>(&env, rt.handle().clone(), None);

    let mut host = Host {
        request: 3,
        ..Default::default()
    };
    feature.event(
        WorkerEvent::SelectStarted {
            request: 3,
            workspace: &workspace,
            control: &(),
        },
        &mut host,
    );
    let selected = handle.try_take().expect("select publishes scope");
    assert_eq!(selected.scope.request, 3);
    assert_eq!(selected.scope.workspace.as_ref(), Some(&workspace));

    feature.event(WorkerEvent::Shutdown, &mut host);
    assert!(feature.settled());
    feature.finished();
}

#[test]
fn a_feature_wake_before_the_connection_keeps_its_publication() {
    let slot = SessionsSlot::new(Arc::new(Notify::new()));
    slot.publish(scope(2), publication("ahead"));
    assert!(slot.try_take_if(|s| s.matches(&scope(1))).is_none());
    let observed = slot.try_take_if(|s| s.matches(&scope(2))).unwrap();
    assert_eq!(observed.value.error.as_deref(), Some("ahead"));
    assert!(slot.try_take().is_none());
}

struct DummyTransport;

impl Transport for DummyTransport {
    fn send(&mut self, _frame: &[u8]) -> Result<(), TransportError> {
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        Err(TransportError::Closed)
    }
}

fn dummy_requests() -> Arc<Requests> {
    use morino_protocol::{Epoch, Limits, ServerIdentity};

    let lane = Arc::new(ControlLane::new(Box::new(DummyTransport), |_| Vec::new()));
    let outbound = Arc::new(Outbound::new(
        Box::new(DummyTransport),
        Limits::default(),
        lane,
    ));
    Arc::new(Requests::new(
        outbound,
        ServerIdentity {
            backend_id: "sessions-plugin".to_owned(),
            epoch: Epoch(1),
            hostname: None,
            app_version: None,
        },
    ))
}

struct MockOwner {
    key: WorkspaceKey,
    service: ServiceId,
    backend: BackendHandle,
    requests: Arc<Requests>,
}

impl SessionsWorkspaceOwner for MockOwner {
    fn key(&self) -> &WorkspaceKey {
        &self.key
    }

    fn backend(&self) -> BackendHandle {
        self.backend.clone()
    }

    fn detail_workspace(&self) -> DetailWorkspace<'_> {
        DetailWorkspace {
            requests: &self.requests,
            key: &self.key,
            service: &self.service,
            retired: false,
        }
    }

    fn is_invalidated(&self) -> bool {
        false
    }
}

fn noop_error_map(_error: RequestError) -> BackendError {
    BackendError::new(ErrorCode::Closed, "dummy")
}

#[test]
fn stale_session_rename_and_missing_acquired_workspace_are_refused() {
    use morino_api::Backend;

    use crate::controller::{
        naming::{RenamePhase, SessionCapture},
        sync::workspace::client::tests::CommandBackend,
    };

    let rt = Builder::new_current_thread().enable_time().build().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let backend = CommandBackend::new(16);
    let session = backend.session("session-a");
    let service = backend.identity();
    backend.publish_session(
        SessionSummary {
            id: SessionId::new("session-a"),
            session_file: None,
            workspace_root: PathBuf::from("/workspace"),
            name: Some("Session A".into()),
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Running,
            unread_activity: false,
        },
        false,
        None,
    );

    let capture = SessionCapture {
        request: 3,
        service: service.clone(),
        session,
        opening_incarnation: 1,
    };

    // Stale request is refused synchronously by SessionsHandle::rename_session.
    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(3)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: PathBuf::from(temp.path()),
    };
    let (handle, mut feature) = build::<MockOwner>(&env, rt.handle().clone(), None);
    let mut host = Host {
        request: 3,
        ..Default::default()
    };
    assert_eq!(
        handle
            .rename_session(
                SessionCapture {
                    request: capture.request + 1,
                    ..capture.clone()
                },
                "New name".into(),
            )
            .err()
            .as_deref(),
        Some("The captured session observation changed")
    );

    // Without ScopeAttached (missing acquired workspace), the observation has not
    // attached so the worker rejects the queued rename cleanly.
    let ticket = handle
        .rename_session(capture.clone(), "New name".into())
        .unwrap();
    feature.poll(&mut host);
    assert!(matches!(
        ticket.phase(),
        RenamePhase::Failed(message) if message == "The captured session observation changed"
    ));

    // Attach workspace observation so the session row is live, then verify
    // stale service/incarnation captures fail while matching observation succeeds
    // until active workspace custody is lost.
    let requests = dummy_requests();
    let owner: Arc<dyn Any + Send + Sync> = Arc::new(MockOwner {
        key: backend.workspace.clone(),
        service: service.clone(),
        backend: backend.clone(),
        requests: requests.clone(),
    });
    let root = PathBuf::from("/workspace");
    let scope = ScopeAttachment {
        request: 3,
        incarnation: 1,
        service: &service,
        daemon_service: &service,
        workspace: &backend.workspace,
        root: &root,
        requests: &requests,
        owner: &owner,
        store: None,
        reconnecting: false,
        hints: &(),
        map_request_error: noop_error_map,
    };
    feature.event(WorkerEvent::Connected, &mut host);
    feature.event(WorkerEvent::ScopeAttached { scope: &scope }, &mut host);
    feature.poll(&mut host);

    for stale in [
        SessionCapture {
            service: ServiceId {
                epoch: capture.service.epoch + 1,
                ..capture.service.clone()
            },
            ..capture.clone()
        },
        SessionCapture {
            opening_incarnation: capture.opening_incarnation + 1,
            ..capture.clone()
        },
    ] {
        let ticket = handle.rename_session(stale, "New name".into()).unwrap();
        feature.poll(&mut host);
        assert!(matches!(
            ticket.phase(),
            RenamePhase::Failed(message) if message == "The captured session observation changed"
        ));
    }

    // Even before any async completion, clean shutdown refuses undrained tickets.
    feature.event(WorkerEvent::Shutdown, &mut host);
    assert!(feature.settled());
    feature.finished();
    std::thread::sleep(Duration::from_millis(1));
}

#[test]
fn session_rename_uses_the_acquired_original_and_completes_on_applied_receipt() {
    use morino_api::{Backend, Command, CommandResult};

    use crate::controller::{
        naming::{RenamePhase, SessionCapture},
        sync::workspace::client::tests::CommandBackend,
    };

    let rt = Builder::new_current_thread().enable_time().build().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let backend = CommandBackend::new(16);
    let session = backend.session("session-a");
    let service = backend.identity();
    backend.publish_session(
        SessionSummary {
            id: SessionId::new("session-a"),
            session_file: None,
            workspace_root: PathBuf::from("/workspace"),
            name: Some("Session A".into()),
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Running,
            unread_activity: false,
        },
        false,
        None,
    );

    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(3)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: PathBuf::from(temp.path()),
    };
    let (handle, mut feature) = build::<MockOwner>(&env, rt.handle().clone(), None);
    let mut host = Host {
        request: 3,
        ..Default::default()
    };
    let requests = dummy_requests();
    let owner: Arc<dyn Any + Send + Sync> = Arc::new(MockOwner {
        key: backend.workspace.clone(),
        service: service.clone(),
        backend: backend.clone(),
        requests: requests.clone(),
    });
    let root = PathBuf::from("/workspace");
    let scope = ScopeAttachment {
        request: 3,
        incarnation: 1,
        service: &service,
        daemon_service: &service,
        workspace: &backend.workspace,
        root: &root,
        requests: &requests,
        owner: &owner,
        store: None,
        reconnecting: false,
        hints: &(),
        map_request_error: noop_error_map,
    };
    feature.event(WorkerEvent::Connected, &mut host);
    feature.event(WorkerEvent::ScopeAttached { scope: &scope }, &mut host);
    feature.poll(&mut host);

    let capture = SessionCapture {
        request: 3,
        service,
        session: session.clone(),
        opening_incarnation: 1,
    };
    let ticket = handle
        .rename_session(capture.clone(), "Renamed".into())
        .unwrap();
    feature.poll(&mut host);

    let admitted = rt.block_on(async {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(admitted) = backend.try_next() {
                return admitted;
            }
            assert!(Instant::now() < deadline, "rename command was not admitted");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    assert!(matches!(
        &admitted.payload,
        Command::SetSessionTitle { session: target, name }
            if target == &session && name.as_deref() == Some("Renamed")
    ));
    admitted
        .completion
        .complete(Ok(CommandResult::Applied { revision: 9 }))
        .unwrap();

    rt.block_on(async {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if ticket.phase() == RenamePhase::Completed {
                return;
            }
            assert!(Instant::now() < deadline, "rename ticket did not settle");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });

    feature.event(WorkerEvent::Shutdown, &mut host);
    assert!(feature.settled());
    feature.finished();
}

#[test]
fn set_reading_sessions_dispatches_mark_read_once_per_service_and_latest() {
    use morino_api::{Backend, Command, CommandResult, MessageKey, SessionReadState, UnreadCount};

    use crate::controller::sync::workspace::client::tests::CommandBackend;

    let rt = Builder::new_current_thread().enable_time().build().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let backend = CommandBackend::new(16);
    let session = backend.session("read-once");
    let service = backend.identity();
    backend.publish_session(
        SessionSummary {
            id: SessionId::new("read-once"),
            session_file: None,
            workspace_root: PathBuf::from("/workspace"),
            name: Some("Read Once".into()),
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Idle,
            unread_activity: true,
        },
        false,
        None,
    );

    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(3)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: PathBuf::from(temp.path()),
    };
    let (handle, mut feature) = build::<MockOwner>(&env, rt.handle().clone(), None);
    let mut host = Host {
        request: 3,
        ..Default::default()
    };
    let requests = dummy_requests();
    let owner: Arc<dyn Any + Send + Sync> = Arc::new(MockOwner {
        key: backend.workspace.clone(),
        service: service.clone(),
        backend: backend.clone(),
        requests: requests.clone(),
    });
    let root = PathBuf::from("/workspace");
    let scope = ScopeAttachment {
        request: 3,
        incarnation: 1,
        service: &service,
        daemon_service: &service,
        workspace: &backend.workspace,
        root: &root,
        requests: &requests,
        owner: &owner,
        store: None,
        reconnecting: false,
        hints: &(),
        map_request_error: noop_error_map,
    };
    feature.event(WorkerEvent::Connected, &mut host);
    feature.event(WorkerEvent::ScopeAttached { scope: &scope }, &mut host);
    feature.poll(&mut host);

    let latest = MessageKey {
        session: session.clone(),
        source_epoch: 1,
        native_session: SessionId::new("native-read-once"),
        entry_id: "leaf-1".into(),
    };
    feature.test_update_snapshot(&session, |snap| {
        snap.summary.unread_activity = true;
        snap.read_state = SessionReadState {
            read_through: None,
            unread: UnreadCount::Count(1),
            latest: Some(latest.clone()),
        };
    });

    handle.set_reading_sessions(3, Some(service.clone()), HashSet::from([session.clone()]));
    feature.poll(&mut host);
    let admitted = backend.try_next().expect("MarkRead must be dispatched");
    assert!(matches!(
        &admitted.payload,
        Command::MarkRead {
            service: actual_service,
            through
        } if actual_service == &service && through == &latest
    ));
    assert!(
        backend.try_next().is_none(),
        "only one MarkRead should be submitted"
    );

    // Subsequent polls before and after settlement do not duplicate MarkRead.
    feature.poll(&mut host);
    assert!(backend.try_next().is_none());
    admitted
        .completion
        .complete(Ok(CommandResult::Applied { revision: 1 }))
        .unwrap();
    feature.poll(&mut host);
    assert!(backend.try_next().is_none());

    feature.event(WorkerEvent::Shutdown, &mut host);
    assert!(feature.settled());
    feature.finished();
}

#[test]
fn link_lost_detach_retains_content_across_reattach() {
    use morino_api::Backend;
    use morino_ui_core::runtime::worker::DetachReason;

    use crate::controller::sync::workspace::client::tests::CommandBackend;

    let rt = Builder::new_current_thread().enable_time().build().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let backend = CommandBackend::new(16);
    let session = backend.session("retained-after-link-lost");
    let service = backend.identity();
    backend.publish_session(
        SessionSummary {
            id: SessionId::new("retained-after-link-lost"),
            session_file: None,
            workspace_root: PathBuf::from("/workspace"),
            name: Some("Kept".into()),
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Idle,
            unread_activity: false,
        },
        false,
        None,
    );
    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(3)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: PathBuf::from(temp.path()),
    };
    let (_handle, mut feature) = build::<MockOwner>(&env, rt.handle().clone(), None);
    let mut host = Host {
        request: 3,
        ..Default::default()
    };
    let requests = dummy_requests();
    let owner: Arc<dyn Any + Send + Sync> = Arc::new(MockOwner {
        key: backend.workspace.clone(),
        service: service.clone(),
        backend: backend.clone(),
        requests: requests.clone(),
    });
    let root = PathBuf::from("/workspace");
    let scope = ScopeAttachment {
        request: 3,
        incarnation: 1,
        service: &service,
        daemon_service: &service,
        workspace: &backend.workspace,
        root: &root,
        requests: &requests,
        owner: &owner,
        store: None,
        reconnecting: false,
        hints: &(),
        map_request_error: noop_error_map,
    };
    feature.event(WorkerEvent::Connected, &mut host);
    feature.event(WorkerEvent::ScopeAttached { scope: &scope }, &mut host);
    feature.poll(&mut host);

    feature.event(
        WorkerEvent::ScopeDetached {
            scope: &scope,
            reason: DetachReason::LinkLost,
        },
        &mut host,
    );
    assert!(feature.test_retain_content());
    let detached = _handle.snapshot();
    assert_eq!(detached.scope.service, None);
    assert_eq!(detached.scope.workspace, Some(backend.workspace.clone()));
    let retained_row = detached
        .value
        .sessions
        .iter()
        .find(|row| row.key == session)
        .expect("cached session row retained on LinkLost");
    assert!(!retained_row.composer.sendable);
    assert!(!retained_row.composer.editable);
    assert!(!retained_row.composer.removable);
    assert!(!retained_row.session_settings.enabled);
    assert!(!retained_row.subagents.connected);

    // Re-attach even with `reconnecting: false` must consume retain_content and keep session rows.
    feature.event(WorkerEvent::Connected, &mut host);
    feature.event(WorkerEvent::ScopeAttached { scope: &scope }, &mut host);
    assert!(!feature.test_retain_content());
    assert!(feature.test_has_session(&session));

    feature.event(WorkerEvent::Shutdown, &mut host);
    assert!(feature.settled());
    feature.finished();
}

#[test]
fn locale_changed_before_attach_applies_to_session_reading() {
    use morino_api::Backend;
    use morino_domain::settings::locale::SupportedLocale;

    use crate::controller::sync::workspace::client::tests::CommandBackend;

    let rt = Builder::new_current_thread().enable_time().build().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let backend = CommandBackend::new(16);
    let service = backend.identity();
    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(7)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: PathBuf::from(temp.path()),
    };
    let (_handle, mut feature) = build::<MockOwner>(&env, rt.handle().clone(), None);
    let mut host = Host {
        request: 7,
        ..Default::default()
    };
    let requests = dummy_requests();
    let owner: Arc<dyn Any + Send + Sync> = Arc::new(MockOwner {
        key: backend.workspace.clone(),
        service: service.clone(),
        backend: backend.clone(),
        requests: requests.clone(),
    });
    let root = PathBuf::from("/workspace");
    let scope = ScopeAttachment {
        request: 7,
        incarnation: 1,
        service: &service,
        daemon_service: &service,
        workspace: &backend.workspace,
        root: &root,
        requests: &requests,
        owner: &owner,
        store: None,
        reconnecting: false,
        hints: &(),
        map_request_error: noop_error_map,
    };

    feature.event(WorkerEvent::LocaleChanged(SupportedLocale::ZhCn), &mut host);
    feature.event(WorkerEvent::Connected, &mut host);
    feature.event(WorkerEvent::ScopeAttached { scope: &scope }, &mut host);
    assert_eq!(feature.test_reading_locale(), SupportedLocale::ZhCn);

    feature.event(WorkerEvent::Shutdown, &mut host);
    assert!(feature.settled());
    feature.finished();
}
