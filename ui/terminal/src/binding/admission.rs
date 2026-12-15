use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use octarium_api::ServiceId;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::TerminalAgentKind;
use octarium_domain::workspace::WorkspaceTerminalId;

use super::{Binding, Registry, SavedTerminal};
use crate::{controller::TerminalScope, daemon::PtyOpener};

/// Facts and PTY authority from the binding's acquired workspace owner.
pub trait BindingOwner {
    fn observation_service(&self) -> ServiceId;
    fn is_live(&self) -> bool;
    fn pty_opener(&self) -> PtyOpener;
}

impl<W: octarium_ui_core::runtime::scope::WorkspaceAccess> BindingOwner for W {
    fn observation_service(&self) -> ServiceId {
        self.service_id().clone()
    }

    fn is_live(&self) -> bool {
        octarium_ui_core::runtime::scope::WorkspaceAccess::is_live(self)
    }

    fn pty_opener(&self) -> PtyOpener {
        let lane = octarium_ui_core::runtime::scope::shared_client_resource(
            self,
            |requests, connector| crate::daemon::PtyLane::new(requests.clone(), connector),
        );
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
}

impl<'a, O: BindingOwner> Admission<'a, O> {
    pub(super) fn new(
        request: &'a AtomicU64,
        slot: &'a Mutex<Option<Binding<Arc<O>>>>,
        registry: &'a Mutex<Registry<Arc<O>>>,
    ) -> Self {
        Self {
            request,
            slot,
            registry,
        }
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
        Ok(())
    }

    pub fn create(&self, agent: Option<TerminalAgentKind>) -> Result<Binding<Arc<O>>, String> {
        self.with_authority(None, |registry, current, opener| {
            Self::check_owner(&current.owner)?;
            registry.create(current, opener, agent)
        })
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
        self.with_authority(
            Some((authority_request, workspace, observation_service)),
            |registry, current, opener| {
                registry.ensure_saved(current, opener, binding_request, saved, |owner| {
                    Self::check_owner(owner)
                })
            },
        )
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
