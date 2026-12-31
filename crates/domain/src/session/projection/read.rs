//! Shared immutable predicates for the reducer and its observer projection.
use super::{
    ActivityItem, ActivityState, BTreeMap, ConversationPhase, ConversationSnapshot,
    RetainedObservation, SessionLiveness, SubagentSnapshot,
};

pub(super) fn has_active_observed_subagents(observation: &RetainedObservation) -> bool {
    observation.connected
        && observation
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.active_executions > 0)
}

pub(super) fn has_retained_extension_work(
    liveness: Option<SessionLiveness>,
    uncertain: bool,
    subagents: Option<&SubagentSnapshot>,
    observation: &RetainedObservation,
) -> bool {
    if has_active_observed_subagents(observation) {
        return true;
    }
    if let Some(liveness) = liveness {
        if liveness.active {
            return true;
        }
        if liveness.subagents_registered {
            return false;
        }
    }
    uncertain || subagents.is_some_and(SubagentSnapshot::blocks_parent_retirement)
}

pub(super) fn is_idle(
    phase: &ConversationPhase,
    extension_pending: bool,
    steering: &[String],
    follow_up: &[String],
    activities: &BTreeMap<String, ActivityItem>,
) -> bool {
    phase.is_finished()
        && !extension_pending
        && steering.is_empty()
        && follow_up.is_empty()
        && activities.values().all(|activity| {
            !matches!(
                activity.state,
                ActivityState::Queued | ActivityState::Running | ActivityState::WaitingForInput
            )
        })
}

impl ConversationSnapshot {
    /// Read the same idle predicate as the authoritative projection, without
    /// constructing a mutable reducer or cloning observed buffers.
    pub fn is_idle(&self) -> bool {
        is_idle(
            &self.phase,
            self.pending_extension_request.is_some(),
            &self.steering_queue,
            &self.follow_up_queue,
            &self.activities,
        )
    }

    pub fn has_retained_extension_work(&self) -> bool {
        has_retained_extension_work(
            self.session_liveness,
            self.subagent_status_uncertain,
            self.subagents.as_ref(),
            &self.subagent_observation,
        )
    }
}
