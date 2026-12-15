//! Backend-owned discovery and hidden inspection transport. Replies remain snapshots.
use std::time::{Duration, Instant};

use octarium_agent_protocol::{AgentResponse as RpcResponse, SessionIntent};
use octarium_api::{
    BackendError, CommandResult, ErrorCode,
    identity::RuntimeLease,
    requests::{RequestPhase, RetainedOutcome},
};
use octarium_domain::session::subagents::{
    SubagentInspectionRequest,
    observation::{
        ObservationNode, ObservationNodeKind, ObservationSteerRequest, ObservationTarget,
    },
};

use crate::backend::{LocalBackendWorker, queue::completion::CommandCompletion};
use crate::domain::SessionId;
use crate::sessions::service::InspectionAttemptError;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_domain::session::presentation::ClosePhase;

pub(in crate::backend) struct PendingInspection {
    lease: RuntimeLease,
    request: HiddenSubagentRequest,
    phase: InspectionPhase,
    observation_seen: bool,
    deadline: Instant,
    completion: CommandCompletion,
}

/// An unsent phase retains the original completion and deadline. It may retry
/// mutex contention only, never an adapter refusal or an already sent command.
enum InspectionPhase {
    DiscoveryUnsent,
    DiscoverySent(String),
    ActionUnsent,
    ObservationPending,
}

impl PendingInspection {
    fn receipt(&self) -> Option<&str> {
        match &self.phase {
            InspectionPhase::DiscoverySent(receipt) => Some(receipt),
            _ => None,
        }
    }
}

