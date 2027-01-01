//! Original child steering requests and delivery receipt custody.
//!
//! Dispatch is not delivery: only exact matching `ObservationControlReceipt`
//! entries in the parent session snapshot prove `Queued`, `Delivered`,
//! `Refused`, or `Unknown`. Terminal receipts (`Delivered`, `Refused`) never
//! regress, and unknown outcomes keep receipt-only status probing available.
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use morino_api::{
    BackendHandle, Command, CommandResult, ErrorCode, RequestHandle, RequestPoll, ServiceId,
    SessionKey, snapshots::SessionSnapshot,
};
use morino_domain::session::subagents::{
    SubagentState,
    observation::{
        ControlDeliveryState, MAX_STEER_TEXT_BYTES, ObservationFreshness, ObservationIdentity,
        ObservationNodeKind, ObservationSteerRequest, ObservationTarget,
    },
};
use morino_ui_core::runtime::clock::AwakeDeadline;

use crate::{
    controller::custody::SessionHandle,
    subagents::{
        model::find_observation_node,
        view_model::{ChildSteerPhase, ChildSteerView, InspectionScope, SteerIntent},
    },
};

struct OriginalSteer {
    scope: InspectionScope,
    request: ObservationSteerRequest,
    handle: Option<RequestHandle<CommandResult>>,
    terminal: bool,
    adoptable: bool,
    phase: ChildSteerPhase,
    reason: Option<String>,
    receipt_terminal: bool,
    can_probe_receipt: bool,
    message_preview: Option<String>,
    observed_revision: Option<u64>,
    observed_snapshot: Option<Weak<SessionSnapshot>>,
    observe_until: AwakeDeadline,
}

#[derive(Default)]
pub(crate) struct Steerings {
    originals: Vec<OriginalSteer>,
    errors: HashMap<(SessionKey, ObservationIdentity), (Option<ObservationTarget>, String)>,
}

impl Steerings {
    pub(crate) fn withdraw(&mut self) {
        self.errors.clear();
        for original in &mut self.originals {
            original.adoptable = false;
        }
    }

    pub(crate) fn is_settled(&self) -> bool {
        self.originals.iter().all(|original| original.terminal)
    }

    fn feedback(&mut self, intent: SteerIntent, error: String) {
        self.errors.insert(
            (intent.scope.lease.session, intent.target.identity.clone()),
            (Some(intent.target), error),
        );
    }

    fn prune(&mut self, evict_other_inactive_for: Option<&SessionKey>) {
        let mut latest = HashMap::new();
        for (idx, original) in self.originals.iter().enumerate() {
            latest.insert(
                (
                    original.scope.lease.session.clone(),
                    original.request.target.identity.clone(),
                ),
                idx,
            );
        }
        let mut idx = 0;
        self.originals.retain(|original| {
            let current_idx = idx;
            idx += 1;
            let keep_unresolved = !original.terminal
                || (original.adoptable
                    && matches!(
                        original.phase,
                        ChildSteerPhase::Queued | ChildSteerPhase::Unknown
                    ));
            let is_latest = latest.get(&(
                original.scope.lease.session.clone(),
                original.request.target.identity.clone(),
            )) == Some(&current_idx);
            let evict_inactive_other = evict_other_inactive_for.is_some_and(|active_session| {
                &original.scope.lease.session != active_session && !original.adoptable
            });
            keep_unresolved || (is_latest && !evict_inactive_other)
        });
    }

