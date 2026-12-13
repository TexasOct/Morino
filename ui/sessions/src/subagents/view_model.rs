//! Immutable records the Subagents feature reads and the intents it emits.
//!
//! `SubagentsView` is projected from one session snapshot and grants no
//! inspection, steering or runtime authority. `InspectionScope` and
//! `InspectionIntent` capture the exact connection, runtime lease and opening
//! an explicit Inspect/Refresh was issued against; the request owner revalidates
//! them before any Backend command.
use std::sync::Arc;

use octarium_api::{ServiceId, identity::RuntimeLease, snapshots::SessionSnapshot};
use octarium_domain::session::subagents::{
    SubagentSnapshot,
    observation::{ObservationSnapshot, ObservationTarget},
};

use crate::subagents::{evidence::ChildEvidence, reading::ChildReading};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct InspectionScope {
    pub connection: u64,
    pub lease: RuntimeLease,
    pub incarnation: u64,
}
impl InspectionScope {
    pub fn capture(
        connection: u64,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
    ) -> Option<Self> {
        let generation = snapshot.generation.filter(|value| *value != 0)?;
        let incarnation = snapshot.opening.as_ref()?.incarnation;
        if incarnation == 0
            || service.epoch == 0
            || service.validate_workspace(&snapshot.key.workspace).is_err()
        {
            return None;
        }
        Some(Self {
            connection,
            lease: RuntimeLease {
                service: service.clone(),
                session: snapshot.key.clone(),
                generation,
            },
            incarnation,
        })
    }
}
#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub struct InspectionIntent {
    pub scope: InspectionScope,
    pub target: ObservationTarget,
    pub generation: u64,
}
#[derive(Clone, Default, PartialEq)]
pub struct InspectionView {
    pub scope: Option<InspectionScope>,
    pub generation: u64,
    pub enabled: bool,
    pub target: Option<ObservationTarget>,
    pub status: String,
    pub error: Option<(ObservationTarget, String)>,
    pub evidence: Option<Arc<ChildEvidence>>,
    /// Canonical child conversation reading; `None` keeps bounded evidence only.
    pub reading: Option<Arc<ChildReading>>,
}

#[derive(Clone, Default, PartialEq)]
pub struct SubagentsView {
    pub inventory: Option<Arc<SubagentSnapshot>>,
    pub observed: Option<Arc<ObservationSnapshot>>,
    pub connected: bool,
    pub inspection: InspectionView,
    pub saved: Vec<SavedEvidence>,
    pub protocol_error: Option<String>,
    pub history_error: Option<String>,
    pub status_uncertain: bool,
}

#[derive(Clone, PartialEq)]
pub struct SavedEvidence {
    pub identity: octarium_domain::session::subagents::observation::ObservationIdentity,
    pub task: Option<String>,
    pub output: Option<String>,
    pub truncated: bool,
}

/// Observed facts only; `inspection` is filled in by the request owner.
pub fn project(snapshot: &SessionSnapshot) -> SubagentsView {
    let conversation = &snapshot.conversation;
    let observation = &conversation.subagent_observation;
    SubagentsView {
        inventory: conversation.subagents.clone().map(Arc::new),
        observed: observation.snapshot.clone().map(Arc::new),
        connected: observation.connected,
        inspection: Default::default(),
        saved: observation
            .saved_details
            .iter()
            .map(|detail| SavedEvidence {
                identity: detail.identity.clone(),
                task: detail.task.clone(),
                output: detail.final_output.clone(),
                truncated: detail.task_truncated || detail.output_truncated,
            })
            .collect(),
        protocol_error: conversation.subagent_protocol_error.clone(),
        history_error: observation.history_error.clone(),
        status_uncertain: conversation.subagent_status_uncertain,
    }
}
