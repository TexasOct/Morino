use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::{
    WorkspaceDraft, WorkspaceDraftIntent, WorkspaceDraftPayload, WorkspaceDraftProposal,
    execution::{WorkspaceDraftExecution, WorkspaceDraftHandoff, WorkspaceDraftReservation},
    identity::WorkspaceProvisioningId,
    invalid,
};
use crate::error::{BackendError, ErrorCode};

pub const MAX_SETTLED_WORKSPACE_DRAFTS: usize = 64;

/// The full original and its receipts remain available for historical Inspect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettledWorkspaceDraft {
    pub revision: u64,
    pub intent: WorkspaceDraftIntent,
    pub proposal: WorkspaceDraftProposal,
    pub reservation: WorkspaceDraftReservation,
    pub execution: WorkspaceDraftExecution,
    pub handoff: WorkspaceDraftHandoff,
}

impl WorkspaceDraft {
    pub fn settled_original(
        &self,
        operation: &WorkspaceProvisioningId,
    ) -> Option<&SettledWorkspaceDraft> {
        self.settled
            .iter()
            .find(|entry| &entry.intent.operation == operation)
    }

    /// Build the exact atomic transition for the store and for receipt checking.
    /// The owner must have confirmed the destination before applying it.
    pub fn settlement_candidate(
        &self,
        handoff: &WorkspaceDraftHandoff,
        allow_clear: bool,
    ) -> Result<Self, BackendError> {
        if &WorkspaceDraftHandoff::from_source(self)? != handoff {
            return Err(BackendError::new(
                ErrorCode::Conflict,
                "workspace handoff changed its source",
            ));
        }
        if self.settled.len() >= MAX_SETTLED_WORKSPACE_DRAFTS {
            return Err(BackendError::new(
                ErrorCode::Backpressure,
                "workspace draft history is full",
            ));
        }
        let mut next = self.clone();
        let revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("workspace draft settlement revision overflow"))?;
        next.revision = revision;
        next.settled.push(SettledWorkspaceDraft {
            revision,
            intent: next.intent.take().expect("handoff checked intent"),
            proposal: next.provisioning.take().expect("handoff checked proposal"),
            reservation: next
                .reservation
                .take()
                .expect("handoff checked reservation"),
            execution: next.execution.take().expect("handoff checked execution"),
            handoff: handoff.clone(),
        });
        next.acceptance = None;
        if allow_clear && next.source_unchanged {
            next.content.payload = WorkspaceDraftPayload::default();
        }
        next.source_unchanged = false;
        next.validate()?;
        Ok(next)
    }

    pub(super) fn validate_settled(&self) -> Result<(), BackendError> {
        if self.settled.len() > MAX_SETTLED_WORKSPACE_DRAFTS {
            return Err(invalid("workspace draft history is full"));
        }
        let mut previous_revision = 0;
        let mut operations = HashSet::new();
        for entry in &self.settled {
            let intent = &entry.intent;
            if intent.draft != self.draft
                || intent.source_revision == 0
                || intent.source_revision < previous_revision
                || intent
                    .source_revision
                    .checked_add(6)
                    .is_none_or(|min| entry.revision < min)
                || entry.revision > self.revision
                || !operations.insert(&intent.operation)
            {
                return Err(invalid("invalid workspace draft history order"));
            }
            entry
                .reservation
                .validate_against(intent, &entry.proposal)?;
            entry.execution.validate_against(&entry.reservation)?;
            entry.handoff.validate_source(
                &self.window,
                intent,
                &entry.proposal,
                &entry.reservation,
            )?;
            previous_revision = entry.revision;
        }
        if self.intent.as_ref().is_some_and(|intent| {
            intent.source_revision < previous_revision || operations.contains(&intent.operation)
        }) {
            return Err(invalid("active workspace draft overlaps settled history"));
        }
        Ok(())
    }
}