    fn validate_submit(
        &self,
        connection: u64,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        intent: &SteerIntent,
    ) -> Result<(), String> {
        let scope = InspectionScope::capture(connection, service, snapshot)
            .ok_or_else(|| "Steering scope is unavailable.".to_owned())?;
        if scope != intent.scope {
            return Err("Steering scope changed; no command submitted.".into());
        }
        let observed = &snapshot.conversation.subagent_observation;
        let Some(obs_snapshot) = observed.snapshot.as_ref() else {
            return Err("Subagent observation snapshot is unavailable.".into());
        };
        if !observed.connected
            || obs_snapshot.owner_session_uuid != intent.target.identity.owner_session_uuid
            || obs_snapshot.epoch != intent.target.epoch
        {
            return Err("Subagent observation target is disconnected or stale.".into());
        }
        if !intent.receipt_only {
            if intent.message.trim().is_empty() {
                return Err("Steer message cannot be empty.".into());
            }
            if intent.message.len() > MAX_STEER_TEXT_BYTES {
                return Err(format!(
                    "Steer message exceeds the {MAX_STEER_TEXT_BYTES}-byte limit."
                ));
            }
            let Some(node) = find_observation_node(obs_snapshot, &intent.target) else {
                return Err("Subagent steering target is unavailable.".into());
            };
            let allowed = node.kind == ObservationNodeKind::Agent
                && node
                    .controls
                    .as_ref()
                    .is_some_and(|controls| controls.steer)
                && matches!(node.state, SubagentState::Running | SubagentState::Queued)
                && node.freshness == Some(ObservationFreshness::Live);
            if !allowed {
                return Err("Subagent does not currently accept steering.".into());
            }
            let in_flight = self.originals.iter().any(|original| {
                original.scope.lease.session == snapshot.key
                    && (original.request.target.identity == intent.target.identity
                        || original
                            .request
                            .target
                            .identity
                            .same_child(&intent.target.identity))
                    && !original.terminal
            });
            if in_flight {
                return Err("A steer command for this subagent is already sending.".into());
            }
        } else if intent
            .probe_request_id
            .as_deref()
            .is_none_or(|id| id.trim().is_empty())
        {
            return Err("Receipt probe requires an original request ID.".into());
        }
        Ok(())
    }

    fn submit(
        &mut self,
        backend: &BackendHandle,
        connection: u64,
        snapshot: &SessionSnapshot,
        intent: SteerIntent,
    ) -> Result<(), String> {
        let service = backend.identity();
        self.validate_submit(connection, &service, snapshot, &intent)?;
        self.prune(None);
        if self.originals.len() >= 256 {
            self.prune(Some(&snapshot.key));
        }
        if self.originals.len() >= 256 {
            return Err("Child steering capacity reached; no request submitted.".into());
        }
        let message_preview = if intent.receipt_only {
            self.originals
                .iter()
                .rev()
                .find(|old| {
                    old.scope.lease.session == snapshot.key
                        && Some(old.request.request_id.as_str())
                            == intent.probe_request_id.as_deref()
                })
                .and_then(|old| old.message_preview.clone())
        } else {
            Some(preview_text(&intent.message))
        };
        let request = if intent.receipt_only {
            ObservationSteerRequest {
                request_id: intent.probe_request_id.clone().unwrap_or_default(),
                target: intent.target.clone(),
                message: String::new(),
                receipt_only: true,
            }
        } else {
            backend
                .new_subagent_steering_for(
                    &snapshot.key,
                    intent.target.clone(),
                    intent.message.clone(),
                )
                .map_err(|error| error.to_string())?
        };
        if request.target != intent.target {
            return Err("Steering factory returned a foreign target; no dispatch.".into());
        }
        self.errors
            .remove(&(snapshot.key.clone(), intent.target.identity.clone()));
        let result = backend.command(Command::SteerSubagentObservation {
            lease: intent.scope.lease.clone(),
            request: request.clone(),
        });
        let (handle, terminal, phase, reason, receipt_terminal, can_probe_receipt) = match result {
            Ok(handle) => (
                Some(handle),
                false,
                ChildSteerPhase::Sending,
                None,
                false,
                false,
            ),
            Err(error) if terminal_refusal(error.code) => (
                None,
                true,
                ChildSteerPhase::Refused,
                Some(error.to_string()),
                true,
                false,
            ),
            Err(error) => (
                None,
                true,
                ChildSteerPhase::Unknown,
                Some(error.to_string()),
                false,
                true,
            ),
        };
        self.originals.push(OriginalSteer {
            scope: intent.scope,
            request,
            handle,
            terminal,
            adoptable: true,
            phase,
            reason,
            receipt_terminal,
            can_probe_receipt,
            message_preview,
            observed_revision: None,
            observed_snapshot: None,
            observe_until: AwakeDeadline::after(Duration::from_secs(30)),
        });
        Ok(())
    }

