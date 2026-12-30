//! Shared Terminal bindings retained by the native and worker registrations.
use std::{
    collections::HashSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use morino_api::{ServiceId, WorkspaceKey};
use morino_domain::workspace::WorkspaceTerminalId;

use super::{Admission, Binding, BindingOwner, Registry};
use crate::daemon::PtyOpener;

#[derive(Clone, Debug)]
pub(super) struct LiveTerminals {
    pub workspace: WorkspaceKey,
    pub service: ServiceId,
    pub identities: HashSet<WorkspaceTerminalId>,
}

pub struct Retained<O>(Arc<State<O>>);

struct State<O> {
    slot: Mutex<Option<Binding<Arc<O>>>>,
    registry: Mutex<Registry<Arc<O>>>,
    live_terminals: Mutex<Option<LiveTerminals>>,
    revision: AtomicU64,
}

impl<O> Default for Retained<O> {
    fn default() -> Self {
        Self(Arc::new(State {
            slot: Mutex::default(),
            registry: Mutex::default(),
            live_terminals: Mutex::default(),
            revision: AtomicU64::new(0),
        }))
    }
}

impl<O> Clone for Retained<O> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<O: BindingOwner> Retained<O> {
    pub fn revision(&self) -> u64 {
        self.0.revision.load(Ordering::Acquire)
    }

    fn bump_revision(&self) {
        self.0.revision.fetch_add(1, Ordering::Release);
    }

    pub fn admission<'a>(&'a self, request: &'a AtomicU64) -> Admission<'a, O> {
        Admission::new(
            request,
            &self.0.slot,
            &self.0.registry,
            &self.0.live_terminals,
            &self.0.revision,
        )
    }

    pub fn set_live_terminals(
        &self,
        workspace: WorkspaceKey,
        service: ServiceId,
        identities: HashSet<WorkspaceTerminalId>,
    ) {
        if let Ok(mut live) = self.0.live_terminals.lock() {
            *live = Some(LiveTerminals {
                workspace,
                service,
                identities,
            });
            self.bump_revision();
        }
    }

    pub fn record_created_terminal(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: WorkspaceTerminalId,
    ) {
        if let Ok(mut live) = self.0.live_terminals.lock()
            && let Some(entry) = live.as_mut()
            && &entry.workspace == workspace
            && &entry.service == service
            && entry.identities.insert(id)
        {
            self.bump_revision();
        }
    }

    pub fn clear_live_terminals_for(&self, workspace: Option<&WorkspaceKey>) {
        if let Ok(mut live) = self.0.live_terminals.lock() {
            let cleared = match workspace {
                None => live.take().is_some(),
                Some(ws) => {
                    if live.as_ref().is_some_and(|entry| &entry.workspace == ws) {
                        *live = None;
                        true
                    } else {
                        false
                    }
                }
            };
            if cleared {
                self.bump_revision();
            }
        }
    }

    pub fn authoritative_live_terminals(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
    ) -> Option<HashSet<WorkspaceTerminalId>> {
        let live = self.0.live_terminals.lock().ok()?;
        let entry = live.as_ref()?;
        (&entry.workspace == workspace && &entry.service == service)
            .then(|| entry.identities.clone())
    }

    pub fn binding_by_terminal(&self, id: &WorkspaceTerminalId) -> Option<Binding<Arc<O>>> {
        self.0.registry.lock().ok()?.binding_by_terminal(id)
    }

    pub fn retire_binding(&self, request: u64) {
        if let Ok(mut registry) = self.0.registry.lock() {
            registry.retire_binding(request);
            self.bump_revision();
        }
    }

    pub fn current_refresh_target(&self) -> Option<(u64, WorkspaceKey, ServiceId, PtyOpener)> {
        let slot = self.0.slot.lock().ok()?;
        let binding = slot.as_ref()?;
        Some((
            binding.authority_request,
            binding.scope.workspace().clone(),
            binding.control_service.clone(),
            binding.owner.pty_opener(),
        ))
    }

    pub fn park_current(&self) {
        self.clear_live_terminals_for(None);
        if let Ok(mut slot) = self.0.slot.lock()
            && let Some(binding) = slot.take()
        {
            binding.controller.set_display_active(false);
            self.bump_revision();
        }
    }

    /// Revoke current transport slot on link loss without blanking the last
    /// captured terminal frame so users can keep reading cached output offline.
    pub fn detach_current_keeping_display(&self) {
        self.clear_live_terminals_for(None);
        if let Ok(mut slot) = self.0.slot.lock()
            && slot.take().is_some()
        {
            self.bump_revision();
        }
    }

    pub fn wake_current(&self) {
        if let Ok(slot) = self.0.slot.lock()
            && let Some(binding) = slot.as_ref()
        {
            binding.controller.wake_observation();
        }
    }

    pub fn clear_current(&self) -> Result<(), &'static str> {
        self.clear_live_terminals_for(None);
        self.0
            .registry
            .lock()
            .map_err(|_| "Terminal registry unavailable")?
            .clear_current();
        self.bump_revision();
        Ok(())
    }

    pub fn withdraw_current(&self, workspace: &WorkspaceKey) {
        self.clear_live_terminals_for(Some(workspace));
        if let Ok(mut registry) = self.0.registry.lock() {
            registry.withdraw_current(workspace);
            self.bump_revision();
        }
    }

    #[cfg(feature = "test-support")]
    pub fn has_current_authority_for_test(&self, workspace: &WorkspaceKey) -> bool {
        let indexed = self.0.registry.lock().unwrap().current(workspace).is_some();
        indexed || self.0.slot.lock().unwrap().is_some()
    }
}
