//! Presentation authority for the session created for a first prompt.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_sync::PoisonExt;

pub mod workspace;
use octarium_ui_message::rows::RowPresentation;
use octarium_ui_window::dock::tiling::LeafId;

use crate::{controller::creation::FirstPromptReceipt, reading::row::SessionRow};

#[cfg(test)]
mod tests;

pub enum CreationFollow<'a> {
    Waiting,
    Settled,
    Abandon,
    Ready(&'a SessionRow),
}

pub struct CreationFollowContext<'a> {
    pub handoff: Option<&'a Handoff>,
    pub observation: Observation<'a>,
    pub active: &'a LeafSelection,
    pub leaf: LeafId,
    pub navigation_blocked: bool,
}

/// Match the original submission and decide whether it can place its tab.
pub fn creation_follow<'a>(
    submission: u64,
    created: Option<&(u64, SessionKey)>,
    settled: u64,
    rows: &'a [SessionRow],
    context: CreationFollowContext<'_>,
) -> CreationFollow<'a> {
    let Some((_, key)) = created.filter(|(request, _)| *request == submission) else {
        return if settled >= submission {
            CreationFollow::Settled
        } else {
            CreationFollow::Waiting
        };
    };
    let Some(row) = rows.iter().find(|row| &row.key == key) else {
        return CreationFollow::Waiting;
    };
    if context.navigation_blocked {
        return CreationFollow::Waiting;
    }
    if context.handoff.is_some_and(|handoff| {
        !handoff.allows_follow(
            submission,
            context.leaf,
            context.observation,
            context.active,
        )
    }) {
        return CreationFollow::Abandon;
    }
    CreationFollow::Ready(row)
}

pub const READING_GRACE: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub struct Handoff {
    receipt: FirstPromptReceipt,
    stage: Stage,
    delivered_at: Option<Instant>,
}

#[derive(Clone)]
enum Stage {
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
struct Scope {
    request: u64,
    service: ServiceId,
    workspace: WorkspaceKey,
}

#[derive(Clone, Copy)]
pub struct Observation<'a> {
    pub request: u64,
    pub workspace: Option<&'a WorkspaceKey>,
    pub service: Option<&'a ServiceId>,
    pub observing: bool,
}

pub struct PollContext<'a> {
    pub observation: Observation<'a>,
    pub on_draft: bool,
    pub active: &'a LeafSelection,
    pub rows: &'a [SessionRow],
    pub composing: bool,
}

pub enum Poll {
    Unchanged,
    Animate { delivered_now: bool },
    Abandon,
    Finish,
    AbandonAndFinish,
}

impl Scope {
    fn matches(&self, observation: Observation<'_>) -> bool {
        observation.request == self.request
            && observation.workspace == Some(&self.workspace)
            && observation.service == Some(&self.service)
            && observation.observing
    }
}

impl Handoff {
    pub fn new(receipt: FirstPromptReceipt) -> Self {
        Self {
            receipt,
            stage: Stage::Registering,
            delivered_at: None,
        }
    }

    pub fn held(&self) -> bool {
        !matches!(self.stage, Stage::Abandoned)
    }

    pub fn pending(&self) -> bool {
        self.receipt.lock_or_recover().is_none()
    }

    pub fn owns_navigation(&self, receipt: &FirstPromptReceipt) -> bool {
        Arc::ptr_eq(&self.receipt, receipt) && self.held()
    }

    pub fn opening(&mut self, request: u64, workspace: WorkspaceKey) {
        self.stage = Stage::Opening { request, workspace };
    }

    pub fn creating(
        &mut self,
        receipt: &FirstPromptReceipt,
        observation: Observation<'_>,
        source: LeafSelection,
        submission: u64,
    ) -> bool {
        if !self.owns_navigation(receipt) {
            return false;
        }
        let (Some(service), Some(workspace)) = (observation.service, observation.workspace) else {
            return false;
        };
        self.stage = Stage::Creating {
            scope: Scope {
                request: observation.request,
                service: service.clone(),
                workspace: workspace.clone(),
            },
            source,
            submission,
        };
        true
    }

    pub fn followed(
        &mut self,
        leaf: LeafId,
        submission: u64,
        session: SessionKey,
        incarnation: Option<u64>,
    ) {
        if let Stage::Creating {
            scope,
            submission: expected,
            ..
        } = &self.stage
            && *expected == submission
        {
            self.stage = Stage::Reading {
                scope: scope.clone(),
                leaf,
                reading: FirstPromptReading {
                    session,
                    incarnation,
                },
            };
        }
    }

    /// Drop automatic presentation and return the leaf and submission whose
    /// creation wait may be cleared. The receipt still tracks the admitted work.
    pub fn abandon(&mut self) -> Option<(LeafId, u64)> {
        let Stage::Creating {
            source, submission, ..
        } = std::mem::replace(&mut self.stage, Stage::Abandoned)
        else {
            return None;
        };
        Some((source.leaf, submission))
    }

