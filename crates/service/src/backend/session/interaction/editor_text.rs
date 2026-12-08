//! Latest accepted editor intent, independent of opening and transcript identity.
use std::{collections::HashMap, num::NonZeroU64};

use octarium_api::{
    identity::{EditorTextVersion, RuntimeLease},
    snapshots::EditorTextObservation,
};

use crate::backend::LocalBackendWorker;
use crate::domain::RuntimeState;
use crate::domain::SessionId;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_domain::session::presentation::ClosePhase;

#[derive(Default)]
pub(in crate::backend) struct EditorTextState {
    sequence: u64,
    latest: HashMap<SessionId, EditorTextObservation>,
}

impl EditorTextState {
    pub(in crate::backend) fn snapshot(&self, id: &SessionId) -> Option<EditorTextObservation> {
        self.latest.get(id).cloned()
    }

    pub(in crate::backend) fn invalidate(&mut self, id: &SessionId) -> bool {
        self.latest.remove(id).is_some()
    }

    fn arrived(&mut self, lease: RuntimeLease, text: String) -> bool {
        let Some(sequence) = self.sequence.checked_add(1) else {
            return self.invalidate(&lease.session.session);
        };
        self.sequence = sequence;
        self.latest.insert(
            lease.session.session.clone(),
            EditorTextObservation {
                lease,
                version: EditorTextVersion::new(
                    NonZeroU64::new(sequence).expect("positive sequence"),
                ),
                text,
            },
        );
        true
    }

    #[cfg(test)]
    pub(in crate::backend) fn advance_clean_sequence(&mut self, sequence: u64) {
        assert!(self.latest.is_empty(), "isolated empty authority required");
        assert!(sequence >= self.sequence, "sequence cannot move backwards");
        self.sequence = sequence;
    }

    #[cfg(test)]
    pub(in crate::backend) fn sequence(&self) -> u64 {
        self.sequence
    }
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    fn editor_lease(&self, id: &SessionId) -> Option<RuntimeLease> {
        let lease = self.state.services.runtime.lease(id)?;
        let resource = self.state.sessions.get(id)?;
        if lease.service != self.inner.identity.service
            || lease.session.workspace != self.state.services.workspace
            || lease.session.session != *id
            || resource.session_id() != id
            || resource.runtime_generation() != Some(lease.generation)
            || !self.state.services.runtime.extension_lifecycle_open(id)
            || self.state.services.runtime.retirement_started()
            || !matches!(resource.close_phase(), ClosePhase::Open)
            || resource.workspace_switch_prepared()
            || matches!(resource.runtime_state(), RuntimeState::Crashed { .. })
        {
            return None;
        }
        Some(lease)
    }

    pub(in crate::backend) fn record_editor_text(
        &mut self,
        id: &SessionId,
        generation: u64,
        text: String,
    ) -> bool {
        let inner = std::sync::Arc::clone(&self.inner);
        let Ok(admission) = inner.admission.try_lock() else {
            return false;
        };
        if admission.retiring || admission.retired {
            return false;
        }
        let Some(lease) = self.editor_lease(id) else {
            return false;
        };
        if lease.generation != generation
            || self
                .state
                .lifecycle
                .session_closes
                .values()
                .any(|preparation| preparation.session == lease.session)
            || self.opening_workspace_prepared(&lease.session.workspace)
        {
            return false;
        }
        let changed = self.state.interaction.editor_text.arrived(lease, text);
        drop(admission);
        changed
    }

    pub(in crate::backend) fn reconcile_session_editor_text(&mut self, id: &SessionId) -> bool {
        let Some(observation) = self.state.interaction.editor_text.latest.get(id) else {
            return false;
        };
        // Temporary preparation records may precede failed capture and opening
        // publication. Only successful preparation explicitly invalidates text.
        if self.editor_lease(id).as_ref() != Some(&observation.lease) {
            return self.state.interaction.editor_text.invalidate(id);
        }
        if self
            .inner
            .admission
            .try_lock()
            .is_ok_and(|admission| admission.retiring || admission.retired)
        {
            return self.state.interaction.editor_text.invalidate(id);
        }
        false
    }

    pub(in crate::backend) fn reconcile_editor_text(&mut self) -> Vec<SessionId> {
        let ids: Vec<_> = self
            .state
            .interaction
            .editor_text
            .latest
            .keys()
            .cloned()
            .collect();
        ids.into_iter()
            .filter(|id| self.reconcile_session_editor_text(id))
            .collect()
    }
}
