//! Runtime host multiplexer for the agents that own sessions in a directory.
//!
//! Each agent key gets one lazily built host. The multiplexer forwards lifecycle,
//! commands and custody/subagent events, and records the native identity reported
//! by `start` so a reader can fence on it.
use std::{collections::HashMap, time::Duration};

use morino_agent_protocol::{
    AccountedPoll, AccountedPollBatch, AgentCommandError, AgentEnvelope, AgentKey,
    AgentLaunchRequest, AgentRuntimeHost, AgentStartError, AgentStartResult, AgentStatus,
    AgentStopOutcome, AgentWake, BoundedPoll, BoundedPollBatch, Capability, ExtensionReply,
    PreparedStart, QueueCustody, QueueDispatchGate, QueueDispatchHold, QueueDispatchPolicy,
    Receipt, SessionIntent, SubagentAction, SubagentObserver,
};
use morino_domain::{
    SessionId,
    session::{
        permission::PermissionConsumer,
        subagents::{SubagentInspectionRequest, observation::ObservationSteerRequest},
    },
};
use morino_logging::{LogContext, Logger};

use super::AgentDirectory;

mod retirement;
use retirement::{FailedStart, MAX_FAILED_STARTS};

impl AgentDirectory {
    pub fn host(&self) -> Box<dyn AgentRuntimeHost> {
        Box::new(DirectoryHost {
            directory: self.clone(),
            hosts: HashMap::new(),
            permission_consumer: Default::default(),
            wake: None,
            logger: None,
            identities: HashMap::new(),
            bounded_keys: Vec::new(),
            bounded_multiplier: 1,
            bounded_cursor: 0,
            accounted_children: Vec::new(),
            accounted_multiplier: 1,
            accounted_cursor: 0,
            failed_starts: HashMap::new(),
        })
    }
}

struct DirectoryHost {
    directory: AgentDirectory,
    hosts: HashMap<AgentKey, Box<dyn AgentRuntimeHost>>,
    permission_consumer: PermissionConsumer,
    wake: Option<AgentWake>,
    logger: Option<Logger>,
    identities: HashMap<SessionId, LogContext>,
    bounded_keys: Vec<AgentKey>,
    bounded_multiplier: usize,
    bounded_cursor: usize,
    accounted_children: Vec<(AgentKey, usize)>,
    accounted_multiplier: usize,
    accounted_cursor: usize,
    failed_starts: HashMap<SessionId, FailedStart>,
}
impl DirectoryHost {
    fn selected(
        &mut self,
        id: &SessionId,
    ) -> Result<&mut Box<dyn AgentRuntimeHost>, AgentCommandError> {
        if self.failed_starts.contains_key(id) {
            return Err(AgentCommandError::NotRunning {
                session_id: id.clone(),
            });
        }
        let key = self
            .directory
            .key(id)
            .map_err(|e| AgentCommandError::Rejected {
                code: None,
                message: e.to_string(),
            })?;
        self.hosts
            .get_mut(&key)
            .ok_or_else(|| AgentCommandError::NotRunning {
                session_id: id.clone(),
            })
    }

