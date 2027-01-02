use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use morino_api::{ServiceId, WorkspaceKey};
use morino_domain::workspace::{TerminalAgentKind, WorkspaceTerminalId};
use morino_ui_core::runtime::scope::WorkspaceAccess;

use super::{Binding, Registry, SavedTerminal, retained::LiveTerminals};
use crate::{
    controller::TerminalScope,
    daemon::{PtyLane, PtyOpener},
};

/// Facts and PTY authority from the binding's acquired workspace owner.
pub trait BindingOwner {
    fn observation_service(&self) -> ServiceId;
    fn is_live(&self) -> bool;
    fn pty_opener(&self) -> PtyOpener;
}

impl<W: WorkspaceAccess> BindingOwner for W {
    fn observation_service(&self) -> ServiceId {
        self.service_id().clone()
    }

    fn is_live(&self) -> bool {
        WorkspaceAccess::is_live(self)
    }

    fn pty_opener(&self) -> PtyOpener {
        let lane =
            morino_ui_core::runtime::scope::shared_client_resource(self, |requests, connector| {
                PtyLane::new(requests.clone(), connector)
            });
        PtyOpener::new(
            lane,
            self.key().clone(),
            self.service_id().clone(),
            self.output_scope().clone(),
        )
    }
}

/// Admission against a captured workspace request and Terminal's retained state.
pub struct Admission<'a, O> {
    request: &'a AtomicU64,
    slot: &'a Mutex<Option<Binding<Arc<O>>>>,
    registry: &'a Mutex<Registry<Arc<O>>>,
    live_terminals: &'a Mutex<Option<LiveTerminals>>,
    revision: &'a AtomicU64,
}

impl<'a, O: BindingOwner> Admission<'a, O> {
    pub(super) fn new(
        request: &'a AtomicU64,
        slot: &'a Mutex<Option<Binding<Arc<O>>>>,
        registry: &'a Mutex<Registry<Arc<O>>>,
        live_terminals: &'a Mutex<Option<LiveTerminals>>,
        revision: &'a AtomicU64,
    ) -> Self {
        Self {
            request,
            slot,
            registry,
            live_terminals,
            revision,
        }
    }

    fn bump_revision(&self) {
        self.revision.fetch_add(1, Ordering::Release);
    }

    pub fn restore_identity(&self, workspace: WorkspaceKey, id: WorkspaceTerminalId) {
        if let Ok(mut registry) = self.registry.try_lock() {
            registry.restore_identity(workspace, id);
        }
    }

    /// Publish a parked binding for an accepted workspace observation before
    /// the host transfers any resources that depend on the selection.
    pub fn publish_observation(
        &self,
        request: u64,
        workspace: &WorkspaceKey,
        root: &Path,
        daemon: ServiceId,
        owner: &Arc<O>,
    ) -> Result<(), String>
    where
        O: 'static,
    {
        let mut registry = self
            .registry
            .lock()
            .map_err(|_| "Terminal registry unavailable")?;
        let rebound = registry.rebind_disconnected(
            request,
            workspace,
            root,
            &daemon,
            |owner| owner.is_live(),
            owner,
            || owner.pty_opener(),
        )?;
        let terminal = if let Some(binding) =
            registry.adopt(request, workspace, root, &daemon, |owner| owner.is_live())
        {
            binding
        } else {
            let identity = registry
                .take_restore_identity(workspace)
                .unwrap_or_default();
            Binding::prepare(
                request,
                TerminalScope::new(workspace.clone(), root.to_path_buf(), identity),
                owner.pty_opener(),
                owner.clone(),
                daemon,
            )?
        };
        terminal.controller.set_display_active(false);
        registry.publish(terminal.clone());
        drop(registry);
        *self
            .slot
            .lock()
            .map_err(|_| "Terminal registry unavailable")? = Some(terminal);
        self.bump_revision();
        for binding in rebound {
            let _ = binding.launch_if_idle();
        }
        Ok(())
    }

    pub fn create(&self, agent: Option<TerminalAgentKind>) -> Result<Binding<Arc<O>>, String> {
        let binding = self.with_authority(None, |registry, current, opener| {
            Self::check_owner(&current.owner)?;
            registry.create(current, opener, agent)
        })?;
        if let Ok(mut live) = self.live_terminals.try_lock()
            && let Some(entry) = live.as_mut()
            && &entry.workspace == binding.scope.workspace()
            && entry.service == binding.control_service
        {
            entry.identities.insert(binding.scope.terminal().clone());
        }
        self.bump_revision();
        Ok(binding)
    }

