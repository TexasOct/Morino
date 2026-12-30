//! Assume-Guarantee trace oracle for subagent observations and active control.
use std::collections::{HashMap, HashSet, VecDeque};

use morino_domain::session::subagents::{
    MAX_RETAINED_INSPECTIONS, SubagentInspectionRequest,
    observation::{
        ControlDeliveryState, OBSERVATION_CONTROL_KIND, OBSERVATION_INSPECTION_KIND,
        OBSERVATION_KIND, ObservationEvent, ObservationFreshness, ObservationIdentity,
        ObservationNode, ObservationTarget, RetainedObservation,
    },
};

use super::engine::InvariantViolation;
use crate::{
    AgentCapabilities, Capability, SubagentAction, SubagentCapabilities, error::AgentCommandError,
};

const MAX_RETIRED_EPOCHS: usize = 16;

/// Assume-Guarantee trace checker for passive observations and active control.
pub struct SubagentTraceOracle {
    static_caps: AgentCapabilities,
    discovered_caps: Option<SubagentCapabilities>,
    retained: RetainedObservation,
    owner: Option<String>,
    active_epoch: Option<String>,
    active_revision: u64,
    retired_epochs: VecDeque<String>,
    inspect_limits: HashMap<String, (ObservationTarget, usize)>,
    receipt_states: HashMap<(String, String), ControlDeliveryState>,
    step: usize,
}

impl SubagentTraceOracle {
    /// Creates an oracle bound to an agent profile's declared static capabilities.
    pub fn new(static_caps: AgentCapabilities) -> Self {
        Self {
            static_caps,
            discovered_caps: None,
            retained: RetainedObservation::default(),
            owner: None,
            active_epoch: None,
            active_revision: 0,
            retired_epochs: VecDeque::new(),
            inspect_limits: HashMap::new(),
            receipt_states: HashMap::new(),
            step: 0,
        }
    }

    /// Returns the domain retention state maintained alongside the oracle.
    pub fn retained(&self) -> &RetainedObservation {
        &self.retained
    }

    fn violation(&self, invariant: &'static str, detail: impl Into<String>) -> InvariantViolation {
        InvariantViolation {
            step: self.step,
            invariant,
            detail: detail.into(),
        }
    }

    /// Validates dynamically discovered capabilities against the static declaration.
    pub fn record_discovered(
        &mut self,
        caps: SubagentCapabilities,
    ) -> Result<(), InvariantViolation> {
        self.step += 1;
        if !self.static_caps.supports(Capability::SubagentControl)
            && (caps.refresh || caps.inspect || caps.steer)
        {
            return Err(self.violation(
                "capability_soundness",
                format!(
                    "dynamic discovery advertised {caps:?} without static SubagentControl capability"
                ),
            ));
        }
        self.discovered_caps = Some(caps);
        Ok(())
    }

    /// Validates an active subagent action outcome against declared and discovered capabilities.
    pub fn record_action_attempt(
        &mut self,
        action: &SubagentAction,
        outcome: Result<(), &AgentCommandError>,
    ) -> Result<(), InvariantViolation> {
        self.step += 1;
        let static_allowed = self.static_caps.supports(Capability::SubagentControl);
        let discovered_allowed = self
            .discovered_caps
            .as_ref()
            .is_none_or(|caps| caps.supports(action));
        if !static_allowed || !discovered_allowed {
            return match outcome {
                Err(AgentCommandError::Unsupported {
                    capability: Capability::SubagentControl,
                }) => Ok(()),
                Ok(()) => Err(self.violation(
                    "capability_soundness",
                    format!(
                        "action {action:?} succeeded while unsupported (static={static_allowed}, discovered={discovered_allowed})"
                    ),
                )),
                Err(error) => Err(self.violation(
                    "capability_soundness",
                    format!(
                        "unsupported action {action:?} returned {error:?} instead of Unsupported(SubagentControl)"
                    ),
                )),
            };
        }
        if outcome.is_ok()
            && let SubagentAction::Inspect(SubagentInspectionRequest::Observation(request)) = action
        {
            self.inspect_limits.insert(
                request.request_id.clone(),
                (request.target.clone(), request.limit),
            );
        }
        Ok(())
    }