enum HiddenSubagentRequest {
    Rediscovery(String),
    Inspection(SubagentInspectionRequest),
    Steering(ObservationSteerRequest),
}
impl HiddenSubagentRequest {
    fn action(&self) -> octarium_agent_protocol::SubagentAction {
        match self {
            Self::Rediscovery(_) => octarium_agent_protocol::SubagentAction::Refresh,
            Self::Inspection(request) => {
                octarium_agent_protocol::SubagentAction::Inspect(request.clone())
            }
            Self::Steering(request) => {
                octarium_agent_protocol::SubagentAction::Steer(request.clone())
            }
        }
    }
    fn request_id(&self) -> &str {
        match self {
            Self::Rediscovery(request) => request,
            Self::Inspection(request) => request.request_id(),
            Self::Steering(request) => &request.request_id,
        }
    }
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn validate_child_inspection(
        &self,
        lease: &RuntimeLease,
        request: &SubagentInspectionRequest,
    ) -> Result<(), BackendError> {
        self.validate_inspection(lease, &HiddenSubagentRequest::Inspection(request.clone()))
    }
    pub(in crate::backend) fn cancel_inspection_discovery(
        &mut self,
        lease: RuntimeLease,
        request_id: &str,
    ) -> Result<CommandResult, BackendError> {
        self.inner
            .identity
            .service
            .validate_service(&lease.service)?;
        self.validate_session(&lease.session)?;
        let key = (lease.session.session.clone(), request_id.to_owned());
        if let Some(pending) = self.state.interaction.inspections.get(&key) {
            lease.validate_current(&pending.lease)?;
            if matches!(pending.request, HiddenSubagentRequest::Steering(_)) {
                return Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "view withdrawal cannot cancel child steering",
                ));
            }
            if pending.request.request_id() != request_id {
                return Err(BackendError::new(
                    ErrorCode::StaleRevision,
                    "inspection request changed",
                ));
            }
            let pending = self
                .state
                .interaction
                .inspections
                .remove(&key)
                .expect("captured discovery");
            if let Some(receipt) = pending.receipt() {
                self.state
                    .services
                    .runtime
                    .forget_inspection_discovery(&lease.session.session, receipt);
            }
            self.finish_inspection(
                pending.completion,
                Err(BackendError::new(
                    ErrorCode::Cancelled,
                    "inspection presentation withdrew discovery",
                )),
            );
        } else if !self.has_child_reader(&lease, request_id)
            && self
                .state
                .interaction
                .inspections
                .iter()
                .any(|((id, _), pending)| {
                    id == &lease.session.session
                        && matches!(pending.request, HiddenSubagentRequest::Inspection(_))
                })
        {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "inspection request changed",
            ));
        }
        self.withdraw_child_reader(&lease, request_id);
        Ok(CommandResult::Applied { revision: 0 })
    }

    fn validate_inspection(
        &self,
        lease: &RuntimeLease,
        request: &HiddenSubagentRequest,
    ) -> Result<(), BackendError> {
        self.validate_lease(lease)?;
        if self.state.services.runtime.retirement_started() {
            return Err(crate::backend::lifecycle::closed());
        }
        let resource = self
            .state
            .sessions
            .sessions
            .get(&lease.session.session)
            .ok_or_else(|| BackendError::new(ErrorCode::NotOpen, "inspection session absent"))?;
        if self.opening_workspace_prepared(&lease.session.workspace)
            || self
                .state
                .lifecycle
                .session_closes
                .values()
                .any(|p| p.session == lease.session)
            || !matches!(resource.close_phase(), ClosePhase::Open)
            || resource.workspace_switch_prepared()
        {
            return Err(BackendError::new(
                ErrorCode::Stopping,
                "inspection owner is prepared",
            ));
        }
        let native_owner = resource.native_session_id().map(|id| id.0.as_str());
        if let HiddenSubagentRequest::Steering(request) = request {
            fn find<'a>(
                nodes: &'a [ObservationNode],
                target: &ObservationTarget,
            ) -> Option<&'a ObservationNode> {
                nodes.iter().find_map(|node| {
                    if node.identity == target.identity {
                        Some(node)
                    } else {
                        find(&node.children, target)
                    }
                })
            }
            let observed = &resource.conversation().subagent_observation;
            let available = observed.connected && native_owner == Some(request.target.identity.owner_session_uuid.as_str())
                && observed.snapshot.as_ref().is_some_and(|snapshot| {
                    native_owner == Some(snapshot.owner_session_uuid.as_str()) && snapshot.epoch == request.target.epoch
                        && (request.receipt_only || find(&snapshot.roots, &request.target).is_some_and(|node| {
                            node.kind == ObservationNodeKind::Agent
                                && node.controls.as_ref().is_some_and(|controls| controls.steer)
                                && matches!(node.state, octarium_domain::session::subagents::SubagentState::Running | octarium_domain::session::subagents::SubagentState::Queued)
                                && node.freshness == Some(octarium_domain::session::subagents::observation::ObservationFreshness::Live)
                        }))
                });
            return if available {
                Ok(())
            } else {
                Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "exact child steering target is unavailable",
                ))
            };
        }
        let HiddenSubagentRequest::Inspection(request) = request else {
            return Ok(());
        };
        let SubagentInspectionRequest::Observation(request) = request;
        {
            fn contains(nodes: &[ObservationNode], target: &ObservationTarget) -> bool {
                nodes.iter().any(|node| {
                    node.identity == target.identity || contains(&node.children, target)
                })
            }
            let observed = &resource.conversation().subagent_observation;
            if observed.connected
                && native_owner == Some(request.target.identity.owner_session_uuid.as_str())
                && observed.snapshot.as_ref().is_some_and(|snapshot| {
                    native_owner == Some(snapshot.owner_session_uuid.as_str())
                        && snapshot.epoch == request.target.epoch
                        && contains(&snapshot.roots, &request.target)
                })
            {
                return Ok(());
            }
            Err(BackendError::new(
                ErrorCode::InvalidInput,
                "inspection target is unavailable",
            ))
        }
    }

    fn finish_inspection(
        &mut self,
        completion: CommandCompletion,
        result: Result<CommandResult, BackendError>,
    ) {
        let won = matches!(completion.complete(result.clone()), Ok(true));
        self.log_command_result(completion.id(), &result, "command", false, won);
        if won {
            self.state.retain(
                completion.id().clone(),
                RetainedOutcome::Command(result.map(Box::new)),
            );
        }
    }

    pub(in crate::backend) fn admit_inspection(
        &mut self,
        lease: RuntimeLease,
        request: SubagentInspectionRequest,
        completion: CommandCompletion,
    ) {
        self.admit_hidden_subagent(
            lease,
            HiddenSubagentRequest::Inspection(request),
            completion,
        );
    }

    pub(in crate::backend) fn admit_observation_refresh(
        &mut self,
        lease: RuntimeLease,
        completion: CommandCompletion,
    ) {
        self.admit_hidden_subagent(
            lease,
            HiddenSubagentRequest::Rediscovery(format!("rediscovery:{}", completion.id().sequence)),
            completion,
        );
    }

    pub(in crate::backend) fn admit_child_steering(
        &mut self,
        lease: RuntimeLease,
        request: ObservationSteerRequest,
        completion: CommandCompletion,
    ) {
        self.admit_hidden_subagent(lease, HiddenSubagentRequest::Steering(request), completion);
    }

    fn admit_hidden_subagent(
        &mut self,
        lease: RuntimeLease,
        request: HiddenSubagentRequest,
        completion: CommandCompletion,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let result = self.validate_inspection(&lease, &request).and_then(|()| {
            if self.state.interaction.inspections.len() >= 256 {
                return Err(BackendError::new(
                    ErrorCode::Backpressure,
                    "inspection discoveries are full",
                ));
            }
            if self.state.interaction.inspections.contains_key(&(
                lease.session.session.clone(),
                request.request_id().to_owned(),
            )) || self
                .state
                .interaction
                .inspections
                .keys()
                .filter(|(id, _)| id == &lease.session.session)
                .count()
                >= 4
            {
                return Err(BackendError::new(
                    ErrorCode::Busy,
                    "subagent request is duplicated or session discovery capacity is full",
                ));
            }
            Ok(())
        });
        match result {
            Ok(()) => {
                if let HiddenSubagentRequest::Inspection(reader) = &request
                    && let Err(error) = self.register_child_reader(&lease, reader)
                {
                    self.finish_inspection(completion, Err(error));
                    return;
                }
                self.state.interaction.inspections.insert(
                    (
                        lease.session.session.clone(),
                        request.request_id().to_owned(),
                    ),
                    PendingInspection {
                        lease,
                        request,
                        phase: InspectionPhase::DiscoveryUnsent,
                        observation_seen: false,
                        deadline,
                        completion,
                    },
                );
                self.advance_unsent_inspections();
            }
            Err(error) => {
                completion.mark_no_effect();
                self.finish_inspection(completion, Err(error));
            }
        }
    }

    /// Advance only unsent work. An adapter error is terminal even when its
    /// code is Busy; mutex contention retains the same request and deadline.
    fn advance_unsent_inspections(&mut self) {
        let keys: Vec<_> = self
            .state
            .interaction
            .inspections
            .iter()
            .filter(|(_, pending)| {
                matches!(
                    pending.phase,
                    InspectionPhase::DiscoveryUnsent | InspectionPhase::ActionUnsent
                )
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in keys {
            let mut pending = self
                .state
                .interaction
                .inspections
                .remove(&key)
                .expect("unsent inspection");
            let discovery = matches!(pending.phase, InspectionPhase::DiscoveryUnsent);
            let attempted = (|| {
                self.validate_inspection(&pending.lease, &pending.request)?;
                if Instant::now() >= pending.deadline {
                    return Err(BackendError::new(
                        ErrorCode::DeadlineExceeded,
                        "subagent observation request expired",
                    )
                    .into());
                }
                if discovery {
                    self.state.services.runtime.try_validate_subagent_action(
                        &pending.lease.session.session,
                        &pending.request.action(),
                    )?;
                }
                let command = if discovery {
                    crate::sessions::service::InspectionTransport::DiscoverSubagents
                } else {
                    pending.request.action().into()
                };
                self.state.services.runtime.try_send_inspection_command(
                    &pending.lease,
                    command,
                    pending.deadline,
                )
            })();
            match attempted {
                Err(InspectionAttemptError::MutexWouldBlock) => {
                    self.state.interaction.inspections.insert(key, pending);
                }
                Err(InspectionAttemptError::Refused(error)) => {
                    if discovery {
                        pending.completion.mark_no_effect();
                    }
                    self.withdraw_child_reader(&pending.lease, pending.request.request_id());
                    self.finish_inspection(pending.completion, Err(error));
                }
                Ok(receipt) if discovery => {
                    pending.phase = InspectionPhase::DiscoverySent(receipt);
                    self.state.interaction.inspections.insert(key, pending);
                }
                Ok(_) if matches!(pending.request, HiddenSubagentRequest::Rediscovery(_)) => {
                    pending.phase = InspectionPhase::ObservationPending;
                    let session = pending.lease.session.session.clone();
                    let generation = pending.lease.generation;
                    self.state.interaction.inspections.insert(key, pending);
                    self.settle_observation_refreshes(&session, generation);
                }
                Ok(_) => {
                    let result = match &pending.request {
                        HiddenSubagentRequest::Inspection(
                            SubagentInspectionRequest::Observation(request),
                        ) => CommandResult::ObservationInspectionDispatched {
                            lease: pending.lease.clone(),
                            request: request.clone(),
                        },
                        HiddenSubagentRequest::Steering(request) => {
                            CommandResult::ChildSteeringDispatched {
                                lease: pending.lease.clone(),
                                request: request.clone(),
                            }
                        }
                        HiddenSubagentRequest::Rediscovery(_) => unreachable!("handled refresh"),
                    };
                    self.finish_inspection(pending.completion, Ok(result));
                }
            }
        }
    }

    pub(in crate::backend) fn complete_inspection_discovery(
        &mut self,
        id: &SessionId,
        generation: u64,
        receipt: &str,
        response: &RpcResponse,
    ) {
        let Some(key) = self
            .state
            .interaction
            .inspections
            .iter()
            .find_map(|(key, pending)| {
                (&key.0 == id
                    && pending.receipt() == Some(receipt)
                    && pending.lease.generation == generation)
                    .then(|| key.clone())
            })
        else {
            return;
        };
        let mut pending = self
            .state
            .interaction
            .inspections
            .remove(&key)
            .expect("matched discovery");
        let reader_lease = pending.lease.clone();
        let reader_id = pending.request.request_id().to_owned();
        let result = self
            .validate_inspection(&pending.lease, &pending.request)
            .and_then(|()| {
                if Instant::now() >= pending.deadline {
                    return Err(BackendError::new(ErrorCode::DeadlineExceeded, "inspection discovery expired"));
                }
                if !response.success || response.command.as_deref() != Some("get_commands")
                    || !matches!(&response.payload, octarium_agent_protocol::ResponsePayload::Commands(Ok(inventory)) if inventory.subagents.supports(&pending.request.action()))
                {
                    return Err(BackendError::new(ErrorCode::Unsupported, "inspection extension command unavailable"));
                }
                Ok(())
            });
        match result {
            Ok(()) => {
                pending.phase = InspectionPhase::ActionUnsent;
                self.state.interaction.inspections.insert(key, pending);
                self.advance_unsent_inspections();
            }
            Err(error) => {
                self.withdraw_child_reader(&reader_lease, &reader_id);
                self.finish_inspection(pending.completion, Err(error));
            }
        }
    }

    /// Only post-admission evidence that survived the authoritative reducer can
    /// settle recovery. Equal revisions and rotated capture identities are valid;
    /// an old cache, a hint or a rejected snapshot cannot settle a request.
    pub(in crate::backend) fn observe_refresh_snapshot(
        &mut self,
        id: &SessionId,
        generation: u64,
        event: &octarium_domain::session::event::SessionEvent,
    ) {
        use octarium_domain::session::subagents::{SubagentEvent, observation::ObservationEvent};
        let octarium_domain::session::event::SessionEvent::Subagents(SubagentEvent::Observation(
            ObservationEvent::Snapshot(snapshot),
        )) = event
        else {
            return;
        };
        let observed = self.state.sessions.get(id).is_some_and(|resource| {
            let retained = &resource.conversation().subagent_observation;
            retained.connected
                && snapshot.as_deref().is_some_and(|snapshot| {
                    retained.snapshot.as_ref() == Some(snapshot)
                        && resource.native_session_id().map(|id| id.0.as_str())
                            == Some(snapshot.owner_session_uuid.as_str())
                })
        });
        // A rejected frame must not erase previously adopted evidence. An
        // explicit retraction does: dispatch alone cannot recover a disconnect.
        if observed || snapshot.is_none() {
            for pending in self
                .state
                .interaction
                .inspections
                .values_mut()
                .filter(|pending| {
                    &pending.lease.session.session == id
                        && pending.lease.generation == generation
                        && matches!(pending.request, HiddenSubagentRequest::Rediscovery(_))
                })
            {
                pending.observation_seen = observed;
            }
        }
        self.settle_observation_refreshes(id, generation);
    }

    fn settle_observation_refreshes(&mut self, id: &SessionId, generation: u64) {
        let ready: Vec<_> = self
            .state
            .interaction
            .inspections
            .iter()
            .filter_map(|(key, pending)| {
                (&pending.lease.session.session == id
                    && pending.lease.generation == generation
                    && matches!(pending.phase, InspectionPhase::ObservationPending)
                    && pending.observation_seen)
                    .then_some(key.clone())
            })
            .collect();
        for key in ready {
            let pending = self
                .state
                .interaction
                .inspections
                .remove(&key)
                .expect("observed refresh");
            let result = self
                .validate_inspection(&pending.lease, &pending.request)
                .and_then(|()| {
                    if Instant::now() >= pending.deadline {
                        Err(BackendError::new(
                            ErrorCode::DeadlineExceeded,
                            "observation refresh expired",
                        ))
                    } else {
                        Ok(CommandResult::Applied { revision: 0 })
                    }
                });
            self.finish_inspection(pending.completion, result);
        }
    }

    pub(in crate::backend) fn retire_inspections(&mut self) {
        for (_, pending) in std::mem::take(&mut self.state.interaction.inspections) {
            if let Some(receipt) = pending.receipt() {
                self.state
                    .services
                    .runtime
                    .forget_inspection_discovery(&pending.lease.session.session, receipt);
            }
            self.withdraw_child_reader(&pending.lease, pending.request.request_id());
            self.finish_inspection(pending.completion, Err(crate::backend::lifecycle::closed()));
        }
    }

    pub(in crate::backend) fn expire_inspections(&mut self, now: Instant) {
        let expired: Vec<_> = self
            .state
            .interaction
            .inspections
            .iter()
            .filter_map(|(id, pending)| {
                (now >= pending.deadline
                    || self
                        .validate_inspection(&pending.lease, &pending.request)
                        .is_err())
                .then_some(id.clone())
            })
            .collect();
        for id in expired {
            let pending = self
                .state
                .interaction
                .inspections
                .remove(&id)
                .expect("retained discovery");
            if let Some(receipt) = pending.receipt() {
                self.state
                    .services
                    .runtime
                    .forget_inspection_discovery(&id.0, receipt);
            }
            self.withdraw_child_reader(&pending.lease, pending.request.request_id());
            let error = self
                .validate_inspection(&pending.lease, &pending.request)
                .err()
                .unwrap_or_else(|| {
                    BackendError::new(
                        ErrorCode::DeadlineExceeded,
                        "subagent observation request expired",
                    )
                });
            self.finish_inspection(pending.completion, Err(error));
        }
        self.advance_unsent_inspections();
    }

    pub(in crate::backend) fn pending_inspection_outcome(
        &self,
        request: &octarium_api::RequestId,
    ) -> Option<RetainedOutcome> {
        self.state
            .interaction
            .inspections
            .values()
            .any(|pending| pending.completion.id() == request)
            .then_some(RetainedOutcome::Pending(RequestPhase::Executing))
    }
}

/// Original discovery completion remains bound to the exact open owner and generation.
pub(in crate::backend) struct PendingCommandDiscovery {
    inventory_version: u64,
    lease: RuntimeLease,
    owner: crate::sessions::resource::RetainedOwner,
    receipt: Option<String>,
    deadline: Instant,
    completion: DiscoveryCompletion,
}

enum DiscoveryCompletion {
    Query {
        catalog: bool,
        completion: crate::backend::QueryCompletion,
    },
    Command(CommandCompletion),
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn admit_command_discovery(
        &mut self,
        key: octarium_api::SessionKey,
        catalog: bool,
        completion: crate::backend::QueryCompletion,
    ) {
        let lease = self.validate_session(&key).and_then(|()| {
            self.state
                .services
                .runtime
                .lease(&key.session)
                .ok_or_else(|| {
                    BackendError::new(
                        ErrorCode::NotRunning,
                        "Start the session before discovering agent commands",
                    )
                })
        });
        match lease {
            Ok(lease) => self.admit_discovery(
                lease,
                Instant::now() + Duration::from_secs(10),
                DiscoveryCompletion::Query {
                    catalog,
                    completion,
                },
            ),
            Err(error) => {
                let _ = completion.complete(Err(error));
            }
        }
    }

    pub(in crate::backend) fn admit_attached_command_discovery(
        &mut self,
        lease: RuntimeLease,
        deadline: Instant,
        completion: CommandCompletion,
    ) {
        self.admit_discovery(lease, deadline, DiscoveryCompletion::Command(completion));
    }

    fn admit_discovery(
        &mut self,
        lease: RuntimeLease,
        deadline: Instant,
        completion: DiscoveryCompletion,
    ) {
        let admitted = (|| {
            if Instant::now() >= deadline {
                return Err(BackendError::new(
                    ErrorCode::DeadlineExceeded,
                    "command discovery deadline exceeded",
                ));
            }
            if self.state.interaction.command_discoveries.len() >= 64 {
                return Err(BackendError::new(
                    ErrorCode::Backpressure,
                    "command discoveries are full",
                ));
            }
            self.validate_command_discovery(&lease)?;
            let resource = self
                .state
                .sessions
                .sessions
                .get(&lease.session.session)
                .expect("validated discovery session");
            let inventory_version = resource.command_inventory_version();
            let owner = resource.retained_owner();
            let receipt = match self.state.services.runtime.try_send_inspection_command(
                &lease,
                SessionIntent::DiscoverCommands,
                deadline,
            ) {
                Ok(receipt) => Some(receipt),
                Err(InspectionAttemptError::MutexWouldBlock) => None,
                Err(InspectionAttemptError::Refused(error)) => return Err(error),
            };
            Ok((receipt, inventory_version, owner))
        })();
        match admitted {
            Ok((receipt, inventory_version, owner)) => self
                .state
                .interaction
                .command_discoveries
                .push(PendingCommandDiscovery {
                    inventory_version,
                    lease,
                    owner,
                    receipt,
                    deadline,
                    completion,
                }),
            Err(error) => {
                self.finish_discovery_completion(completion, lease, Err(error));
            }
        }
    }

    pub(in crate::backend) fn validate_command_discovery(
        &self,
        lease: &RuntimeLease,
    ) -> Result<(), BackendError> {
        self.validate_lease(lease)?;
        let resource = self
            .state
            .sessions
            .sessions
            .get(&lease.session.session)
            .ok_or_else(|| {
                BackendError::new(ErrorCode::NotOpen, "command discovery session absent")
            })?;
        if self.opening_workspace_prepared(&lease.session.workspace)
            || self
                .state
                .lifecycle
                .session_closes
                .values()
                .any(|p| p.session == lease.session)
            || !matches!(resource.close_phase(), ClosePhase::Open)
            || resource.workspace_switch_prepared()
        {
            return Err(BackendError::new(
                ErrorCode::Stopping,
                "command discovery owner is prepared",
            ));
        }
        Ok(())
    }

    /// Composer discovery must keep its host receipt until the matching reply.
    /// Other inspection callers retain their existing response policy.
    pub(in crate::backend) fn command_discovery_response_matches(
        &self,
        id: &SessionId,
        generation: u64,
        receipt: &str,
        command: Option<&str>,
    ) -> bool {
        !self
            .state
            .interaction
            .command_discoveries
            .iter()
            .any(|pending| {
                &pending.lease.session.session == id
                    && pending.lease.generation == generation
                    && pending.receipt.as_deref() == Some(receipt)
            })
            || command == Some("get_commands")
    }

    pub(in crate::backend) fn complete_command_discovery(
        &mut self,
        id: &SessionId,
        generation: u64,
        receipt: &str,
        response: &RpcResponse,
    ) {
        if response.command.as_deref() != Some("get_commands") {
            return;
        }
        let Some(ix) = self
            .state
            .interaction
            .command_discoveries
            .iter()
            .position(|p| {
                &p.lease.session.session == id
                    && p.lease.generation == generation
                    && p.receipt.as_deref() == Some(receipt)
            })
        else {
            return;
        };
        let pending = self.state.interaction.command_discoveries.remove(ix);
        // A successful catalog is also this session's prompt-template inventory;
        // only those commands persist a user message that can carry a label.
        let inventory = match &response.payload {
            octarium_agent_protocol::ResponsePayload::Commands(Ok(inventory)) => Some(inventory),
            _ => None,
        };
        let mut inventory_changed = false;
        let result = self.validate_pending_discovery(&pending).and_then(|()| {
            if Instant::now() >= pending.deadline {
                return Err(BackendError::new(
                    ErrorCode::DeadlineExceeded,
                    "command discovery timed out",
                ));
            }
            if !response.success {
                return Err(BackendError::new(
                    ErrorCode::Unsupported,
                    response
                        .error
                        .clone()
                        .unwrap_or_else(|| "command discovery failed".into()),
                ));
            }
            let inventory = inventory.ok_or_else(|| {
                BackendError::new(ErrorCode::InvalidInput, "invalid agent command inventory")
            })?;
            let inventory = inventory
                .clone()
                .normalized()
                .map_err(|error| BackendError::new(ErrorCode::InvalidInput, error))?;
            let resource = self
                .state
                .sessions
                .sessions
                .get_mut(&pending.lease.session.session)
                .expect("validated discovery session");
            if resource.command_inventory_version() != pending.inventory_version
                && resource.command_inventory() != Some(&inventory)
            {
                return Err(BackendError::new(
                    ErrorCode::StaleRevision,
                    "command inventory changed during discovery; retry the read",
                ));
            }
            let previous_version = resource.command_inventory_version();
            if !resource.adopt_command_inventory(inventory, false) {
                return Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "stale or invalid agent command inventory",
                ));
            }
            inventory_changed = resource.command_inventory_version() != previous_version;
            let commands = resource
                .command_inventory()
                .expect("adopted inventory")
                .commands
                .clone();
            Ok(commands
                .into_iter()
                .map(|command| octarium_api::queries::SessionCommand {
                    name: command.name,
                    description: command.description,
                    input_hint: command.input_hint,
                    source: command.source,
                })
                .collect())
        });
        // Discovery is a read: an unchanged inventory must not retransmit the
        // entire session (including history) for every composer refresh.
        if inventory_changed {
            let _ = self.publish_session(&pending.lease.session.session);
        }
        self.finish_discovery_completion(pending.completion, pending.lease, result);
    }

    pub(in crate::backend) fn expire_command_discoveries(&mut self) {
        self.advance_command_discoveries(Instant::now());
    }

    pub(in crate::backend) fn advance_command_discoveries(&mut self, now: Instant) {
        let pending = std::mem::take(&mut self.state.interaction.command_discoveries);
        for mut p in pending {
            let result = self.validate_pending_discovery(&p).and_then(|()| {
                if now >= p.deadline {
                    return Err(BackendError::new(
                        ErrorCode::DeadlineExceeded,
                        "command discovery expired; retry",
                    ));
                }
                if p.receipt.is_none() {
                    match self.state.services.runtime.try_send_inspection_command(
                        &p.lease,
                        SessionIntent::DiscoverCommands,
                        p.deadline,
                    ) {
                        Ok(receipt) => p.receipt = Some(receipt),
                        Err(InspectionAttemptError::MutexWouldBlock) => {}
                        Err(InspectionAttemptError::Refused(error)) => return Err(error),
                    }
                }
                Ok(())
            });
            if let Err(error) = result {
                if let Some(receipt) = &p.receipt {
                    self.state
                        .services
                        .runtime
                        .forget_inspection_discovery(&p.lease.session.session, receipt);
                }
                self.finish_discovery_completion(p.completion, p.lease, Err(error));
            } else {
                self.state.interaction.command_discoveries.push(p);
            }
        }
    }

    fn validate_pending_discovery(
        &self,
        pending: &PendingCommandDiscovery,
    ) -> Result<(), BackendError> {
        self.validate_command_discovery(&pending.lease)?;
        if !pending.owner.same_owner(
            &self.state.sessions.sessions[&pending.lease.session.session].retained_owner(),
        ) {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "command discovery open owner changed",
            ));
        }
        Ok(())
    }

    fn finish_discovery_completion(
        &mut self,
        completion: DiscoveryCompletion,
        lease: RuntimeLease,
        result: Result<Vec<octarium_api::queries::SessionCommand>, BackendError>,
    ) {
        match completion {
            DiscoveryCompletion::Query {
                catalog,
                completion,
            } => {
                let _ = completion.complete(result.map(|commands| {
                    if catalog {
                        octarium_api::QueryResult::SessionCommandCatalog(commands)
                    } else {
                        octarium_api::QueryResult::SessionCommands(
                            commands.into_iter().map(|command| command.name).collect(),
                        )
                    }
                }));
            }
            DiscoveryCompletion::Command(completion) => {
                self.finish_runtime_intent_observer(
                    completion,
                    result.map(|commands| CommandResult::SessionCommandsDiscovered {
                        lease,
                        commands,
                    }),
                );
            }
        }
    }

    pub(in crate::backend) fn pending_command_discovery_outcome(
        &self,
        request: &octarium_api::RequestId,
    ) -> Option<RetainedOutcome> {
        self.state.interaction.command_discoveries.iter().any(|pending| {
            matches!(&pending.completion, DiscoveryCompletion::Command(completion) if completion.id() == request)
        }).then_some(RetainedOutcome::Pending(RequestPhase::Executing))
    }

    pub(in crate::backend) fn retire_command_discoveries(&mut self) {
        for pending in std::mem::take(&mut self.state.interaction.command_discoveries) {
            if let Some(receipt) = &pending.receipt {
                self.state
                    .services
                    .runtime
                    .forget_inspection_discovery(&pending.lease.session.session, receipt);
            }
            self.finish_discovery_completion(
                pending.completion,
                pending.lease,
                Err(crate::backend::lifecycle::closed()),
            );
        }
    }
}