    fn views(
        &self,
        connection: u64,
        service: Option<&ServiceId>,
        snapshot: &SessionSnapshot,
    ) -> Vec<ChildSteerView> {
        let scope =
            service.and_then(|service| InspectionScope::capture(connection, service, snapshot));
        let mut latest_by_target: HashMap<ObservationIdentity, &OriginalSteer> = HashMap::new();
        for original in &self.originals {
            if original.scope.lease.session == snapshot.key
                && original.adoptable
                && Some(&original.scope) == scope.as_ref()
            {
                latest_by_target.insert(original.request.target.identity.clone(), original);
            }
        }
        let mut views = Vec::new();
        let mut seen = HashSet::new();
        for (id, original) in latest_by_target {
            seen.insert(id);
            views.push(ChildSteerView {
                target: Some(original.request.target.clone()),
                request_id: Some(original.request.request_id.clone()),
                phase: original.phase,
                reason: original.reason.clone(),
                can_probe_receipt: original.can_probe_receipt,
                message_preview: original.message_preview.clone(),
            });
        }
        for ((session, id), (target, error)) in &self.errors {
            if session == &snapshot.key && !seen.contains(id) {
                views.push(ChildSteerView {
                    target: target.clone(),
                    request_id: None,
                    phase: ChildSteerPhase::Refused,
                    reason: Some(error.clone()),
                    can_probe_receipt: false,
                    message_preview: None,
                });
            }
        }
        views
    }

    fn tick(&mut self) -> bool {
        let mut changed = false;
        for original in &mut self.originals {
            if original.terminal {
                continue;
            }
            let Some(handle) = &original.handle else {
                continue;
            };
            let result = match handle.try_poll() {
                Ok(RequestPoll::Pending) => continue,
                Err(error) if error.code == ErrorCode::Busy => continue,
                Err(error) => {
                    changed = true;
                    original.terminal = true;
                    if !original.receipt_terminal {
                        original.phase = ChildSteerPhase::Unknown;
                        original.reason = Some(error.to_string());
                        original.can_probe_receipt = true;
                    }
                    continue;
                }
                Ok(RequestPoll::Ready(result)) => result,
            };
            changed = true;
            original.terminal = true;
            let correlated =
                handle.id().service == original.scope.lease.service && handle.id().sequence != 0;
            match result {
                Ok(CommandResult::ChildSteeringDispatched { lease, request })
                    if correlated
                        && lease == original.scope.lease
                        && request.request_id == original.request.request_id
                        && request.target == original.request.target =>
                {
                    if !original.receipt_terminal && original.phase == ChildSteerPhase::Sending {
                        original.phase = ChildSteerPhase::Queued;
                        original.can_probe_receipt = true;
                    }
                }
                Err(error) if correlated && terminal_refusal(error.code) => {
                    original.handle = None;
                    if !original.receipt_terminal {
                        original.phase = ChildSteerPhase::Refused;
                        original.reason = Some(error.to_string());
                        original.receipt_terminal = true;
                        original.can_probe_receipt = false;
                    }
                }
                _ => {
                    if !original.receipt_terminal {
                        original.phase = ChildSteerPhase::Unknown;
                        original.reason = Some("Steering outcome unknown.".into());
                        original.can_probe_receipt = true;
                    }
                }
            }
        }
        changed
    }

