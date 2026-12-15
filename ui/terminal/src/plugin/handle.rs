//! UI-facing handle for Terminal bindings.

use std::sync::{Arc, atomic::AtomicU64};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::workspace::WorkspaceTerminalId;
use octarium_ui_core::store::PaneTree;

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
    pub fn admission(&self) -> Admission<'_, O> {
        self.retained.admission(&self.request)
    }

    pub fn restore_identity(&self, workspace: WorkspaceKey, id: WorkspaceTerminalId) {
        self.admission().restore_identity(workspace, id);
    }

    /// Seed a workspace's default binding from its saved layout. The layout
    /// decides which terminal is the default; the caller supplies the record.
    pub fn restore_saved_binding(&self, workspace: WorkspaceKey, panes: &PaneTree) {
        if let Some(id) = SavedTerminal::first_shell(panes) {
            self.restore_identity(workspace, id);
        }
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
