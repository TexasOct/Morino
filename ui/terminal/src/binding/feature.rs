//! Runtime plugin seam and foreground/window handle for Terminal bindings.

use std::sync::{Arc, atomic::AtomicU64};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::workspace::WorkspaceTerminalId;
use octarium_ui_runtime::{
    feature::{FeatureRuntime, PollContext, RuntimeEnv},
    scope::{DetachReason, ScopeAttachment},
};

use super::{Admission, Binding, BindingOwner, Retained, SavedTerminal};
use crate::controller::TerminalState;

pub struct TerminalHandle<O> {
    retained: Retained<O>,
    request: Arc<AtomicU64>,
}

impl<O> Clone for TerminalHandle<O> {
    fn clone(&self) -> Self {
        Self {
            retained: self.retained.clone(),
            request: self.request.clone(),
        }
    }
}

impl<O: BindingOwner> TerminalHandle<O> {
    pub fn admission(&self) -> Admission<'_, O> {
        self.retained.admission(&self.request)
    }

    pub fn restore_identity(&self, workspace: WorkspaceKey, id: WorkspaceTerminalId) {
        self.admission().restore_identity(workspace, id);
    }

    pub fn create(&self) -> Result<Binding<Arc<O>>, String> {
        self.admission().create(None)
    }

    pub fn restore(
        &self,
        request: u64,
        workspace: &WorkspaceKey,
        observation_service: &ServiceId,
        saved: SavedTerminal,
    ) -> Result<Binding<Arc<O>>, String> {
        self.admission()
            .restore(request, workspace, observation_service, saved)
    }

    pub fn prepare(&self) -> Result<Binding<Arc<O>>, String> {
        if let Some(current) = self.current()
            && !current.retired.load(std::sync::atomic::Ordering::Acquire)
            && current
                .controller
                .latest()
                .is_none_or(|view| view.state != TerminalState::Closed)
        {
            return Ok(current);
        }
        self.create()
    }

    pub fn active_bindings(&self) -> Option<Vec<Binding<Arc<O>>>> {
        self.admission().active_bindings()
    }

    pub fn retained(&self, request: u64) -> Option<Binding<Arc<O>>> {
        self.admission().retained(request)
    }

    pub fn current(&self) -> Option<Binding<Arc<O>>> {
        self.admission().current()
    }

    #[cfg(feature = "test-support")]
    pub fn has_current_authority_for_test(&self, workspace: &WorkspaceKey) -> bool {
        self.retained.has_current_authority_for_test(workspace)
    }
}

pub fn install<O: BindingOwner + Send + Sync + 'static>(
    env: &RuntimeEnv,
) -> (TerminalHandle<O>, Box<dyn FeatureRuntime>) {
    let retained = Retained::<O>::default();
    let handle = TerminalHandle {
        retained: retained.clone(),
        request: env.request.clone(),
    };
    let feature = Box::new(TerminalFeature { retained });
    (handle, feature)
}

struct TerminalFeature<O> {
    retained: Retained<O>,
}