    /// Validates one observation event and applies it to the domain retention model.
    pub fn record_observation(
        &mut self,
        event: &ObservationEvent,
    ) -> Result<(), InvariantViolation> {
        self.step += 1;
        match event {
            ObservationEvent::Snapshot(Some(snapshot)) => {
                if snapshot.kind != OBSERVATION_KIND {
                    return Err(self.violation(
                        "snapshot_kind",
                        format!("unexpected snapshot kind {:?}", snapshot.kind),
                    ));
                }
                if snapshot.owner_session_uuid.is_empty() || snapshot.epoch.is_empty() {
                    return Err(self.violation(
                        "snapshot_identity",
                        "snapshot owner_session_uuid and epoch must be non-empty",
                    ));
                }
                let mut seen = HashSet::new();
                self.check_unique_identities(&snapshot.roots, &mut seen)?;
                if (snapshot.omitted.roots > 0
                    || snapshot.omitted.nodes > 0
                    || snapshot.omitted.history > 0)
                    && snapshot.coverage.complete
                {
                    return Err(self.violation(
                        "coverage_honesty",
                        format!(
                            "snapshot marked complete despite omitted counts {:?}",
                            snapshot.omitted
                        ),
                    ));
                }

                let prev_owner = self.owner.clone();
                let prev_epoch = self.active_epoch.clone();
                let prev_revision = self.active_revision;
                let was_retired = self.retired_epochs.contains(&snapshot.epoch);

                self.retained.apply(event.clone());

                let Some(after) = &self.retained.snapshot else {
                    return Err(self.violation(
                        "snapshot_retention",
                        "valid snapshot left retained snapshot empty",
                    ));
                };
                if let Some(expected_owner) = prev_owner.as_deref()
                    && after.owner_session_uuid != expected_owner
                {
                    return Err(self.violation(
                        "owner_isolation",
                        format!(
                            "foreign owner {:?} replaced {:?}",
                            after.owner_session_uuid, expected_owner
                        ),
                    ));
                }
                if was_retired && after.epoch == snapshot.epoch {
                    return Err(self.violation(
                        "retired_epoch_isolation",
                        format!("retired epoch {:?} resurrected", snapshot.epoch),
                    ));
                }
                if let Some(old_epoch) = prev_epoch.as_deref()
                    && old_epoch == snapshot.epoch
                    && snapshot.revision < prev_revision
                    && after.revision != prev_revision
                {
                    return Err(self.violation(
                        "revision_monotonicity",
                        format!(
                            "revision regressed from {prev_revision} to {} within epoch {old_epoch:?}",
                            after.revision
                        ),
                    ));
                }
                if let Some(old_epoch) = prev_epoch
                    && old_epoch != after.epoch
                {
                    self.retired_epochs.push_back(old_epoch);
                    while self.retired_epochs.len() > MAX_RETIRED_EPOCHS {
                        self.retired_epochs.pop_front();
                    }
                }
                self.owner = Some(after.owner_session_uuid.clone());
                self.active_epoch = Some(after.epoch.clone());
                self.active_revision = after.revision;
                Ok(())
            }
            ObservationEvent::Snapshot(None) => {
                self.retained.apply(event.clone());
                if self.retained.connected {
                    return Err(self.violation(
                        "disconnect_state",
                        "retained observation stayed connected after disconnect event",
                    ));
                }
                if let Some(snapshot) = &self.retained.snapshot {
                    self.check_disconnected_nodes(&snapshot.roots)?;
                }
                Ok(())
            }
            ObservationEvent::Inspection(Some(inspection)) => {
                let reply = &inspection.reply;
                if reply.kind != OBSERVATION_INSPECTION_KIND {
                    return Err(self.violation(
                        "inspection_kind",
                        format!("unexpected inspection reply kind {:?}", reply.kind),
                    ));
                }
                if reply.request_id.is_empty() {
                    return Err(self.violation(
                        "inspection_request_id",
                        "inspection reply request_id must be non-empty",
                    ));
                }
                if let Some((expected_target, limit)) = self.inspect_limits.get(&reply.request_id) {
                    if reply.target != *expected_target {
                        return Err(self.violation(
                            "inspection_target_binding",
                            format!(
                                "inspection reply target {:?} did not match requested {:?}",
                                reply.target, expected_target
                            ),
                        ));
                    }
                    if reply.messages.len() > *limit {
                        return Err(self.violation(
                            "inspection_limit_bound",
                            format!(
                                "inspection reply returned {} messages exceeding limit {limit}",
                                reply.messages.len()
                            ),
                        ));
                    }
                }

                let admitted = self.is_admitted(&reply.target);
                let prev_ids: Vec<String> = self
                    .retained
                    .inspections
                    .iter()
                    .map(|item| item.reply.request_id.clone())
                    .collect();

                self.retained.apply(event.clone());

                if self.retained.inspections.len() > MAX_RETAINED_INSPECTIONS {
                    return Err(self.violation(
                        "inspection_capacity",
                        format!(
                            "retained inspections {} exceeded cap {MAX_RETAINED_INSPECTIONS}",
                            self.retained.inspections.len()
                        ),
                    ));
                }
                if !admitted {
                    let after_ids: Vec<String> = self
                        .retained
                        .inspections
                        .iter()
                        .map(|item| item.reply.request_id.clone())
                        .collect();
                    if after_ids != prev_ids {
                        return Err(self.violation(
                            "inspection_admission",
                            "unadmitted inspection mutated retained inspections",
                        ));
                    }
                }
                Ok(())
            }
            ObservationEvent::Control(Some(receipt)) => {
                if receipt.kind != OBSERVATION_CONTROL_KIND {
                    return Err(self.violation(
                        "control_receipt_kind",
                        format!("unexpected control receipt kind {:?}", receipt.kind),
                    ));
                }
                if receipt.request_id.is_empty() {
                    return Err(self.violation(
                        "control_receipt_id",
                        "control receipt request_id must be non-empty",
                    ));
                }
                let key = (receipt.target.epoch.clone(), receipt.request_id.clone());
                if let Some(&previous) = self.receipt_states.get(&key) {
                    if previous.is_terminal() && previous != receipt.state {
                        return Err(self.violation(
                            "control_receipt_monotonicity",
                            format!(
                                "request {:?} in epoch {:?} changed from terminal {previous:?} to {:?}",
                                receipt.request_id, receipt.target.epoch, receipt.state
                            ),
                        ));
                    }
                } else {
                    self.receipt_states.insert(key.clone(), receipt.state);
                }
                if let Some(entry) = self.receipt_states.get_mut(&key)
                    && !entry.is_terminal()
                {
                    *entry = receipt.state;
                }

                let admitted = self.is_admitted(&receipt.target);
                let prev_state = self
                    .retained
                    .control_receipts
                    .iter()
                    .find(|item| item.request_id == receipt.request_id)
                    .map(|item| item.state);

                self.retained.apply(event.clone());

                if self.retained.control_receipts.len() > MAX_RETAINED_INSPECTIONS {
                    return Err(self.violation(
                        "control_receipt_capacity",
                        format!(
                            "retained control receipts {} exceeded cap {MAX_RETAINED_INSPECTIONS}",
                            self.retained.control_receipts.len()
                        ),
                    ));
                }
                let after_state = self
                    .retained
                    .control_receipts
                    .iter()
                    .find(|item| item.request_id == receipt.request_id)
                    .map(|item| item.state);
                if !admitted {
                    if after_state != prev_state {
                        return Err(self.violation(
                            "control_receipt_admission",
                            "unadmitted control receipt mutated retained receipts",
                        ));
                    }
                } else if let Some(prev) = prev_state
                    && prev.is_terminal()
                {
                    if after_state != Some(prev) {
                        return Err(self.violation(
                            "control_receipt_monotonicity",
                            format!("retained terminal state {prev:?} changed to {after_state:?}"),
                        ));
                    }
                } else if after_state != Some(receipt.state) {
                    return Err(self.violation(
                        "control_receipt_retention",
                        format!(
                            "admitted receipt expected {:?}, observed {after_state:?}",
                            receipt.state
                        ),
                    ));
                }
                Ok(())
            }
            ObservationEvent::Inspection(None) | ObservationEvent::Control(None) => {
                self.retained.apply(event.clone());
                Ok(())
            }
        }
    }

