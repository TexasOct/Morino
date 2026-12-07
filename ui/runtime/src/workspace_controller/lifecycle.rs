use octarium_api::{RequestId, ServiceId, WorkspaceKey, snapshots::RegistryVersion};

use super::{Refusal, WorkspaceController, navigation::Selection};

/// Incarnation shared by every window and parked tab for a workspace. Zero is
/// the initial active incarnation; archive invalidates it before local cleanup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TabGeneration(u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RegistryState {
    #[default]
    Active,
    Archiving,
    Archived,
}

#[derive(Default)]
pub(super) struct WorkspaceLifetime {
    tabs: TabGeneration,
    state: RegistryState,
    observed: Option<(ServiceId, u64)>,
    pending: Option<(RegistryChange, Phase)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Preserving,
    Submitted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryAction {
    Archive,
    Restore,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistryChange {
    pub workspace: WorkspaceKey,
    pub request: RequestId,
    pub expected: RegistryVersion,
    pub action: RegistryAction,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RegistryEffect {
    /// Preserve edits and original in-flight writes across all local owners.
    PreserveEdits(RegistryChange),
    /// Only this effect contacts registry authority. Consume it once, on its
    /// captured request; unresolved results are never replayed.
    Submit(RegistryChange),
}

/// Invalidate layout CAS at the Store, strip reopen references, transfer remote
/// archive edits into recovery custody, and clear live and parked tab bindings.
/// This is local bookkeeping; it must not send per-tab teardown RPCs. Revoke
/// local observation demand; daemon archive owns remote resource reclamation.
#[derive(Debug, PartialEq, Eq)]
pub struct InvalidateTabs {
    pub workspace: WorkspaceKey,
    pub retired: TabGeneration,
    pub replacement: TabGeneration,
    pub deselected: Vec<Selection>,
}

/// Client-only resources cannot produce a Submit or resource release effect.
#[derive(Debug, PartialEq, Eq)]
pub struct DropLocal<T>(pub T);

impl WorkspaceController {
    pub fn close_local<T>(&self, local: T) -> DropLocal<T> {
        DropLocal(local)
    }

    pub fn tab_fence(&self, workspace: &WorkspaceKey) -> Result<TabGeneration, Refusal> {
        match self.lifecycle.get(workspace) {
            None => Ok(TabGeneration::default()),
            Some(lifetime) if lifetime.state == RegistryState::Active => Ok(lifetime.tabs),
            Some(_) => Err(Refusal::Inactive),
        }
    }

    pub fn change_registry(
        &mut self,
        change: RegistryChange,
        current: &ServiceId,
        version: &RegistryVersion,
    ) -> Result<RegistryEffect, Refusal> {
        if change.workspace.backend != change.request.service.backend {
            return Err(Refusal::WrongScope);
        }
        if &change.request.service != current || &change.expected != version {
            return Err(Refusal::Stale);
        }
        let lifetime = self.lifecycle.entry(change.workspace.clone()).or_default();
        if lifetime.pending.is_some() {
            return Err(Refusal::Busy);
        }
        let (phase, effect) = match (lifetime.state, change.action) {
            (RegistryState::Active, RegistryAction::Archive) => (
                Phase::Preserving,
                RegistryEffect::PreserveEdits(change.clone()),
            ),
            (RegistryState::Archived, RegistryAction::Restore) => {
                (Phase::Submitted, RegistryEffect::Submit(change.clone()))
            }
            _ => return Err(Refusal::Inactive),
        };
        lifetime.pending = Some((change, phase));
        Ok(effect)
    }

    pub fn edits_preserved(
        &mut self,
        change: &RegistryChange,
        current: &ServiceId,
        version: &RegistryVersion,
        preserved: bool,
    ) -> Result<Option<RegistryEffect>, Refusal> {
        let lifetime = self
            .lifecycle
            .get_mut(&change.workspace)
            .ok_or(Refusal::Stale)?;
        if !matches!(&lifetime.pending, Some((pending, Phase::Preserving)) if pending == change) {
            return Err(Refusal::Stale);
        }
        if &change.request.service != current || &change.expected != version {
            lifetime.pending = None;
            return Err(Refusal::Stale);
        }
        if !preserved {
            lifetime.pending = None;
            return Ok(None);
        }
        lifetime.pending = Some((change.clone(), Phase::Submitted));
        Ok(Some(RegistryEffect::Submit(change.clone())))
    }

    /// Definite refusal only. Unknown retains the original until a correlated
    /// result or registry transition, and never issues another Submit.
    pub fn registry_refused(&mut self, change: &RegistryChange) -> bool {
        let Some(lifetime) = self.lifecycle.get_mut(&change.workspace) else {
            return false;
        };
        if matches!(&lifetime.pending, Some((pending, Phase::Submitted)) if pending == change) {
            lifetime.pending = None;
            true
        } else {
            false
        }
    }

    /// Apply registry authority (a validated observation or reconciled result).
    /// `current` must come from the live registry observer, not this receipt.
    /// On reconnect reconcile registry before admitting resource/placement work.
    pub fn reconcile_registry(
        &mut self,
        workspace: &WorkspaceKey,
        current: &ServiceId,
        source: &ServiceId,
        revision: u64,
        state: RegistryState,
    ) -> Result<Option<InvalidateTabs>, Refusal> {
        if workspace.backend != source.backend {
            return Err(Refusal::WrongScope);
        }
        if source != current {
            return Err(Refusal::Stale);
        }
        let lifetime = self.lifecycle.entry(workspace.clone()).or_default();
        if let Some((service, last)) = &lifetime.observed
            && service == source
            && revision <= *last
        {
            return Ok(None);
        }
        let invalidates = lifetime.state == RegistryState::Active && state != RegistryState::Active;
        let retired = lifetime.tabs;
        if invalidates {
            lifetime.tabs = TabGeneration(retired.0.checked_add(1).ok_or(Refusal::Exhausted)?);
        }
        let replacement = lifetime.tabs;
        let transitioned = lifetime.state != state;
        lifetime.state = state;
        lifetime.observed = Some((source.clone(), revision));
        if transitioned {
            lifetime.pending = None;
        }
        if !invalidates {
            return Ok(None);
        }
        self.layout_pending.remove(workspace);
        let mut deselected = Vec::new();
        self.navigation.retain(|_, selection| {
            if &selection.workspace == workspace {
                deselected.push(selection.clone());
                false
            } else {
                true
            }
        });
        Ok(Some(InvalidateTabs {
            workspace: workspace.clone(),
            retired,
            replacement,
            deselected,
        }))
    }
}