impl<O: BindingOwner + Send + Sync + 'static> FeatureRuntime for TerminalFeature<O> {
    fn id(&self) -> &'static str {
        "terminal"
    }

    fn on_scope_attached(
        &mut self,
        scope: &ScopeAttachment<'_>,
        ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        let owner = scope
            .owner
            .clone()
            .downcast::<O>()
            .map_err(|_| "Terminal workspace owner mismatch".to_owned())?;
        self.retained
            .admission(ctx.current_request)
            .publish_observation(
                scope.request,
                scope.workspace,
                scope.root,
                scope.daemon_service.clone(),
                &owner,
            )
    }

    fn on_scope_detached(
        &mut self,
        reason: DetachReason,
        _ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        if matches!(
            reason,
            DetachReason::LinkLost | DetachReason::Released | DetachReason::Reset
        ) {
            self.retained.clear_current().map_err(str::to_owned)?;
        }
        self.retained.park_current();
        Ok(())
    }

    fn on_workspace_archived(&mut self, key: &WorkspaceKey, _ctx: &mut PollContext<'_>) {
        self.retained.withdraw_current(key);
    }

    fn on_shutdown(&mut self, _ctx: &mut PollContext<'_>) {
        self.retained.park_current();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        any::Any,
        path::{Path, PathBuf},
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering},
        },
        time::Instant,
    };

    use octarium_api::{BackendError, BackendId, WorkspaceKey};
    use octarium_domain::workspace::WorkspaceId;
    use octarium_protocol::{Epoch, Limits, ServerIdentity};
    use octarium_transport::TransportError;
    use octarium_ui_ipc::{
        control_lane::ControlLane,
        outbound::Outbound,
        request::{RequestError, Requests},
    };
    use octarium_ui_runtime::tasks::TaskRunner;
    use tokio::sync::Notify;

    use super::*;
    use crate::daemon::{OutputScope, PtyLane, PtyOpener};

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
                backend_id: "term-plugin".to_owned(),
                epoch: Epoch(1),
                hostname: None,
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
                Arc::new(OutputScope::default()),
            )
        }
    }

    fn map_err(error: RequestError) -> BackendError {
        BackendError::new(octarium_api::ErrorCode::Closed, error.to_string())
    }

    #[test]
    fn install_attaches_parks_on_navigate_and_clears_on_link_lost() {
        let env = RuntimeEnv {
            request: Arc::new(AtomicU64::new(10)),
            stop: Arc::new(AtomicBool::new(false)),
            worker_notify: Arc::new(Notify::new()),
            ui_wake: Arc::new(Notify::new()),
            client_directory: PathBuf::new(),
        };
        let (handle, mut feature) = install::<TestOwner>(&env);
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

        let mut tasks = TaskRunner::default();
        let mut ctx = PollContext {
            now: Instant::now(),
            stopping: false,
            active_request: 10,
            current_request: &env.request,
            scope_healthy: true,
            tasks: &mut tasks,
            ui_wake: &env.ui_wake,
        };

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
            restore_hints: &[],
            map_request_error: map_err,
        };
        assert!(
            feature
                .on_scope_attached(&bad_attachment, &mut ctx)
                .is_err()
        );

        let attachment = ScopeAttachment {
            owner: &good_owner,
            ..bad_attachment
        };
        feature.on_scope_attached(&attachment, &mut ctx).unwrap();
        let first = handle.current().expect("attached binding");
        assert_eq!(first.request, 10);

        // Navigate parks the active slot but preserves the current binding for adoption.
        feature
            .on_scope_detached(DetachReason::Navigate, &mut ctx)
            .unwrap();
        assert!(handle.current().is_none());

        env.request.store(11, Ordering::Release);
        ctx.active_request = 11;
        let reattach = ScopeAttachment {
            request: 11,
            ..attachment
        };
        feature.on_scope_attached(&reattach, &mut ctx).unwrap();
        let adopted = handle.current().expect("adopted binding");
        assert_eq!(adopted.request, 10);
        assert_eq!(adopted.authority_request, 11);

        // LinkLost clears the current lookup so the next attach prepares a fresh binding.
        feature
            .on_scope_detached(DetachReason::LinkLost, &mut ctx)
            .unwrap();
        assert!(handle.current().is_none());

        env.request.store(12, Ordering::Release);
        ctx.active_request = 12;
        let fresh_attach = ScopeAttachment {
            request: 12,
            ..attachment
        };
        feature.on_scope_attached(&fresh_attach, &mut ctx).unwrap();
        let fresh = handle.current().expect("fresh binding");
        assert_eq!(fresh.request, 12);

        feature.on_workspace_archived(&workspace, &mut ctx);
        feature.on_shutdown(&mut ctx);
        assert!(handle.current().is_none());
    }
}
