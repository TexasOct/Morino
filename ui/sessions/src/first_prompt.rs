//! Navigation and reading admission for the session created for a first prompt.
use std::time::{Duration, Instant};

use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_ui_message::rows::RowPresentation;
use octarium_ui_surface::dock::tiling::LeafId;

use crate::row::SessionRow;

pub enum CreationFollow<'a> {
    Waiting,
    Settled,
    Ready(&'a SessionRow),
}

/// An observed row must match the session named by this submission's receipt.
pub fn creation_follow<'a>(
    submission: u64,
    created: Option<&(u64, SessionKey)>,
    settled: u64,
    rows: &'a [SessionRow],
) -> CreationFollow<'a> {
    match created {
        Some((request, key)) if *request == submission => rows
            .iter()
            .find(|row| &row.key == key)
            .map_or(CreationFollow::Waiting, CreationFollow::Ready),
        _ if settled >= submission => CreationFollow::Settled,
        _ => CreationFollow::Waiting,
    }
}

pub const READING_GRACE: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub enum Stage {
    Registering,
    Opening {
        request: u64,
        workspace: WorkspaceKey,
    },
    Creating {
        scope: Scope,
        source: LeafSelection,
        submission: u64,
    },
    Reading {
        scope: Scope,
        leaf: LeafId,
        reading: FirstPromptReading,
    },
    Abandoned,
}

/// Compare current selection, including a tab switch on the same leaf.
#[derive(Clone, PartialEq, Eq)]
pub struct LeafSelection {
    pub leaf: LeafId,
    pub primary_surface: bool,
    pub selected: Option<SessionKey>,
}

#[derive(Clone)]
pub struct Scope {
    pub request: u64,
    pub service: ServiceId,
    pub workspace: WorkspaceKey,
}

#[derive(Clone, Copy)]
pub struct Observation<'a> {
    pub request: u64,
    pub workspace: Option<&'a WorkspaceKey>,
    pub service: Option<&'a ServiceId>,
    pub observing: bool,
}

impl Scope {
    pub fn matches(&self, observation: Observation<'_>) -> bool {
        observation.request == self.request
            && observation.workspace == Some(&self.workspace)
            && observation.service == Some(&self.service)
            && observation.observing
    }
}

impl Stage {
    pub fn waits_for_creation(&self, observation: Observation<'_>) -> bool {
        match self {
            Self::Opening { request, workspace } => {
                observation.request == *request && observation.workspace == Some(workspace)
            }
            Self::Creating { scope, .. } => scope.matches(observation),
            _ => false,
        }
    }

    pub fn remains_current(
        &self,
        observation: Observation<'_>,
        on_draft: bool,
        active: &LeafSelection,
        rows: &[SessionRow],
    ) -> bool {
        match self {
            Self::Registering => on_draft,
            Self::Opening { .. } => self.waits_for_creation(observation),
            Self::Creating { scope, source, .. } => scope.matches(observation) && source == active,
            Self::Reading {
                scope,
                leaf,
                reading,
            } => {
                scope.matches(observation)
                    && active.leaf == *leaf
                    && active.primary_surface
                    && active.selected.as_ref() == Some(&reading.session)
                    && reading.observed(rows).is_some()
            }
            Self::Abandoned => true,
        }
    }

    pub fn allows_follow(
        &self,
        submission: u64,
        leaf: LeafId,
        observation: Observation<'_>,
        active: &LeafSelection,
    ) -> bool {
        match self {
            Self::Creating {
                scope,
                source,
                submission: expected,
            } if *expected == submission && source.leaf == leaf => {
                scope.matches(observation) && source == active
            }
            _ => true,
        }
    }
}

/// Delivery may precede the tab or transcript. Give control back after a
/// bounded wait so a lost observation cannot keep the handoff open forever.
pub fn reading_handoff_finished(
    ready: bool,
    animation_finished: bool,
    delivered_at: Option<Instant>,
    now: Instant,
) -> bool {
    (ready && animation_finished)
        || delivered_at.is_some_and(|at| now.saturating_duration_since(at) >= READING_GRACE)
}

#[derive(Clone)]
pub struct FirstPromptReading {
    pub session: SessionKey,
    pub incarnation: Option<u64>,
}

impl FirstPromptReading {
    pub fn observed<'a>(&self, rows: &'a [SessionRow]) -> Option<&'a SessionRow> {
        rows.iter()
            .find(|row| row.key == self.session && row.incarnation == self.incarnation)
    }

    /// A user row in this newly created session establishes reading readiness.
    /// It does not correlate a delivery receipt with an individual row.
    pub fn ready(&self, rows: &[SessionRow], history_attached: bool) -> bool {
        history_attached
            && self.observed(rows).is_some_and(|row| {
                row.transcript
                    .iter()
                    .any(|row| row.presentation == RowPresentation::User)
            })
    }
}