    fn reconcile(
        &mut self,
        connection: u64,
        service: Option<&ServiceId>,
        aggregate: &HashMap<SessionKey, Arc<SessionSnapshot>>,
        details: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    ) -> bool {
        let mut changed = false;
        for original in &mut self.originals {
            let key = &original.scope.lease.session;
            let capture = |snapshot| {
                service.and_then(|service| InspectionScope::capture(connection, service, snapshot))
            };
            let valid = aggregate
                .get(key)
                .and_then(|snapshot| capture(snapshot))
                .as_ref()
                == Some(&original.scope);
            if original.adoptable && !valid {
                original.adoptable = false;
                changed = true;
            }
            let Some(snapshot) = details.get(key).filter(|snapshot| {
                original.adoptable && capture(snapshot).as_ref() == Some(&original.scope)
            }) else {
                continue;
            };
            if original
                .observed_snapshot
                .as_ref()
                .and_then(Weak::upgrade)
                .is_some_and(|prev| Arc::ptr_eq(&prev, snapshot))
                && original.observed_revision == Some(snapshot.revision)
            {
                continue;
            }
            original.observed_snapshot = Some(Arc::downgrade(snapshot));
            original.observed_revision = Some(snapshot.revision);
            let Some(receipt) = snapshot
                .conversation
                .subagent_observation
                .control_receipts
                .iter()
                .rev()
                .find(|receipt| original.request.matches(receipt))
            else {
                continue;
            };
            if original.receipt_terminal {
                continue;
            }
            let (next_phase, next_terminal, next_probe) = match receipt.state {
                ControlDeliveryState::Queued => (ChildSteerPhase::Queued, false, true),
                ControlDeliveryState::Delivered => (ChildSteerPhase::Delivered, true, false),
                ControlDeliveryState::Refused => (ChildSteerPhase::Refused, true, false),
                ControlDeliveryState::Unknown => (ChildSteerPhase::Unknown, false, true),
            };
            if original.phase != next_phase
                || original.reason != receipt.reason
                || original.receipt_terminal != next_terminal
                || original.can_probe_receipt != next_probe
            {
                original.phase = next_phase;
                original.reason = receipt.reason.clone();
                original.receipt_terminal = next_terminal;
                original.can_probe_receipt = next_probe;
                changed = true;
            }
        }
        self.prune(None);
        self.errors.retain(|(session, _), _| {
            aggregate.contains_key(session) || details.contains_key(session)
        });
        changed
    }
}

impl SessionHandle {
    fn with_steerings<R>(&self, operation: impl FnOnce(&mut Steerings) -> R) -> Result<R, String> {
        self.with(|owner| operation(&mut owner.steerings))
    }

    pub fn steer_child(
        &mut self,
        backend: &BackendHandle,
        connection: u64,
        snapshot: &SessionSnapshot,
        intent: SteerIntent,
    ) -> Result<(), String> {
        self.with_steerings(|owner| owner.submit(backend, connection, snapshot, intent))?
    }

    pub fn steer_feedback(&mut self, intent: SteerIntent, error: String) {
        let _ = self.with_steerings(|owner| owner.feedback(intent, error));
    }

    pub fn steer_views(
        &self,
        connection: u64,
        service: Option<&ServiceId>,
        snapshot: &SessionSnapshot,
    ) -> Vec<ChildSteerView> {
        self.with_steerings(|owner| owner.views(connection, service, snapshot))
            .unwrap_or_default()
    }

    pub fn steer_demands(
        &self,
        request: u64,
        service: &ServiceId,
        _now: Instant,
    ) -> HashSet<SessionKey> {
        self.with_steerings(|owner| {
            owner
                .originals
                .iter()
                .filter(|original| {
                    original.adoptable
                        && (!original.terminal
                            || matches!(
                                original.phase,
                                ChildSteerPhase::Queued | ChildSteerPhase::Unknown
                            ))
                        && !original.observe_until.is_expired()
                        && original.scope.connection == request
                        && original.scope.lease.service == *service
                })
                .map(|original| original.scope.lease.session.clone())
                .collect()
        })
        .unwrap_or_default()
    }

