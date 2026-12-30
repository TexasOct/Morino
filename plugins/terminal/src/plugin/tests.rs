use std::{
    any::Any,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use morino_api::{BackendError, BackendId, ErrorCode, ServiceId, WorkspaceKey};
use morino_domain::workspace::WorkspaceId;
use morino_protocol::{Epoch, Limits, ServerIdentity};
use morino_transport::{Transport, TransportError};
use morino_ui_core::{
    ipc::{
        control_lane::ControlLane,
        outbound::Outbound,
        request::{RequestError, Requests},
    },
    runtime::{
        scope::ScopeAttachment,
        tasks::{FeatureTasks, TaskRunner},
        worker::{DetachReason, RuntimeEnv, WorkerEvent, WorkerHost, WorkerPlugin},
    },
};
use tokio::sync::Notify;

use super::*;
use crate::{
    binding::BindingOwner,
    daemon::{LeaseScope, PtyLane, PtyOpener},
};

struct DummyTransport;

impl Transport for DummyTransport {
    fn send(&mut self, _frame: &[u8]) -> Result<(), TransportError> {
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        Err(TransportError::Closed)
    }
}

fn test_requests() -> Arc<Requests> {
    let lane = Arc::new(ControlLane::new(Box::new(DummyTransport), |_| Vec::new()));
    let outbound = Arc::new(Outbound::new(
        Box::new(DummyTransport),
        Limits::default(),
        lane,
    ));
    Arc::new(Requests::new(
        outbound,
        ServerIdentity {
            backend_id: "term-plugin".to_owned(),
            epoch: Epoch(1),
            hostname: None,
            app_version: None,
        },
    ))
}

struct TestOwner {
    service: ServiceId,
    workspace: WorkspaceKey,
    requests: Arc<Requests>,
    live: AtomicBool,
}

impl BindingOwner for TestOwner {
    fn observation_service(&self) -> ServiceId {
        self.service.clone()
    }

    fn is_live(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }

    fn pty_opener(&self) -> PtyOpener {
        PtyOpener::new(
            PtyLane::new(self.requests.clone(), None),
            self.workspace.clone(),
            self.service.clone(),
            Arc::new(LeaseScope::default()),
        )
    }
}

fn map_err(error: RequestError) -> BackendError {
    BackendError::new(ErrorCode::Closed, error.to_string())
}

#[derive(Default)]
struct Host {
    request: u64,
    tasks: TaskRunner,
}

impl WorkerHost for Host {
    fn request(&self) -> u64 {
        self.request
    }

    fn stopping(&self) -> bool {
        false
    }

    fn tasks(&mut self) -> &mut dyn FeatureTasks {
        &mut self.tasks
    }

    fn wake_ui(&self) {}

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
fn worker_attaches_parks_on_navigate_and_clears_on_link_lost() {
    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(10)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: PathBuf::new(),
    };
    let (handle, mut feature) = build::<TestOwner>(&env);
    let requests = test_requests();
    let service = ServiceId {
        backend: BackendId::parse("term-plugin").unwrap(),
        epoch: 1,
    };
    let workspace = WorkspaceKey {
        backend: service.backend.clone(),
        workspace: WorkspaceId::new(),
    };
    let owner = Arc::new(TestOwner {
        service: service.clone(),
        workspace: workspace.clone(),
        requests: requests.clone(),
        live: AtomicBool::new(true),
    });
    let wrong_owner: Arc<dyn Any + Send + Sync> = Arc::new(123_u32);
    let good_owner: Arc<dyn Any + Send + Sync> = owner;

    let mut host = Host::default();

    let bad_attachment = ScopeAttachment {
        request: 10,
        incarnation: 1,
        service: &service,
        daemon_service: &service,
        workspace: &workspace,
        root: Path::new("/repo"),
        requests: &requests,
        owner: &wrong_owner,
        store: None,
        reconnecting: false,
        hints: &(),
        map_request_error: map_err,
    };
    feature.event(
        WorkerEvent::ScopeAttached {
            scope: &bad_attachment,
        },
        &mut host,
    );
    assert!(handle.current().is_none());

    let attachment = ScopeAttachment {
        owner: &good_owner,
        ..bad_attachment
    };
    feature.event(WorkerEvent::ScopeAttached { scope: &attachment }, &mut host);
    let first = handle.current().expect("attached binding");
    assert_eq!(first.request, 10);

    // Navigate parks the active slot, sets display inactive, and preserves the binding for adoption.
    first.controller.set_display_active(true);
    feature.event(
        WorkerEvent::ScopeDetached {
            scope: &attachment,
            reason: DetachReason::Unselected,
        },
        &mut host,
    );
    assert!(handle.current().is_none());
    assert!(!first.controller.display_active());

    env.request.store(11, Ordering::Release);
    host.request = 11;
    let reattach = ScopeAttachment {
        request: 11,
        ..attachment
    };
    feature.event(WorkerEvent::ScopeAttached { scope: &reattach }, &mut host);
    let adopted = handle.current().expect("adopted binding");
    assert_eq!(adopted.request, 10);
    assert_eq!(adopted.authority_request, 11);

    // A stop clears the current lookup so the next attach prepares a fresh binding.
    feature.event(
        WorkerEvent::ScopeDetached {
            scope: &reattach,
            reason: DetachReason::Stopped,
        },
        &mut host,
    );
    assert!(handle.current().is_none());

    env.request.store(12, Ordering::Release);
    host.request = 12;
    let fresh_attach = ScopeAttachment {
        request: 12,
        ..attachment
    };
    feature.event(
        WorkerEvent::ScopeAttached {
            scope: &fresh_attach,
        },
        &mut host,
    );
    let fresh = handle.current().expect("fresh binding");
    assert_eq!(fresh.request, 12);

    // LinkLost revokes current transport authority while keeping the last display active,
    // and prepares a fresh binding on reconnect.
    fresh.controller.set_display_active(true);
    feature.event(
        WorkerEvent::ScopeDetached {
            scope: &fresh_attach,
            reason: DetachReason::LinkLost,
        },
        &mut host,
    );
    assert!(handle.current().is_none());
    assert!(
        fresh.controller.display_active(),
        "LinkLost must keep last captured terminal display active"
    );

    env.request.store(13, Ordering::Release);
    host.request = 13;
    let link_reattach = ScopeAttachment {
        request: 13,
        ..attachment
    };
    feature.event(
        WorkerEvent::ScopeAttached {
            scope: &link_reattach,
        },
        &mut host,
    );
    let reattached = handle.current().expect("link-lost reattach binding");
    assert_eq!(reattached.request, 13);
    assert_eq!(reattached.authority_request, 13);

    feature.event(WorkerEvent::Archived { key: &workspace }, &mut host);
    feature.event(WorkerEvent::Shutdown, &mut host);
    assert!(handle.current().is_none());
}

#[test]
fn window_mounts_track_composing_pins() {
    use nsh_core::element::reactive::{Runtime, create_root};

    use crate::view::WindowMounts;

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, mounts) = create_root(WindowMounts::default);
    assert!(!mounts.composing().get());
    let (mount_owner, mount) = create_root(|| mounts.mount(1));
    mount.composing().set(true);
    assert!(mounts.composing().get());
    mount.composing().set(false);
    assert!(!mounts.composing().get());
    mount_owner.dispose();
    owner.dispose();
}