    fn start_common(
        &mut self,
        mut request: AgentLaunchRequest,
        prepared: Option<PreparedStart>,
    ) -> Result<AgentStartResult, AgentStartError> {
        self.reap_failed_starts();
        if let Some(failed) = self.failed_starts.get(&request.session) {
            return Err(AgentStartError::Stopping {
                session_id: request.session.clone(),
                generation: failed.generation,
            });
        }
        if self.failed_starts.len() >= MAX_FAILED_STARTS {
            return Err(AgentStartError::InvalidResume {
                detail: "failed startup custody is full".into(),
            });
        }
        let selected = self
            .directory
            .candidate_key(&request.session, None)
            .map_err(|e| AgentStartError::InvalidResume {
                detail: e.to_string(),
            })?;
        if request.fresh_membership_epoch.is_some()
            && (request.resume.is_some()
                || selected.as_str() != "pi"
                || self.directory.scope.is_none()
                || self.hosts.get(&selected).is_some_and(|host| {
                    !matches!(host.status(&request.session), AgentStatus::NotRunning)
                }))
        {
            return Err(AgentStartError::InvalidResume {
                detail: "fresh launch cannot resume or join an existing runtime".into(),
            });
        }
        let (key, revision) = if let Some((registry, scope)) = &self.directory.scope {
            let binding = if let Some(epoch) = request.fresh_membership_epoch {
                registry.bind_fresh_session_launch(
                    &scope.workspace,
                    &request.session,
                    selected.as_str(),
                    epoch,
                )
            } else {
                registry.bind_session_launch(
                    &scope.workspace,
                    request.session.clone(),
                    Some(selected.as_str()),
                    self.directory.default_agent.as_str(),
                )
            };
            let (agent, revision) = binding.map_err(|e| AgentStartError::InvalidResume {
                detail: e.to_string(),
            })?;
            (AgentKey::new(agent), Some(revision))
        } else {
            (
                self.directory.bind(&request.session).map_err(|e| {
                    AgentStartError::InvalidResume {
                        detail: e.to_string(),
                    }
                })?,
                None,
            )
        };
        if !self.hosts.contains_key(&key) {
            let registration = self.directory.registry.registration(&key).map_err(|e| {
                AgentStartError::Unavailable {
                    reason: format!("{e:?}"),
                    hint: None,
                }
            })?;
            let mut host = registration.factory.host();
            host.set_permission_consumer(self.permission_consumer.clone());
            host.set_logger(self.logger.clone());
            host.set_event_ready_wake(self.wake.clone());
            self.hosts.insert(key.clone(), host);
        }
        if request.storage_root.is_none() {
            request.storage_root = Some(
                self.directory
                    .session_root(&request.session, &request.workspace)
                    .map_err(|e| AgentStartError::InvalidResume {
                        detail: e.to_string(),
                    })?,
            );
        }
        if let Some(native) = self.directory.native_identity(&request.session) {
            if request.fresh_membership_epoch.is_some() {
                return Err(AgentStartError::InvalidResume {
                    detail: "fresh launch acquired a native binding before start".into(),
                });
            }
            self.directory
                .catalog(&request.session)
                .and_then(|catalog| catalog.validate_identity(&native))
                .map_err(|e| AgentStartError::InvalidResume {
                    detail: e.to_string(),
                })?;
            if request
                .resume
                .as_ref()
                .is_some_and(|locator| locator != &native.locator)
            {
                return Err(AgentStartError::InvalidResume {
                    detail: "Native locator conflicts with session binding".into(),
                });
            }
            request.resume = Some(native.locator);
        }
        let id = request.session.clone();
        let host = self.hosts.get_mut(&key).unwrap();
        if let Some(identity) = self.identities.remove(&request.session) {
            host.bind_session_identity(&request.session, identity);
        }
        let fresh = request.fresh_membership_epoch.is_some();
        let started = match prepared {
            Some(prepared) => {
                if prepared.key() != &key {
                    return Err(AgentStartError::InvalidResume {
                        detail: "Prepared start belongs to another agent".into(),
                    });
                }
                host.install_start(request, prepared)?
            }
            None => host.start(request)?,
        };
        let custody = host
            .queue_custody()
            .is_some_and(|port| port.reserve(&id, started.generation));
        let confirmed = if fresh {
            self.directory.confirm_fresh_native(
                &id,
                &key,
                started.native.clone(),
                revision.expect("fresh scoped launch"),
            )
        } else {
            self.directory
                .confirm_native(&id, &key, started.native.clone(), revision)
        };
        if let Err(error) = confirmed {
            self.retire_failed_start(id, key, started.generation, custody);
            return Err(AgentStartError::InvalidResume {
                detail: error.to_string(),
            });
        }
        if custody && let Some(port) = host.queue_custody() {
            port.release(&id, started.generation);
        }
        Ok(started)
    }
}
impl AgentRuntimeHost for DirectoryHost {
    fn has_pending_cleanup(&self) -> bool {
        !self.failed_starts.is_empty() || self.hosts.values().any(|host| host.has_pending_cleanup())
    }
    fn has_pending_exit(&self, id: &SessionId, generation: u64) -> bool {
        self.failed_starts
            .get(id)
            .is_some_and(|failed| failed.generation == generation)
            || self
                .hosts
                .values()
                .any(|host| host.has_pending_exit(id, generation))
    }
    fn set_permission_consumer(&mut self, consumer: PermissionConsumer) {
        self.permission_consumer = consumer.clone();
        for host in self.hosts.values_mut() {
            host.set_permission_consumer(consumer.clone());
        }
    }
    fn set_logger(&mut self, logger: Option<Logger>) {
        self.logger = logger.clone();
        for host in self.hosts.values_mut() {
            host.set_logger(logger.clone());
        }
    }
    fn bind_session_identity(&mut self, id: &SessionId, identity: LogContext) {
        self.identities.insert(id.clone(), identity);
    }
    fn set_event_ready_wake(&mut self, wake: Option<AgentWake>) {
        self.wake = wake.clone();
        for host in self.hosts.values_mut() {
            host.set_event_ready_wake(wake.clone());
        }
    }
    fn status(&self, id: &SessionId) -> AgentStatus {
        if let Some(failed) = self.failed_starts.get(id) {
            return AgentStatus::Stopping {
                generation: failed.generation,
            };
        }
        self.directory
            .key(id)
            .ok()
            .and_then(|key| self.hosts.get(&key))
            .map_or(AgentStatus::NotRunning, |host| host.status(id))
    }
    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        self.start_common(request, None)
    }

    fn install_start(
        &mut self,
        request: AgentLaunchRequest,
        prepared: PreparedStart,
    ) -> Result<AgentStartResult, AgentStartError> {
        self.start_common(request, Some(prepared))
    }

    fn send(
        &mut self,
        id: &SessionId,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        self.selected(id)?.send(id, intent)
    }
    fn extension_response_typed(
        &mut self,
        id: &SessionId,
        reply: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        self.selected(id)?.extension_response_typed(id, reply)
    }
    fn stop(&mut self, id: &SessionId, timeout: Duration) -> AgentStopOutcome {
        if let Some(failed) = self.failed_starts.get(id) {
            return self.hosts.get_mut(&failed.agent).map_or_else(
                || AgentStopOutcome::TimedOut {
                    session_id: id.clone(),
                    generation: failed.generation,
                },
                |host| host.stop(id, timeout),
            );
        }
        match self.selected(id) {
            Ok(host) => host.stop(id, timeout),
            Err(_) => AgentStopOutcome::NotRunning {
                session_id: id.clone(),
            },
        }
    }
    fn take_history_response(
        &mut self,
        session: &SessionId,
        generation: u64,
        request: &str,
    ) -> Option<AgentEnvelope> {
        self.selected(session)
            .ok()?
            .take_history_response(session, generation, request)
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        let events = self
            .hosts
            .values_mut()
            .flat_map(|host| host.poll())
            .collect();
        self.reap_failed_starts();
        events
    }
    fn bounded_poll(&mut self) -> Option<&mut dyn BoundedPoll> {
        let mut keys: Vec<AgentKey> = self.hosts.keys().cloned().collect();
        keys.sort_by(|left, right| left.as_str().cmp(right.as_str()));
        let mut multiplier = 1usize;
        for host in self.hosts.values_mut() {
            let child = host.bounded_poll()?;
            let declared = child.max_envelopes_per_record();
            if declared == 0 {
                return None;
            }
            multiplier = multiplier.max(declared);
        }
        self.bounded_keys = keys;
        self.bounded_multiplier = multiplier;
        Some(self)
    }
    fn accounted_poll(&mut self) -> Option<&mut dyn AccountedPoll> {
        let mut children = Vec::with_capacity(self.hosts.len());
        let mut multiplier = 1usize;
        for (key, host) in self.hosts.iter_mut() {
            let declared = host.accounted_poll()?.max_envelopes_per_record();
            if declared == 0 {
                return None;
            }
            multiplier = multiplier.max(declared);
            children.push((key.clone(), declared));
        }
        children.sort_by(|left, right| left.0.as_str().cmp(right.0.as_str()));
        self.accounted_children = children;
        self.accounted_multiplier = multiplier;
        Some(self)
    }
    fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
        Some(self)
    }
    fn subagents(&mut self) -> Option<&mut dyn SubagentObserver> {
        Some(self)
    }
}
impl BoundedPoll for DirectoryHost {
    fn max_envelopes_per_record(&self) -> usize {
        self.bounded_multiplier
    }
    fn poll(&mut self, max_records: usize) -> Vec<AgentEnvelope> {
        self.poll_with_status(max_records).envelopes
    }
    fn poll_with_status(&mut self, max_records: usize) -> BoundedPollBatch {
        if max_records == 0 {
            return BoundedPollBatch::default();
        }
        if self.bounded_keys.is_empty() {
            return BoundedPollBatch {
                envelopes: Vec::new(),
                drained: true,
            };
        }
        let count = self.bounded_keys.len();
        let start = self.bounded_cursor % count;
        let quota = max_records / count;
        let extra = max_records % count;
        let mut envelopes = Vec::new();
        let mut drained = true;
        for offset in 0..count {
            let child_quota = quota + usize::from(offset < extra);
            if child_quota == 0 {
                // A child this call did not query cannot support exhaustion.
                drained = false;
                continue;
            }
            let key = &self.bounded_keys[(start + offset) % count];
            let host = self
                .hosts
                .get_mut(key)
                .expect("bounded child host exists for the exclusive borrow");
            let port = host
                .bounded_poll()
                .expect("bounded availability is stable across the exclusive borrow");
            let batch = port.poll_with_status(child_quota);
            envelopes.extend(batch.envelopes);
            drained &= batch.drained;
        }
        // Even splits rotate one child per call; uneven splits start after the
        // children that received the extra record, so small quotas reach all.
        self.bounded_cursor = (start + if extra == 0 { 1 } else { extra }) % count;
        self.reap_failed_starts();
        BoundedPollBatch { envelopes, drained }
    }
}
impl AccountedPoll for DirectoryHost {
    fn max_envelopes_per_record(&self) -> usize {
        self.accounted_multiplier
    }