    /// An interactive open launches after the host accepts placement. Neither
    /// failed placement nor a later reactive mount repeats the launch.
    pub fn open(
        &self,
        request: u64,
        workspace: Option<&WorkspaceKey>,
        agent: Option<TerminalAgentKind>,
        place_and_focus: impl FnOnce(u64) -> bool,
    ) -> Result<(), String>
    where
        O: 'static,
    {
        if !self.current().is_some_and(|binding| {
            workspace == Some(binding.scope.workspace()) && request == binding.authority_request
        }) {
            return Ok(());
        }
        let binding = self.create(agent)?;
        if place_and_focus(binding.request) {
            binding.launch()?;
        }
        Ok(())
    }

    pub fn restore(
        &self,
        binding_request: u64,
        authority_request: u64,
        workspace: &WorkspaceKey,
        observation_service: &ServiceId,
        saved: SavedTerminal,
    ) -> Result<Binding<Arc<O>>, String> {
        let binding = self.with_authority(
            Some((authority_request, workspace, observation_service)),
            |registry, current, opener| {
                registry.ensure_saved(current, opener, binding_request, saved, |owner| {
                    Self::check_owner(owner)
                })
            },
        )?;
        self.bump_revision();
        Ok(binding)
    }

    pub fn active_bindings(&self) -> Option<Vec<Binding<Arc<O>>>> {
        self.registry
            .try_lock()
            .map(|mut registry| registry.active_bindings())
            .ok()
    }

    pub fn retained(&self, request: u64) -> Option<Binding<Arc<O>>> {
        self.registry.try_lock().ok()?.retained(request)
    }

    pub fn current(&self) -> Option<Binding<Arc<O>>> {
        self.slot.try_lock().ok()?.clone()
    }

    fn with_authority(
        &self,
        observation: Option<(u64, &WorkspaceKey, &ServiceId)>,
        apply: impl FnOnce(
            &mut Registry<Arc<O>>,
            &mut Binding<Arc<O>>,
            PtyOpener,
        ) -> Result<Binding<Arc<O>>, String>,
    ) -> Result<Binding<Arc<O>>, String> {
        let mut slot = self.slot.try_lock().map_err(|_| "Terminal owner is busy")?;
        let current = slot.as_mut().ok_or("Terminal workspace is unavailable")?;
        if current.authority_request != self.request.load(Ordering::Acquire)
            || observation.is_some_and(|(request, workspace, observation_service)| {
                current.authority_request != request
                    || current.scope.workspace() != workspace
                    || &current.owner.observation_service() != observation_service
            })
        {
            return Err(ACQUISITION_CHANGED.into());
        }
        let opener = current.owner.pty_opener();
        let mut registry = self
            .registry
            .try_lock()
            .map_err(|_| "Terminal registry is busy")?;
        apply(&mut registry, current, opener)
    }

    fn check_owner(owner: &O) -> Result<(), String> {
        if owner.is_live() {
            Ok(())
        } else {
            Err(ACQUISITION_CHANGED.into())
        }
    }
}

