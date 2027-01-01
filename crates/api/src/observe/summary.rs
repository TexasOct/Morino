//! Sidebar facts from the authorized membership stream; not session detail.
use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU64,
};

use serde::{Deserialize, Serialize};

use super::ObservationError;
use crate::{
    events::Bootstrap,
    identity::{BackendId, SessionKey, WorkspaceKey, is_durable_session_id},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    Partial,
    Complete,
}

/// Work evidence, not process liveness. `Idle` means no participating task;
/// an attached idle process does not itself count as work. Retain task outcome
/// evidence after execution stops rather than projecting it as `Idle`.
/// Positive outcomes must come from the task owner, not inferred from exit,
/// tab selection or absence of activity. Task generation is scoped to the
/// member's runtime generation and distinct from an observation cursor.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Work {
    Unknown,
    Idle,
    Task {
        runtime_generation: NonZeroU64,
        task_generation: NonZeroU64,
        evidence: TaskEvidence,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskEvidence {
    Running,
    Succeeded,
    Failed,
    Interrupted,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attention {
    pub permission: bool,
    pub input: bool,
}

/// Maximum Unicode scalar count permitted for a member outcome preview.
pub const MAX_OUTCOME_PREVIEW_CHARS: usize = 120;

/// Validates an optional single-line, bounded plain-text outcome preview.
pub fn validate_outcome_preview(preview: Option<&str>) -> Result<(), ObservationError> {
    let Some(text) = preview else {
        return Ok(());
    };
    if text.trim().is_empty()
        || text.chars().count() > MAX_OUTCOME_PREVIEW_CHARS
        || text.chars().any(char::is_control)
    {
        return Err(ObservationError::InvalidPayload);
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemberSummary {
    pub session: SessionKey,
    /// Existing durable registry membership epoch, not a cursor.
    pub membership_epoch: NonZeroU64,
    pub work: Work,
    pub attention: Attention,
    /// Optional sanitized plain-text excerpt of the final assistant message when `work` succeeded.
    pub outcome_preview: Option<String>,
}

/// Local execution facts only. Absence withdraws this service's evidence; it
/// does not remove the session from durable membership.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResidentChange {
    Upsert(MemberSummary),
    Withdraw(SessionKey),
}

pub type ResidentSubscription = Bootstrap<HashMap<SessionKey, MemberSummary>, ResidentChange>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceMembers {
    pub workspace: WorkspaceKey,
    pub coverage: Coverage,
    pub members: Vec<MemberSummary>,
}

impl WorkspaceMembers {
    pub fn validate(&self, backend: &BackendId) -> Result<(), ObservationError> {
        if &self.workspace.backend != backend {
            return Err(ObservationError::IdentityMismatch);
        }
        let mut seen = HashSet::new();
        for member in &self.members {
            validate_member(&self.workspace, &member.session)?;
            validate_outcome_preview(member.outcome_preview.as_deref())?;
            if !seen.insert(&member.session.session) {
                return Err(ObservationError::InvalidPayload);
            }
        }
        Ok(())
    }
}

pub fn validate_member(
    workspace: &WorkspaceKey,
    session: &SessionKey,
) -> Result<(), ObservationError> {
    if *workspace != session.workspace {
        return Err(ObservationError::IdentityMismatch);
    }
    if !is_durable_session_id(&session.session) {
        return Err(ObservationError::InvalidPayload);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Activity {
    Error,
    NeedsAttention,
    Active,
    Unknown,
    Completed,
    Idle,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspaceActivity {
    pub activity: Activity,
    pub running: usize,
}

/// Use `None` when the inventory is absent, disconnected or no longer valid.
/// Live positive evidence outranks incomplete coverage. Only a fully covered
/// workspace with at least one successful task and no uncertain tasks is Complete.
pub fn reduce_activity(current: Option<&WorkspaceMembers>) -> WorkspaceActivity {
    reduce_member_facts(
        current.is_some_and(|w| w.coverage == Coverage::Complete),
        current
            .into_iter()
            .flat_map(|w| w.members.iter().map(|m| (m.work, m.attention))),
    )
}

/// Reduce the exact authorized inventory, including members with no live lane.
pub fn reduce_member_facts(
    mut complete: bool,
    members: impl IntoIterator<Item = (Work, Attention)>,
) -> WorkspaceActivity {
    let mut running = 0;
    let mut failed = false;
    let mut attention = false;
    let mut succeeded = false;
    for (work, needs) in members {
        attention |= needs.permission || needs.input;
        match work {
            Work::Idle => (),
            Work::Unknown => complete = false,
            Work::Task { evidence, .. } => match evidence {
                TaskEvidence::Running => running += 1,
                TaskEvidence::Succeeded => succeeded = true,
                TaskEvidence::Failed => failed = true,
                TaskEvidence::Interrupted | TaskEvidence::Unknown => complete = false,
            },
        }
    }
    let activity = if failed {
        Activity::Error
    } else if attention {
        Activity::NeedsAttention
    } else if running > 0 {
        Activity::Active
    } else if !complete {
        Activity::Unknown
    } else if succeeded {
        Activity::Completed
    } else {
        Activity::Idle
    };
    WorkspaceActivity { activity, running }
}

/// One backend-authorized inventory. A workspace absent from this inventory
/// is unobserved, not an empty workspace.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Inventory {
    pub workspaces: Vec<WorkspaceMembers>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspaceChange {
    Upsert(WorkspaceMembers),
    Update {
        workspace: WorkspaceKey,
        coverage: Coverage,
        upserts: Vec<MemberSummary>,
        removals: Vec<SessionKey>,
    },
    Remove(WorkspaceKey),
}

impl Inventory {
    pub fn validate(&self, backend: &BackendId) -> Result<(), ObservationError> {
        let mut seen = HashSet::new();
        for workspace in &self.workspaces {
            workspace.validate(backend)?;
            if !seen.insert(&workspace.workspace) {
                return Err(ObservationError::InvalidPayload);
            }
        }
        Ok(())
    }

    pub fn apply(
        &self,
        backend: &BackendId,
        changes: Vec<WorkspaceChange>,
    ) -> Result<Self, ObservationError> {
        let mut next = self.clone();
        let mut seen = HashSet::new();
        for change in changes {
            let key = change.workspace();
            if &key.backend != backend {
                return Err(ObservationError::IdentityMismatch);
            }
            if !seen.insert(key.clone()) {
                return Err(ObservationError::InvalidPayload);
            }
            let index = next
                .workspaces
                .iter()
                .position(|item| item.workspace == *key);
            match change {
                WorkspaceChange::Upsert(workspace) => {
                    workspace.validate(backend)?;
                    if let Some(index) = index {
                        next.workspaces[index] = workspace;
                    } else {
                        next.workspaces.push(workspace);
                    }
                }
                WorkspaceChange::Remove(_) => {
                    next.workspaces
                        .remove(index.ok_or(ObservationError::InvalidPayload)?);
                }
                WorkspaceChange::Update {
                    workspace,
                    coverage,
                    upserts,
                    removals,
                } => {
                    let entry =
                        &mut next.workspaces[index.ok_or(ObservationError::InvalidPayload)?];
                    let mut touched = HashSet::new();
                    for removal in removals {
                        validate_member(&workspace, &removal)?;
                        let index = entry
                            .members
                            .iter()
                            .position(|item| item.session == removal)
                            .ok_or(ObservationError::InvalidPayload)?;
                        if !touched.insert(removal) {
                            return Err(ObservationError::InvalidPayload);
                        }
                        entry.members.remove(index);
                    }
                    for summary in upserts {
                        validate_member(&workspace, &summary.session)?;
                        validate_outcome_preview(summary.outcome_preview.as_deref())?;
                        if !touched.insert(summary.session.clone()) {
                            return Err(ObservationError::InvalidPayload);
                        }
                        if let Some(member) = entry
                            .members
                            .iter_mut()
                            .find(|item| item.session == summary.session)
                        {
                            *member = summary;
                        } else {
                            entry.members.push(summary);
                        }
                    }
                    entry.coverage = coverage;
                }
            }
        }
        Ok(next)
    }
}

impl WorkspaceChange {
    pub fn workspace(&self) -> &WorkspaceKey {
        match self {
            Self::Upsert(value) => &value.workspace,
            Self::Update { workspace, .. } | Self::Remove(workspace) => workspace,
        }
    }
}