    pub fn poll_steerings(
        &mut self,
        connection: u64,
        service: Option<&ServiceId>,
        aggregate: &HashMap<SessionKey, Arc<SessionSnapshot>>,
        details: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    ) -> bool {
        self.with_steerings(|owner| {
            let ticked = owner.tick();
            ticked | owner.reconcile(connection, service, aggregate, details)
        })
        .unwrap_or(false)
    }
}

fn terminal_refusal(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::Rejected
            | ErrorCode::Backpressure
            | ErrorCode::NotFound
            | ErrorCode::StaleGeneration
            | ErrorCode::Unsupported
            | ErrorCode::InvalidInput
    )
}

fn preview_text(message: &str) -> String {
    let single = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single.chars();
    let head: String = chars.by_ref().take(80).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use morino_api::BackendError;
    use morino_domain::session::subagents::observation::{
        OBSERVATION_CONTROL_KIND, ObservationControlReceipt,
    };
    use serde_json::json;

    use super::*;
    use crate::controller::sync::workspace::client::tests::CommandBackend;

    fn fixture() -> (
        BackendHandle,
        Arc<CommandBackend>,
        SessionSnapshot,
        InspectionScope,
        ObservationTarget,
    ) {
        let backend = CommandBackend::new(4);
        let handle: BackendHandle = backend.clone();
        let mut snapshot =
            crate::controller::input::drafts::composer::test_snapshot(&backend.session("parent"));
        let observation = &mut snapshot.conversation.subagent_observation;
        observation.connected = true;
        observation.snapshot = Some(
            serde_json::from_value(json!({
                "kind":"morino.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"epoch","revision":1,
                "coverage":{"complete":true,"modes":[],"limitations":[]},
                "roots":[{
                    "identity":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run-1","nodeId":"node-1"},
                    "kind":"agent","label":"Worker","state":"running","freshness":"live",
                    "controls":{"steer":true},"children":[]
                }],
                "activeExecutions":1,"omitted":{"roots":0,"nodes":0,"history":0}
            }))
            .unwrap(),
        );
        let scope = InspectionScope::capture(3, &backend.service, &snapshot).unwrap();
        let target: ObservationTarget = serde_json::from_value(json!({
            "ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run-1","nodeId":"node-1","epoch":"epoch"
        }))
        .unwrap();
        (handle, backend, snapshot, scope, target)
    }

    #[test]
    fn steer_transitions_sending_to_queued_to_delivered_and_never_regresses() {
        let (handle, backend, mut snapshot, scope, target) = fixture();
        let mut owner = Steerings::default();
        owner
            .submit(
                &handle,
                3,
                &snapshot,
                SteerIntent {
                    scope: scope.clone(),
                    target: target.clone(),
                    message: "Focus on auth tests".into(),
                    receipt_only: false,
                    probe_request_id: None,
                },
            )
            .unwrap();
        let request = owner.originals[0].request.clone();
        let views = owner.views(3, Some(&backend.service), &snapshot);
        assert_eq!(views[0].phase, ChildSteerPhase::Sending);

        let admitted = backend.try_next().unwrap();
        admitted
            .completion
            .complete(Ok(CommandResult::ChildSteeringDispatched {
                lease: scope.lease.clone(),
                request: request.clone(),
            }))
            .unwrap();
        assert!(owner.tick());
        let queued = owner.views(3, Some(&backend.service), &snapshot);
        assert_eq!(queued[0].phase, ChildSteerPhase::Queued);
        assert!(queued[0].can_probe_receipt);

        snapshot
            .conversation
            .subagent_observation
            .control_receipts
            .push_back(ObservationControlReceipt {
                kind: OBSERVATION_CONTROL_KIND.into(),
                version: 1,
                request_id: request.request_id.clone(),
                target: target.clone(),
                state: ControlDeliveryState::Delivered,
                reason: None,
            });
        snapshot.revision += 1;
        let map = HashMap::from([(snapshot.key.clone(), Arc::new(snapshot.clone()))]);
        assert!(owner.reconcile(3, Some(&backend.service), &map, &map));
        let delivered = owner.views(3, Some(&backend.service), &snapshot);
        assert_eq!(delivered[0].phase, ChildSteerPhase::Delivered);
        assert!(!delivered[0].can_probe_receipt);

        // Regression receipt cannot move Delivered back to Queued.
        snapshot
            .conversation
            .subagent_observation
            .control_receipts
            .push_back(ObservationControlReceipt {
                kind: OBSERVATION_CONTROL_KIND.into(),
                version: 1,
                request_id: request.request_id,
                target,
                state: ControlDeliveryState::Queued,
                reason: Some("late".into()),
            });
        snapshot.revision += 1;
        let map2 = HashMap::from([(snapshot.key.clone(), Arc::new(snapshot.clone()))]);
        assert!(!owner.reconcile(3, Some(&backend.service), &map2, &map2));
        assert_eq!(
            owner.views(3, Some(&backend.service), &snapshot)[0].phase,
            ChildSteerPhase::Delivered
        );
    }

    #[test]
    fn steer_handles_terminal_refusal_unknown_probe_and_validation_limits() {
        let (handle, backend, mut snapshot, scope, target) = fixture();
        let mut owner = Steerings::default();

        // Empty and oversized inputs are rejected.
        assert!(
            owner
                .submit(
                    &handle,
                    3,
                    &snapshot,
                    SteerIntent {
                        scope: scope.clone(),
                        target: target.clone(),
                        message: "   ".into(),
                        receipt_only: false,
                        probe_request_id: None,
                    },
                )
                .is_err()
        );
        assert!(
            owner
                .submit(
                    &handle,
                    3,
                    &snapshot,
                    SteerIntent {
                        scope: scope.clone(),
                        target: target.clone(),
                        message: "a".repeat(MAX_STEER_TEXT_BYTES + 1),
                        receipt_only: false,
                        probe_request_id: None,
                    },
                )
                .is_err()
        );

        // Terminal refusal marks Refused without probe.
        owner
            .submit(
                &handle,
                3,
                &snapshot,
                SteerIntent {
                    scope: scope.clone(),
                    target: target.clone(),
                    message: "one".into(),
                    receipt_only: false,
                    probe_request_id: None,
                },
            )
            .unwrap();
        backend
            .try_next()
            .unwrap()
            .completion
            .complete(Err(BackendError::new(ErrorCode::Rejected, "refused")))
            .unwrap();
        assert!(owner.tick());
        let refused = owner.views(3, Some(&backend.service), &snapshot);
        assert_eq!(refused[0].phase, ChildSteerPhase::Refused);
        assert!(!refused[0].can_probe_receipt);

        // Unknown outcome enables receipt-only probe even after node exits.
        owner
            .submit(
                &handle,
                3,
                &snapshot,
                SteerIntent {
                    scope: scope.clone(),
                    target: target.clone(),
                    message: "two".into(),
                    receipt_only: false,
                    probe_request_id: None,
                },
            )
            .unwrap();
        let probe_id = owner.originals.last().unwrap().request.request_id.clone();
        backend
            .try_next()
            .unwrap()
            .completion
            .complete(Err(BackendError::new(
                ErrorCode::DeadlineExceeded,
                "timeout",
            )))
            .unwrap();
        assert!(owner.tick());
        let unknown = owner.views(3, Some(&backend.service), &snapshot);
        assert_eq!(unknown[0].phase, ChildSteerPhase::Unknown);
        assert!(unknown[0].can_probe_receipt);

        // Receipt-only probe succeeds even when child node is removed.
        snapshot
            .conversation
            .subagent_observation
            .snapshot
            .as_mut()
            .unwrap()
            .roots
            .clear();
        owner
            .submit(
                &handle,
                3,
                &snapshot,
                SteerIntent {
                    scope,
                    target,
                    message: String::new(),
                    receipt_only: true,
                    probe_request_id: Some(probe_id),
                },
            )
            .unwrap();
        assert!(owner.originals.last().unwrap().request.receipt_only);
    }
}