const ACQUISITION_CHANGED: &str =
    "Terminal workspace acquisition changed; wait for the selected workspace";

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        sync::{Arc, atomic::AtomicBool},
        time::Duration,
    };

    use morino_api::{BackendId, ServiceId, WorkspaceKey};
    use morino_domain::workspace::WorkspaceId;
    use morino_protocol::{Epoch, Limits, ServerIdentity};
    use morino_transport::{Transport, TransportError};
    use morino_ui_core::ipc::{control_lane::ControlLane, outbound::Outbound, request::Requests};

    use super::*;
    use crate::{
        controller::{TerminalController, TerminalState},
        daemon::{LeaseScope, PtyLane, PtyOpener},
        pty::{Pty, PtyOpen, PtyRead, PtyStatus},
        runtime::TerminalSize,
    };

    struct DummyTransport;
    impl Transport for DummyTransport {
        fn send(&mut self, _: &[u8]) -> Result<(), TransportError> {
            Ok(())
        }
        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            Err(TransportError::Closed)
        }
    }

    fn dummy_opener(workspace: &WorkspaceKey, service: &ServiceId) -> PtyOpener {
        let lane = Arc::new(ControlLane::new(Box::new(DummyTransport), |_| Vec::new()));
        let outbound = Arc::new(Outbound::new(
            Box::new(DummyTransport),
            Limits::default(),
            lane,
        ));
        let requests = Arc::new(Requests::new(
            outbound,
            ServerIdentity {
                backend_id: service.backend.as_str().to_owned(),
                epoch: Epoch(service.epoch),
                hostname: None,
                app_version: None,
            },
        ));
        let pty_lane = PtyLane::new(requests, None);
        PtyOpener::new(
            pty_lane,
            workspace.clone(),
            service.clone(),
            Arc::new(LeaseScope::default()),
        )
    }

    #[test]
    fn rebind_disconnected_replaces_dead_active_bindings_and_skips_closed() {
        let backend = BackendId::parse("term-rebind").unwrap();
        let workspace = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let old_service = ServiceId {
            backend: backend.clone(),
            epoch: 1,
        };
        let new_service = ServiceId { backend, epoch: 2 };
        let root = PathBuf::from("/workspace");
        let old_live = Arc::new(AtomicBool::new(false));
        let new_live = Arc::new(AtomicBool::new(true));

        let mut registry = Registry::<Arc<AtomicBool>>::default();
        let active_id = WorkspaceTerminalId::new();
        let active = Binding::prepare(
            101,
            TerminalScope::new(workspace.clone(), root.clone(), active_id.clone()),
            dummy_opener(&workspace, &old_service),
            old_live.clone(),
            old_service.clone(),
        )
        .unwrap();
        let active_incarnation = active.incarnation;
        struct CloseablePty;
        impl Pty for CloseablePty {
            fn id(&self) -> u64 {
                1
            }
            fn mapped_cursor(&self) -> u64 {
                0
            }
            fn read(&self, _: u64) -> Result<PtyRead, String> {
                Ok(PtyRead {
                    bytes: Vec::new(),
                    next: 0,
                    status: PtyStatus::Running,
                    gap: false,
                    replay_prelude: Vec::new(),
                    program_status: None,
                    agent: None,
                    focus_owned: true,
                    size: None,
                })
            }
            fn write(&self, _: &[u8]) -> Result<(), String> {
                Ok(())
            }
            fn resize(&self, _: TerminalSize) -> Result<(), String> {
                Ok(())
            }
            fn close(&self) -> Result<(), String> {
                Ok(())
            }
        }
        struct CloseableOpener;
        impl PtyOpen for CloseableOpener {
            fn open_terminal(
                &self,
                _: TerminalSize,
                _: &WorkspaceTerminalId,
            ) -> Result<Box<dyn Pty>, String> {
                Ok(Box::new(CloseablePty))
            }
            fn attach(&self, _: u64) -> Result<Box<dyn Pty>, String> {
                Ok(Box::new(CloseablePty))
            }
        }
        let closed_scope =
            TerminalScope::new(workspace.clone(), root.clone(), WorkspaceTerminalId::new());
        let closed_ctrl = TerminalController::start().unwrap();
        closed_ctrl
            .launch(102, closed_scope.clone(), Arc::new(CloseableOpener))
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !closed_ctrl
            .latest()
            .is_some_and(|view| view.state == TerminalState::Running)
        {
            assert!(std::time::Instant::now() < deadline, "mock launch stalled");
            std::thread::sleep(Duration::from_millis(5));
        }
        closed_ctrl.close(1, closed_ctrl.generation()).unwrap();
        while !closed_ctrl
            .latest()
            .is_some_and(|view| view.state == TerminalState::Closed)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "mock close did not settle to Closed"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let closed = Binding {
            request: 102,
            incarnation: 99,
            authority_request: 102,
            retired: Arc::new(AtomicBool::new(false)),
            controller: closed_ctrl,
            scope: closed_scope,
            opener: Arc::new(CloseableOpener),
            agent_intent: None,
            owner: old_live,
            control_service: old_service,
        };
        registry.publish(active);
        registry.publish(closed);

        let rebound = registry
            .rebind_disconnected(
                2,
                &workspace,
                &root,
                &new_service,
                |flag| flag.load(Ordering::Acquire),
                &new_live,
                || dummy_opener(&workspace, &new_service),
            )
            .unwrap();
        assert_eq!(rebound.len(), 1);
        assert_eq!(rebound[0].request, 101);
        assert_eq!(rebound[0].scope.terminal(), &active_id);
        assert_ne!(rebound[0].incarnation, active_incarnation);
        assert_eq!(rebound[0].authority_request, 2);
        assert_eq!(rebound[0].control_service, new_service);
        assert!(
            !registry
                .retained(102)
                .unwrap()
                .retired
                .load(Ordering::Acquire)
        );
    }
}
