//! UI-facing handle for Terminal bindings.

use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use morino_api::{ServiceId, WorkspaceKey};
use morino_domain::workspace::WorkspaceTerminalId;

use crate::{
    binding::{Admission, Binding, BindingOwner, Retained, SavedTerminal},
    controller::TerminalState,
};

pub struct TerminalHandle<O> {
    pub(super) retained: Retained<O>,
    pub(super) request: Arc<AtomicU64>,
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
    pub fn revision(&self) -> u64 {
        self.retained.revision()
    }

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
        binding_request: u64,
        authority_request: u64,
        workspace: &WorkspaceKey,
        observation_service: &ServiceId,
        saved: SavedTerminal,
    ) -> Result<Binding<Arc<O>>, String> {
        self.admission().restore(
            binding_request,
            authority_request,
            workspace,
            observation_service,
            saved,
        )
    }

    pub fn saved(&self, request: u64) -> Option<SavedTerminal> {
        self.retained(request).map(|binding| binding.saved())
    }

    pub fn prepare(&self) -> Result<Binding<Arc<O>>, String> {
        if let Some(current) = self.current()
            && !current.retired.load(Ordering::Acquire)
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

    pub fn binding_by_terminal(&self, id: &WorkspaceTerminalId) -> Option<Binding<Arc<O>>> {
        self.retained.binding_by_terminal(id)
    }

    pub fn retire_binding(&self, request: u64) {
        self.retained.retire_binding(request);
    }

    pub fn authoritative_live_terminals(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
    ) -> Option<HashSet<WorkspaceTerminalId>> {
        self.retained
            .authoritative_live_terminals(workspace, service)
    }

    pub fn current(&self) -> Option<Binding<Arc<O>>> {
        self.admission().current()
    }

    #[cfg(feature = "test-support")]
    pub fn has_current_authority_for_test(&self, workspace: &WorkspaceKey) -> bool {
        self.retained.has_current_authority_for_test(workspace)
    }
}
