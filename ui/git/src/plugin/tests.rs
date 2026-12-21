use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64},
    },
};

use octarium_api::{BackendError, BackendId, ServiceId, WorkspaceKey};
use octarium_domain::workspace::WorkspaceId;
use octarium_protocol::{Epoch, Limits, ServerIdentity};
use octarium_transport::TransportError;
use octarium_ui_core::ipc::{
    control_lane::ControlLane,
    outbound::Outbound,
    request::{RequestError, Requests},
};
use octarium_ui_core::runtime::{
    scope::ScopeAttachment,
    tasks::{FeatureTasks, TaskRunner},
    worker::{DetachReason, RuntimeEnv, WorkerEvent, WorkerHost},
};
use tokio::sync::Notify;

use super::*;
use crate::reader::{GitAction, GitIntent, GitScope};
use crate::setup::SetupStep;

struct DummyTransport;

impl octarium_transport::Transport for DummyTransport {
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
            backend_id: "git-plugin".to_owned(),
            epoch: Epoch(1),
            hostname: None,
        },
    ))
}

fn test_map_error(error: RequestError) -> BackendError {
    BackendError::new(octarium_api::ErrorCode::Closed, error.to_string())
}

struct Host {
    request: u64,
    stopping: bool,
    tasks: TaskRunner,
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

    fn wake_ui(&self) {}

    fn advance(
        &mut self,
        next: u64,
        commit: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        if self.stopping {
            return Err("stopping".to_owned());
        }
        commit()?;
        self.request = next;
        Ok(())
    }
}

#[test]
fn install_wires_handle_and_feature_lifecycle() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        let env = RuntimeEnv {
            request: Arc::new(AtomicU64::new(5)),
            stop: Arc::new(AtomicBool::new(false)),
            worker_notify: Arc::new(Notify::new()),
            ui_wake: Arc::new(Notify::new()),
            client_directory: PathBuf::new(),
        };
        let (handle, mut feature) = install(&env).unwrap();
        let requests = test_requests();
        let service = ServiceId {
            backend: BackendId::parse(&requests.server().backend_id).unwrap(),
            epoch: requests.server().epoch.0,
        };
        let workspace = WorkspaceKey {
            backend: service.backend.clone(),
            workspace: WorkspaceId::new(),
        };

        let mut host = Host {
            request: 5,
            stopping: false,
            tasks: TaskRunner::default(),
        };

        let owner: Arc<dyn std::any::Any + Send + Sync> = Arc::new(());
        let attachment = ScopeAttachment {
            request: 5,
            incarnation: 1,
            service: &service,
            daemon_service: &service,
            workspace: &workspace,
            root: Path::new("/repo"),
            requests: &requests,
            owner: &owner,
            store: None,
            reconnecting: false,
            hints: &(),
            map_request_error: test_map_error,
        };
        feature.event(WorkerEvent::ScopeAttached { scope: &attachment }, &mut host);

        let initial = handle.try_take().expect("attach publishes scope");
        assert_eq!(initial.scope.request, 5);
        assert_eq!(initial.value.view.scope.as_ref().unwrap().request, 5);

        handle.set_demand(5, Some(service.clone()));
        feature.poll(&mut host);
        let generation = handle.snapshot().view.generation;

        // Stale request must be rejected at handle ingress.
        let stale_intent = GitIntent {
            scope: GitScope {
                workspace: workspace.clone(),
                request: 4,
                incarnation: 1,
            },
            generation,
            action: GitAction::DismissSetup(SetupStep::Worktree),
        };
        assert!(handle.submit(stale_intent).is_err());

        let valid_intent = GitIntent {
            scope: GitScope {
                workspace: workspace.clone(),
                request: 5,
                incarnation: 1,
            },
            generation,
            action: GitAction::DismissSetup(SetupStep::Worktree),
        };
        handle.submit(valid_intent).unwrap();
        assert!(feature.poll(&mut host));
        let updated = handle.try_take().expect("dismiss updates view");
        assert!(updated.value.view.setup.dismissed_worktree);

        // LinkLost clears foreground authority without blanking the published Git view.
        feature.event(
            WorkerEvent::ScopeDetached {
                scope: &attachment,
                reason: DetachReason::LinkLost,
            },
            &mut host,
        );
        let retained = handle.try_take().expect("link-lost keeps published view");
        assert_eq!(
            retained.value.view.scope.as_ref().map(|s| &s.workspace),
            Some(&workspace)
        );
        assert!(retained.value.view.setup.dismissed_worktree);

        feature.event(
            WorkerEvent::ScopeDetached {
                scope: &attachment,
                reason: DetachReason::Unselected,
            },
            &mut host,
        );
        let detached = handle.try_take().expect("detach clears view");
        assert!(detached.value.view.scope.is_none());

        feature.event(WorkerEvent::Shutdown, &mut host);
        assert!(feature.settled());
    });
}
