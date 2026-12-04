//! Stable terminal identities and their current acquisition authority.
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use octarium_api::{ServiceId, WorkspaceKey, terminal_agents::TerminalAgentRestore};
use octarium_domain::workspace::WorkspaceTerminalId;

use crate::{
    controller::{TerminalController, TerminalScope, TerminalState},
    pty::PtyOpener,
};

#[derive(Clone)]
pub struct Binding<O> {
    /// Binding identity is independent of the workspace observation request.
    pub request: u64,
    pub authority_request: u64,
    pub retired: Arc<AtomicBool>,
    pub controller: TerminalController,
    pub scope: TerminalScope,
    pub opener: PtyOpener,
    pub agent_intent: Option<TerminalAgentRestore>,
    pub owner: O,
    pub control_service: ServiceId,
}

impl<O> PartialEq for Binding<O> {
    fn eq(&self, other: &Self) -> bool {
        self.request == other.request
            && self.authority_request == other.authority_request
            && self.scope == other.scope
    }
}

/// The current lookup can be cleared without dropping historical bindings
/// that still hold close receipts or saved terminal identities.
pub struct Registry<O> {
    bindings: HashMap<u64, Binding<O>>,
    current: HashMap<WorkspaceKey, u64>,
    restore_ids: HashMap<WorkspaceKey, WorkspaceTerminalId>,
}

impl<O> Default for Registry<O> {
    fn default() -> Self {
        Self {
            bindings: HashMap::new(),
            current: HashMap::new(),
            restore_ids: HashMap::new(),
        }
    }
}

impl<O: Clone> Registry<O> {
    fn prune_retired(&mut self) {
        self.bindings
            .retain(|_, binding| !binding.retired.load(Ordering::Acquire));
        self.current.retain(|_, id| self.bindings.contains_key(id));
    }

    pub fn publish(&mut self, binding: Binding<O>) {
        self.prune_retired();
        self.current
            .insert(binding.scope.workspace().clone(), binding.request);
        self.bindings.insert(binding.request, binding);
    }

    pub fn clear_current(&mut self) {
        self.current.clear();
    }

    pub fn withdraw_current(&mut self, workspace: &WorkspaceKey) {
        self.current.remove(workspace);
    }

    pub fn restore_identity(&mut self, workspace: WorkspaceKey, id: WorkspaceTerminalId) {
        self.restore_ids.insert(workspace, id);
    }

    pub fn take_restore_identity(
        &mut self,
        workspace: &WorkspaceKey,
    ) -> Option<WorkspaceTerminalId> {
        self.restore_ids.remove(workspace)
    }

    pub fn retained(&self, request: u64) -> Option<Binding<O>> {
        self.bindings.get(&request).cloned()
    }

    pub fn current(&self, workspace: &WorkspaceKey) -> Option<&Binding<O>> {
        self.bindings.get(self.current.get(workspace)?)
    }

    pub fn active_bindings(&mut self) -> Vec<Binding<O>> {
        self.prune_retired();
        let mut bindings: Vec<_> = self
            .bindings
            .values()
            .filter(|binding| !binding.retired.load(Ordering::Acquire))
            .cloned()
            .collect();
        bindings.sort_by_key(|binding| binding.request);
        bindings
    }

    pub fn retained_identity(
        &self,
        current: &Binding<O>,
        id: &WorkspaceTerminalId,
        is_live: impl FnOnce(&O) -> bool,
    ) -> Result<Option<Binding<O>>, String> {
        let retained = self.bindings.values().find(|binding| {
            binding.scope.workspace() == current.scope.workspace() && binding.scope.terminal() == id
        });
        if let Some(binding) = retained
            && (binding.authority_request != current.authority_request
                || binding.scope.root() != current.scope.root()
                || binding.control_service != current.control_service
                || binding.retired.load(Ordering::Acquire)
                || !is_live(&binding.owner))
        {
            return Err("Saved terminal identity belongs to an unavailable retained owner".into());
        }
        Ok(retained.cloned())
    }

    /// A failed display may retain its saved identity. Only a reusable
    /// controller in the current index may become the default again.
    pub fn adopt(
        &mut self,
        request: u64,
        workspace: &WorkspaceKey,
        root: &Path,
        service: &ServiceId,
        is_live: impl Fn(&O) -> bool,
    ) -> Option<Binding<O>> {
        self.prune_retired();
        let same_owner = |binding: &Binding<O>| {
            binding.scope.workspace() == workspace
                && binding.scope.root() == root
                && &binding.control_service == service
                && !binding.retired.load(Ordering::Acquire)
                && is_live(&binding.owner)
        };
        for binding in self.bindings.values_mut() {
            if same_owner(binding)
                && binding.controller.latest().is_none_or(|view| {
                    !matches!(
                        view.state,
                        TerminalState::Closing | TerminalState::Closed | TerminalState::CloseFailed
                    )
                })
            {
                binding.authority_request = request;
            }
        }
        let binding = self.current(workspace)?;
        if same_owner(binding)
            && binding.controller.latest().is_none_or(|view| {
                matches!(
                    view.state,
                    TerminalState::Idle
                        | TerminalState::Launching
                        | TerminalState::Running
                        | TerminalState::Exited
                )
            })
        {
            let mut binding = binding.clone();
            binding.authority_request = request;
            return Some(binding);
        }
        None
    }
}