    pub fn inspector_ready(&self, observation: Observation<'_>) -> bool {
        match &self.stage {
            Stage::Creating { scope, .. } | Stage::Reading { scope, .. } => {
                scope.matches(observation)
            }
            _ => false,
        }
    }

    pub fn header_leaf(
        &self,
        observation: Observation<'_>,
        rows: &[SessionRow],
        active: impl FnOnce() -> LeafSelection,
    ) -> Option<LeafId> {
        let Stage::Reading { leaf, .. } = &self.stage else {
            return None;
        };
        let session = self.reading(observation, rows)?;
        active().shows(*leaf, session).then_some(*leaf)
    }

    /// This is the only detail that may be requested solely for the handoff.
    pub fn reading(
        &self,
        observation: Observation<'_>,
        rows: &[SessionRow],
    ) -> Option<&SessionKey> {
        let Stage::Reading { scope, reading, .. } = &self.stage else {
            return None;
        };
        (scope.matches(observation) && reading.observed(rows).is_some()).then_some(&reading.session)
    }

    pub fn waits_for_creation(&self, observation: Observation<'_>) -> bool {
        match &self.stage {
            Stage::Opening { request, workspace } => {
                observation.request == *request && observation.workspace == Some(workspace)
            }
            Stage::Creating { scope, .. } => scope.matches(observation),
            _ => false,
        }
    }

    fn remains_current(&self, context: &PollContext<'_>) -> bool {
        match &self.stage {
            Stage::Registering => context.on_draft,
            Stage::Opening { .. } => self.waits_for_creation(context.observation),
            Stage::Creating { scope, source, .. } => {
                scope.matches(context.observation) && source == context.active
            }
            Stage::Reading { leaf, reading, .. } => {
                context.active.shows(*leaf, &reading.session)
                    && self.reading(context.observation, context.rows).is_some()
            }
            Stage::Abandoned => true,
        }
    }

    fn allows_follow(
        &self,
        submission: u64,
        leaf: LeafId,
        observation: Observation<'_>,
        active: &LeafSelection,
    ) -> bool {
        match &self.stage {
            Stage::Creating {
                scope,
                source,
                submission: expected,
            } if *expected == submission && source.leaf == leaf => {
                scope.matches(observation) && source == active
            }
            _ => true,
        }
    }

    pub fn poll(
        &mut self,
        context: PollContext<'_>,
        advance_animation: impl FnOnce() -> (Instant, bool),
        history_attached: impl FnOnce(&SessionKey) -> bool,
    ) -> Poll {
        let outcome = *self.receipt.lock_or_recover();
        if !self.held() {
            return if outcome.is_some() {
                Poll::Finish
            } else {
                Poll::Unchanged
            };
        }
        if outcome == Some(false) {
            return if context.composing {
                Poll::Unchanged
            } else {
                Poll::AbandonAndFinish
            };
        }
        if !self.remains_current(&context) {
            return Poll::Abandon;
        }
        let (now, animation_finished) = advance_animation();
        if outcome != Some(true) || context.composing {
            return Poll::Animate {
                delivered_now: false,
            };
        }
        let ready = match &self.stage {
            Stage::Reading { reading, .. } => {
                reading.ready(context.rows, history_attached(&reading.session))
            }
            _ => false,
        };
        if ready && animation_finished {
            return Poll::Finish;
        }
        // Delivery can precede observation of the tab or transcript.
        if self
            .delivered_at
            .is_some_and(|at| now.saturating_duration_since(at) >= READING_GRACE)
        {
            return if ready {
                Poll::Finish
            } else {
                Poll::AbandonAndFinish
            };
        }
        let delivered_now = self.delivered_at.is_none();
        self.delivered_at.get_or_insert(now);
        Poll::Animate { delivered_now }
    }
}

impl LeafSelection {
    fn shows(&self, leaf: LeafId, session: &SessionKey) -> bool {
        self.leaf == leaf && self.primary_surface && self.selected.as_ref() == Some(session)
    }
}

#[derive(Clone)]
struct FirstPromptReading {
    session: SessionKey,
    incarnation: Option<u64>,
}

impl FirstPromptReading {
    fn observed<'a>(&self, rows: &'a [SessionRow]) -> Option<&'a SessionRow> {
        rows.iter()
            .find(|row| row.key == self.session && row.incarnation == self.incarnation)
    }

    /// A user row in this newly created session establishes reading readiness.
    /// It does not correlate a delivery receipt with an individual row.
    fn ready(&self, rows: &[SessionRow], history_attached: bool) -> bool {
        history_attached
            && self.observed(rows).is_some_and(|row| {
                row.transcript
                    .iter()
                    .any(|row| row.presentation == RowPresentation::User)
            })
    }
}