    /// Asserts no active-epoch control request remains stuck in `Queued` at exit.
    pub fn record_process_exit(&mut self) -> Result<(), InvariantViolation> {
        self.step += 1;
        let Some(epoch) = self.active_epoch.as_deref() else {
            return Ok(());
        };
        if let Some(((_, request_id), _)) = self
            .receipt_states
            .iter()
            .find(|((entry_epoch, _), state)| {
                entry_epoch == epoch && **state == ControlDeliveryState::Queued
            })
        {
            return Err(self.violation(
                "steer_liveness_on_exit",
                format!("request {request_id:?} stayed Queued after exit in epoch {epoch:?}"),
            ));
        }
        Ok(())
    }

    fn is_admitted(&self, target: &ObservationTarget) -> bool {
        self.retained.connected
            && self.retained.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.owner_session_uuid == target.identity.owner_session_uuid
                    && snapshot.epoch == target.epoch
            })
    }

    fn check_unique_identities(
        &self,
        nodes: &[ObservationNode],
        seen: &mut HashSet<ObservationIdentity>,
    ) -> Result<(), InvariantViolation> {
        for node in nodes {
            if !seen.insert(node.identity.clone()) {
                return Err(self.violation(
                    "unique_node_identity",
                    format!("duplicate node identity {:?}", node.identity),
                ));
            }
            self.check_unique_identities(&node.children, seen)?;
        }
        Ok(())
    }

    fn check_disconnected_nodes(
        &self,
        nodes: &[ObservationNode],
    ) -> Result<(), InvariantViolation> {
        for node in nodes {
            if node.freshness != Some(ObservationFreshness::Disconnected)
                || node.controls.is_some()
            {
                return Err(self.violation(
                    "disconnect_node_freshness",
                    format!(
                        "node {:?} retained freshness={:?} controls={:?} after disconnect",
                        node.identity, node.freshness, node.controls
                    ),
                ));
            }
            self.check_disconnected_nodes(&node.children)?;
        }
        Ok(())
    }
}
