//! New and first-send intents. Persisted draft/original custody remains with
//! the existing draft owner; nothing here is an alternative document format.

use octarium_api::{
    BackendError, RequestId, WorkspaceKey,
    workspace::drafts::{
        ClientWindowId, WorkspaceDraftExecution, WorkspaceDraftId,
        WorkspaceDraftProvisioningOriginal, WorkspaceDraftReservation,
    },
};
use octarium_ui_workspace::provisioning::{WorkspaceNativeAcceptance, WorkspaceReservation};

use super::{ProjectScope, Refusal, WorkspaceController};

/// Begin only a local draft. It does not reserve any daemon identity.
#[derive(Debug, PartialEq, Eq)]
pub struct BeginDraft {
    pub window: ClientWindowId,
    pub draft: WorkspaceDraftId,
    pub project: ProjectScope,
}

impl WorkspaceController {
    pub fn begin(
        &self,
        window: ClientWindowId,
        project: ProjectScope,
    ) -> Result<BeginDraft, BackendError> {
        Ok(BeginDraft {
            window,
            draft: WorkspaceDraftId::generate()?,
            project,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct CreateWorkspace {
    pub draft: BeginDraft,
    pub request: RequestId,
    pub title: String,
}

impl BeginDraft {
    /// Explicit create without Send. Consume once on the captured request.
    pub fn create(self, request: RequestId, title: String) -> Result<CreateWorkspace, Refusal> {
        if request.service.backend != self.project.backend {
            return Err(Refusal::WrongScope);
        }
        Ok(CreateWorkspace {
            draft: self,
            request,
            title,
        })
    }
}

impl CreateWorkspace {
    pub fn created(
        &self,
        request: &RequestId,
        workspace: WorkspaceKey,
    ) -> Result<WorkspaceKey, Refusal> {
        if &self.request != request || workspace.backend != self.draft.project.backend {
            return Err(Refusal::Stale);
        }
        Ok(workspace)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum FirstSendEffect {
    /// Send only after the original has been durably retained. No retry.
    Reserve(Box<WorkspaceDraftProvisioningOriginal>),
    /// Prepare (but do not send) using ONLY the live Reserve reply. Retain the
    /// validated reservation and the exact prepared execution before sending.
    Prepare(Box<WorkspaceReservation>),
    /// Read the frozen reservation, then (if present) the execution outcome
    /// for that exact reservation. Neither result grants permission to send.
    Inspect(Box<WorkspaceDraftProvisioningOriginal>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirstSendReceipt {
    pub reservation: WorkspaceDraftReservation,
    /// Reservation proves creation only. Native acceptance is separate and does
    /// not imply task success, current navigation or permission to clear a draft.
    pub delivered: Option<WorkspaceNativeAcceptance>,
}

/// Live attempt for one frozen draft. Only a fresh live Reserve result can
/// yield Prepare, once. Rehydration starts inspect-only, even before Execute.
pub struct FirstSend {
    original: WorkspaceDraftProvisioningOriginal,
    phase: Phase,
    receipt: Option<FirstSendReceipt>,
    execution: Option<WorkspaceDraftExecution>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    AwaitReserve,
    Preparing,
    InspectOnly,
}

impl FirstSend {
    /// Call exactly once for a newly frozen, durably retained original. A
    /// retained original loaded from the draft owner instead uses `recover`.
    pub fn start(
        draft: BeginDraft,
        original: WorkspaceDraftProvisioningOriginal,
    ) -> Result<(Self, FirstSendEffect), Refusal> {
        if draft.draft != original.intent.draft
            || draft.project.backend != original.intent.target.backend
            || draft.project.project != original.intent.target.project
        {
            return Err(Refusal::WrongScope);
        }
        let mut send = Self::recover(original)?;
        send.phase = Phase::AwaitReserve;
        let effect = FirstSendEffect::Reserve(Box::new(send.original.clone()));
        Ok((send, effect))
    }

    pub fn recover(original: WorkspaceDraftProvisioningOriginal) -> Result<Self, Refusal> {
        original.validate().map_err(|_| Refusal::Stale)?;
        Ok(Self {
            original,
            phase: Phase::InspectOnly,
            receipt: None,
            execution: None,
        })
    }

    /// Lost/uncertain Reserve (including Missing on inspect) never allocates a
    /// replacement or unlocks another Prepare. The inspect targets this original.
    pub fn inspect(&mut self) -> FirstSendEffect {
        self.phase = Phase::InspectOnly;
        FirstSendEffect::Inspect(Box::new(self.original.clone()))
    }

    pub fn reserved(&mut self, reply: WorkspaceReservation) -> Result<FirstSendEffect, Refusal> {
        if self.phase != Phase::AwaitReserve {
            return Err(Refusal::Stale);
        }
        self.record_reservation(&reply)?;
        self.phase = Phase::Preparing;
        Ok(FirstSendEffect::Prepare(Box::new(reply)))
    }

    /// An inspected reservation can update the receipt but never grant Prepare.
    pub fn inspected(&mut self, reply: &WorkspaceReservation) -> Result<(), Refusal> {
        if self.phase != Phase::InspectOnly {
            return Err(Refusal::Stale);
        }
        self.record_reservation(reply)
    }

    fn record_reservation(&mut self, reply: &WorkspaceReservation) -> Result<(), Refusal> {
        let reservation = reply
            .draft_reservation(&self.original)
            .map_err(|_| Refusal::Stale)?;
        match &self.receipt {
            Some(receipt) if receipt.reservation != reservation => Err(Refusal::Stale),
            Some(_) => Ok(()),
            None => {
                self.receipt = Some(FirstSendReceipt {
                    reservation,
                    delivered: None,
                });
                Ok(())
            }
        }
    }

    /// The adapter must hold the non-cloneable prepared execution, persist its
    /// exact identity, and consume only that request after this admits it.
    /// A fact restored after a crash is not a live permit.
    pub fn execution_retained(
        &mut self,
        execution: WorkspaceDraftExecution,
    ) -> Result<(), Refusal> {
        if self.phase != Phase::Preparing {
            return Err(Refusal::Stale);
        }
        let receipt = self.receipt.as_ref().ok_or(Refusal::Stale)?;
        execution
            .validate_against(&receipt.reservation)
            .map_err(|_| Refusal::Stale)?;
        self.execution = Some(execution);
        self.phase = Phase::InspectOnly;
        Ok(())
    }

    pub fn delivered(
        &mut self,
        original: &WorkspaceReservation,
        execution: &WorkspaceDraftExecution,
        acceptance: WorkspaceNativeAcceptance,
    ) -> Result<(), Refusal> {
        if self.execution.as_ref() != Some(execution) {
            return Err(Refusal::Stale);
        }
        self.record_delivery(original, acceptance)
    }

    /// The inspect adapter already checked the full reserved original on the
    /// addressed backend. Historical acceptance may come from a prior epoch.
    pub fn inspected_delivery(
        &mut self,
        original: &WorkspaceReservation,
        acceptance: WorkspaceNativeAcceptance,
    ) -> Result<(), Refusal> {
        if self.phase != Phase::InspectOnly {
            return Err(Refusal::Stale);
        }
        self.record_delivery(original, acceptance)
    }

    fn record_delivery(
        &mut self,
        original: &WorkspaceReservation,
        acceptance: WorkspaceNativeAcceptance,
    ) -> Result<(), Refusal> {
        if acceptance.service.backend != self.original.intent.target.backend
            || acceptance.service.epoch == 0
            || acceptance.generation == 0
            || acceptance.opening_incarnation == 0
            || acceptance.request_id.is_empty()
            || acceptance.request_id.len() > 4096
            || acceptance.request_id.chars().any(char::is_control)
            || acceptance.dispatch_revision <= original.revision
        {
            return Err(Refusal::Stale);
        }
        self.record_reservation(original)?;
        let receipt = self.receipt.as_mut().ok_or(Refusal::Stale)?;
        if receipt
            .delivered
            .as_ref()
            .is_some_and(|prior| prior != &acceptance)
        {
            return Err(Refusal::Stale);
        }
        receipt.delivered = Some(acceptance);
        Ok(())
    }

    pub fn receipt(&self) -> Option<&FirstSendReceipt> {
        self.receipt.as_ref()
    }
}