    fn poll_accounted(
        &mut self,
        max_records: usize,
        max_source_bytes: usize,
    ) -> AccountedPollBatch {
        if max_records == 0 || max_source_bytes == 0 {
            return AccountedPollBatch::default();
        }
        let count = self.accounted_children.len();
        if count == 0 {
            return AccountedPollBatch {
                drained: true,
                ..AccountedPollBatch::default()
            };
        }
        let start = self.accounted_cursor % count;
        let quota = max_records / count;
        let extra = max_records % count;
        let mut envelopes = Vec::new();
        let mut examined_records = 0usize;
        let mut examined_source_bytes = 0usize;
        let mut drained = true;
        let mut contract_violation = false;
        let mut refused_head_source_bytes = None;
        for offset in 0..count {
            let child_quota = quota + usize::from(offset < extra);
            let remaining_bytes = max_source_bytes.saturating_sub(examined_source_bytes);
            if child_quota == 0 || remaining_bytes == 0 {
                // A child this call did not query cannot support exhaustion.
                drained = false;
                continue;
            }
            let (key, child_multiplier) = &self.accounted_children[(start + offset) % count];
            let host = self
                .hosts
                .get_mut(key)
                .expect("accounted child host exists for the exclusive borrow");
            let port = host
                .accounted_poll()
                .expect("accounted availability is stable across the exclusive borrow");
            let batch = port.poll_accounted(child_quota, remaining_bytes);
            let valid = batch.respects_limits(child_quota, remaining_bytes, *child_multiplier);
            envelopes.extend(batch.envelopes);
            // The previously accepted prefix is valid, so a real overflow here
            // already implies this child's own limit check fails below.
            examined_records = examined_records.saturating_add(batch.examined_records);
            examined_source_bytes =
                examined_source_bytes.saturating_add(batch.examined_source_bytes);
            if !valid {
                contract_violation = true;
                drained = false;
                break;
            }
            drained &= batch.drained;
            if let Some(charge) = batch.refused_head_source_bytes {
                refused_head_source_bytes = Some(
                    refused_head_source_bytes.map_or(charge, |maximum: usize| maximum.max(charge)),
                );
            }
        }
        // A positive call rotates exactly one child, independent of the
        // quotient, remainder or an invalid child, and never redistributes
        // record shares or the shared byte budget.
        self.accounted_cursor = (start + 1) % count;
        AccountedPollBatch {
            envelopes,
            examined_records,
            examined_source_bytes,
            drained: drained && !contract_violation,
            contract_violation,
            refused_head_source_bytes: if contract_violation {
                None
            } else {
                refused_head_source_bytes
            },
        }
    }
}
impl QueueCustody for DirectoryHost {
    fn dispatch_policy(&mut self, id: &SessionId, generation: u64) -> QueueDispatchPolicy {
        self.selected(id)
            .ok()
            .and_then(|host| host.queue_custody())
            .map_or(QueueDispatchPolicy::HostManaged, |port| {
                port.dispatch_policy(id, generation)
            })
    }
    fn hold_dispatch(&mut self, id: &SessionId, generation: u64) -> Option<QueueDispatchHold> {
        self.selected(id)
            .ok()?
            .queue_custody()?
            .hold_dispatch(id, generation)
    }
    fn dispatch_gate(&mut self, id: &SessionId, generation: u64) -> Option<QueueDispatchGate> {
        self.selected(id)
            .ok()?
            .queue_custody()?
            .dispatch_gate(id, generation)
    }
    fn replay(
        &mut self,
        id: &SessionId,
        generation: u64,
        original: &Receipt,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        self.selected(id)?
            .queue_custody()
            .ok_or(AgentCommandError::InvalidCommand)?
            .replay(id, generation, original, intent)
    }
    fn reserve(&mut self, id: &SessionId, generation: u64) -> bool {
        if self.failed_starts.contains_key(id) {
            // No successful start exposed this generation to an outer owner.
            // Its cleanup pin is private and cannot be borrowed externally.
            return false;
        }
        self.selected(id)
            .ok()
            .and_then(|host| host.queue_custody())
            .is_some_and(|port| port.reserve(id, generation))
    }
    fn drained(&mut self, id: &SessionId, generation: u64) -> bool {
        if self.failed_starts.contains_key(id) {
            return false;
        }
        self.selected(id)
            .ok()
            .and_then(|host| host.queue_custody())
            .is_some_and(|port| port.drained(id, generation))
    }
    fn release(&mut self, id: &SessionId, generation: u64) {
        if self.failed_starts.contains_key(id) {
            return;
        }
        if let Some(port) = self.selected(id).ok().and_then(|host| host.queue_custody()) {
            port.release(id, generation);
        }
    }
}
impl SubagentObserver for DirectoryHost {
    fn validate(
        &mut self,
        id: &SessionId,
        action: &SubagentAction,
    ) -> Result<(), AgentCommandError> {
        self.selected(id)?
            .subagents()
            .ok_or(AgentCommandError::Unsupported {
                capability: Capability::SubagentControl,
            })?
            .validate(id, action)
    }
    fn discover(&mut self, id: &SessionId) -> Result<Receipt, AgentCommandError> {
        self.selected(id)?
            .subagents()
            .ok_or(AgentCommandError::Unsupported {
                capability: Capability::SubagentControl,
            })?
            .discover(id)
    }
    fn refresh(&mut self, id: &SessionId) -> Result<Receipt, AgentCommandError> {
        self.selected(id)?
            .subagents()
            .ok_or(AgentCommandError::Unsupported {
                capability: Capability::SubagentControl,
            })?
            .refresh(id)
    }
    fn inspect(
        &mut self,
        id: &SessionId,
        request: SubagentInspectionRequest,
    ) -> Result<Receipt, AgentCommandError> {
        self.selected(id)?
            .subagents()
            .ok_or(AgentCommandError::Unsupported {
                capability: Capability::SubagentControl,
            })?
            .inspect(id, request)
    }
    fn steer(
        &mut self,
        id: &SessionId,
        request: ObservationSteerRequest,
    ) -> Result<Receipt, AgentCommandError> {
        self.selected(id)?
            .subagents()
            .ok_or(AgentCommandError::Unsupported {
                capability: Capability::SubagentControl,
            })?
            .steer(id, request)
    }
    fn unsubscribe(&mut self, id: &SessionId, request_id: &str) {
        if let Ok(runtime) = self.selected(id)
            && let Some(port) = runtime.subagents()
        {
            port.unsubscribe(id, request_id);
        }
    }
}
