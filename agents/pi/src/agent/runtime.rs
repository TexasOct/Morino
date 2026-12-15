//! Live-session host and response/event adaptation. Command translation lives
//! in `commands`; physical stop/drain custody stays in the process owner.
use std::time::Duration;

use octarium_agent_protocol::{
    AccountedPollBatch, AgentCommandError, AgentEnvelope, AgentEvent, AgentResponse,
    AgentRuntimeHost, AgentStartError, AgentStatus, AgentStopOutcome, BoundedPollBatch,
    ExtensionReply, ResponsePayload, SessionIntent, intent::ExtensionAnswer,
};
use octarium_domain::SessionId;

use super::commands::{encode_intent, operation_from_wire};
use crate::{
    process::{
        RuntimeCommandError, RuntimeEvent, RuntimeEventKind, RuntimeStatus, RuntimeStopOutcome,
        RuntimeSupervisor,
    },
    protocol::{self, DecodedRecord, PiEvent},
};

impl From<RuntimeCommandError> for AgentCommandError {
    fn from(error: RuntimeCommandError) -> Self {
        match error {
            RuntimeCommandError::NotRunning { session_id } => Self::NotRunning { session_id },
            RuntimeCommandError::Stopping { session_id } => Self::Stopping { session_id },
            RuntimeCommandError::Disconnected { session_id } => Self::Disconnected { session_id },
            RuntimeCommandError::Backpressure {
                session_id,
                capacity,
            } => Self::Backpressure {
                session_id,
                capacity,
            },
            RuntimeCommandError::InvalidCommand => Self::InvalidCommand,
        }
    }
}
impl From<RuntimeStatus> for AgentStatus {
    fn from(status: RuntimeStatus) -> Self {
        match status {
            RuntimeStatus::Running { generation } => Self::Running { generation },
            RuntimeStatus::Stopping { generation } => Self::Stopping { generation },
            RuntimeStatus::NotRunning => Self::NotRunning,
        }
    }
}
impl From<RuntimeStopOutcome> for AgentStopOutcome {
    fn from(outcome: RuntimeStopOutcome) -> Self {
        match outcome {
            RuntimeStopOutcome::Stopped {
                session_id,
                generation,
                code,
            } => Self::Stopped {
                session_id,
                generation,
                code,
            },
            RuntimeStopOutcome::Forced {
                session_id,
                generation,
                code,
            } => Self::Forced {
                session_id,
                generation,
                code,
            },
            RuntimeStopOutcome::TimedOut {
                session_id,
                generation,
            } => Self::TimedOut {
                session_id,
                generation,
            },
            RuntimeStopOutcome::NotRunning { session_id } => Self::NotRunning { session_id },
        }
    }
}
impl From<protocol::ExtensionUiResponse> for ExtensionReply {
    fn from(response: protocol::ExtensionUiResponse) -> Self {
        use protocol::ExtensionUiResponsePayload as P;
        Self {
            id: response.id,
            answer: match response.payload {
                P::Value { value } => ExtensionAnswer::Value(value),
                P::Confirm { confirmed } => ExtensionAnswer::Confirmed(confirmed),
                P::Cancelled { .. } => ExtensionAnswer::Cancelled,
            },
        }
    }
}
impl From<ExtensionReply> for protocol::ExtensionUiResponse {
    fn from(reply: ExtensionReply) -> Self {
        use protocol::ExtensionUiResponsePayload as P;
        Self::new(
            reply.id,
            match reply.answer {
                ExtensionAnswer::Value(value) => P::Value { value },
                ExtensionAnswer::Confirmed(confirmed) => P::Confirm { confirmed },
                ExtensionAnswer::Cancelled => P::Cancelled { cancelled: true },
            },
        )
    }
}

/// Decode using the accepted operation when available. The peer's optional
/// command remains intact so foreign/ambiguous answers cannot consume custody.
pub fn normalize_response(
    response: protocol::RpcResponse,
    accepted: Option<&str>,
) -> AgentResponse {
    let data = response.data.clone().unwrap_or(serde_json::Value::Null);
    let operation = accepted.or(response.command.as_deref());
    let selection_metadata = (operation == Some("get_state")).then(|| {
        octarium_agent_protocol::response::SelectionMetadata {
            session_id: data
                .get("sessionId")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            name: match data.get("sessionName") {
                None | Some(serde_json::Value::Null) => Some(None),
                Some(serde_json::Value::String(value)) => Some(Some(value.clone())),
                _ => None,
            },
            file: data
                .get("sessionFile")
                .and_then(serde_json::Value::as_str)
                .map(Into::into),
        }
    });
    let payload = match operation {
        Some("bash") => ResponsePayload::Bash {
            blocks: data["output"]
                .as_str()
                .map(|text| {
                    vec![octarium_domain::session::message::ContentBlock::Text(
                        text.into(),
                    )]
                })
                .unwrap_or_else(|| crate::tools::output(&data)),
        },
        Some("get_commands") => {
            ResponsePayload::Commands(super::subagents::command_inventory(&data))
        }
        Some("get_state") => {
            ResponsePayload::Selection(protocol::decode_selection(data).map(Into::into))
        }
        Some("set_model") => ResponsePayload::Model(protocol::decode_model(data).map(Into::into)),
        Some("get_available_models") => ResponsePayload::Models(
            protocol::decode_models(data).map(|v| v.into_iter().map(Into::into).collect()),
        ),
        Some("get_available_thinking_levels") => ResponsePayload::ThinkingLevels(
            protocol::decode_levels(data).map(|v| v.into_iter().map(Into::into).collect()),
        ),
        Some("get_entries") => ResponsePayload::History(
            response
                .data
                .clone()
                .map(crate::history::entry::decode_history_batch),
        ),
        Some("clear_queue") => {
            let clear = protocol::decode_cleared_queue(data);
            ResponsePayload::ClearedQueue(octarium_agent_protocol::ClearedQueue {
                steering: clear.steering,
                follow_up: clear.follow_up,
            })
        }
        Some("prompt") => ResponsePayload::Prompt {
            queued: data.get("disposition").and_then(serde_json::Value::as_str) == Some("queued"),
        },
        Some("compact") => {
            ResponsePayload::Compaction(crate::protocol::normalize_compaction_result(data))
        }
        Some("abort" | "set_thinking_level" | "set_session_name") => ResponsePayload::Ack,
        _ => ResponsePayload::Other,
    };
    let output = (matches!(operation, Some("bash")) || matches!(payload, ResponsePayload::Other))
        .then_some(response.data)
        .flatten();
    AgentResponse {
        id: response.id,
        command: response.command.map(|tag| operation_from_wire(&tag)),
        success: response.success,
        error: response.error,
        payload,
        selection_metadata,
        output,
    }
}
impl From<protocol::RpcResponse> for AgentResponse {
    fn from(response: protocol::RpcResponse) -> Self {
        normalize_response(response, None)
    }
}
/// Foreign liveness carries identity which SessionEvent intentionally omits.
/// Validate before From<PiEvent>, preserving the rejection as an explicit fact.
pub fn normalize_event(event: RuntimeEvent, accepted: Option<&str>) -> AgentEnvelope {
    let native = event.session_id.0.clone();
    normalize_native_event(event, accepted, &native)
}
fn normalize_native_event(
    event: RuntimeEvent,
    accepted: Option<&str>,
    native: &str,
) -> AgentEnvelope {
    let kind = match event.kind {
        RuntimeEventKind::Record(DecodedRecord::Event(pi)) => {
            if matches!(pi.as_ref(), PiEvent::SessionLiveness { session_id, .. } if session_id != native)
            {
                AgentEvent::ForeignSession
            } else {
                AgentEvent::Session((*pi).into())
            }
        }
        RuntimeEventKind::Record(DecodedRecord::Response(response)) => {
            AgentEvent::Response(Box::new(normalize_response(response, accepted)))
        }
        RuntimeEventKind::Record(DecodedRecord::Unknown(raw)) => {
            AgentEvent::Session(crate::protocol::unknown_session_event(raw))
        }
        RuntimeEventKind::MalformedRecord { line, error } => {
            AgentEvent::MalformedRecord { line, error }
        }
        RuntimeEventKind::Stderr(line) => AgentEvent::Stderr(line),
        RuntimeEventKind::Exited { code } => AgentEvent::Exited { code },
    };
    AgentEnvelope {
        session_id: event.session_id,
        generation: event.generation,
        observation: event.observation,
        kind,
    }
}
impl From<RuntimeEvent> for AgentEnvelope {
    fn from(event: RuntimeEvent) -> Self {
        normalize_event(event, None)
    }
}

impl RuntimeSupervisor {
    /// Normalize raw Pi events already drained by an ordinary or bounded poll
    /// through the existing neutral correlation and fanout pipeline. One source
    /// record yields at most two envelopes because a tool record also emits its
    /// presentation/output annotation.
    fn normalize_polled_events(&mut self, events: Vec<RuntimeEvent>) -> Vec<AgentEnvelope> {
        events
            .into_iter()
            .map(|event| {
                let accepted = if let RuntimeEventKind::Record(DecodedRecord::Response(response)) =
                    &event.kind
                {
                    response
                        .id
                        .as_ref()
                        .and_then(|id| {
                            self.agent_pending.get(&(
                                event.session_id.clone(),
                                event.generation,
                                id.clone(),
                            ))
                        })
                        .cloned()
                } else {
                    None
                };
                if let RuntimeEventKind::Record(DecodedRecord::Response(response)) = &event.kind
                    && response
                        .command
                        .as_deref()
                        .is_none_or(|kind| accepted.as_deref() == Some(kind))
                    && let Some(id) = &response.id
                {
                    self.agent_pending.remove(&(
                        event.session_id.clone(),
                        event.generation,
                        id.clone(),
                    ));
                }
                if matches!(event.kind, RuntimeEventKind::Exited { .. }) {
                    self.agent_pending.retain(|(id, generation, _), _| {
                        id != &event.session_id || *generation != event.generation
                    });
                }
                let native = self
                    .native_sessions
                    .get(&(event.session_id.clone(), event.generation))
                    .map(|native| native.session_id.0.clone())
                    .unwrap_or_else(|| event.session_id.0.clone());
                normalize_native_event(event, accepted.as_deref(), &native)
            })
            .flat_map(|envelope| {
                let AgentEnvelope {
                    session_id,
                    generation,
                    observation,
                    kind,
                } = envelope;
                let kinds = match kind {
                    AgentEvent::Session(event) => crate::tools::events(event)
                        .into_iter()
                        .map(AgentEvent::Session)
                        .collect(),
                    kind => vec![kind],
                };
                kinds.into_iter().map(move |kind| AgentEnvelope {
                    session_id: session_id.clone(),
                    generation,
                    observation: observation.clone(),
                    kind,
                })
            })
            .collect()
    }
}

impl AgentRuntimeHost for RuntimeSupervisor {
    fn set_logger(&mut self, logger: Option<octarium_logging::Logger>) {
        RuntimeSupervisor::set_logger(self, logger);
    }
    fn bind_session_identity(&mut self, id: &SessionId, context: octarium_logging::LogContext) {
        RuntimeSupervisor::bind_session_identity(self, id, context);
    }
    fn set_event_ready_wake(&mut self, wake: Option<octarium_agent_protocol::AgentWake>) {
        RuntimeSupervisor::set_event_ready_wake(self, wake);
    }
    fn status(&self, id: &SessionId) -> AgentStatus {
        RuntimeSupervisor::status(self, id).into()
    }
    fn has_pending_exit(&self, id: &SessionId, generation: u64) -> bool {
        RuntimeSupervisor::has_pending_exit(self, id, generation)
    }
    fn start(
        &mut self,
        request: octarium_agent_protocol::AgentLaunchRequest,
    ) -> Result<octarium_agent_protocol::AgentStartResult, AgentStartError> {
        let recorded = request
            .resume
            .as_ref()
            .and_then(octarium_agent_protocol::NativeSessionRef::as_file);
        // A stored locator records the path the session was written to. Resolve
        // it against today's storage authority first, so a session whose tree
        // moved still resumes instead of silently starting a new one.
        let file = recorded.map(|recorded| {
            let root = request.storage_root.as_deref().unwrap_or(recorded);
            crate::history::index::resolve_session_file(recorded, &[root])
        });
        let invalid = if request.resume.is_some() && file.is_none() {
            Some(AgentStartError::InvalidResume {
                detail: "Pi requires a file-backed resume reference".into(),
            })
        } else if request.storage_root.is_none() {
            Some(AgentStartError::Transport {
                detail: "launch requires captured storage authority".into(),
                phase: "adoption",
                reason: "invalid_input",
            })
        } else {
            None
        };
        if let Some(error) = invalid {
            self.abandon_start_identity();
            return Err(error);
        }
        let id = request.session;
        let generation = RuntimeSupervisor::start_selected(
            self,
            id.clone(),
            &request.workspace,
            request
                .storage_root
                .as_deref()
                .expect("validated storage authority"),
            file.as_deref(),
            &request.selection.into(),
        )
        .map_err(|error| {
            if let Some(typed) = error.downcast_ref::<crate::process::RuntimeStartError>() {
                return match typed {
                    crate::process::RuntimeStartError::Stopping {
                        session_id,
                        generation,
                    } => AgentStartError::Stopping {
                        session_id: session_id.clone(),
                        generation: *generation,
                    },
                    crate::process::RuntimeStartError::Capacity { capacity } => {
                        AgentStartError::Capacity {
                            capacity: *capacity,
                        }
                    }
                };
            }
            let (phase, reason) = error
                .downcast_ref::<crate::process::RuntimeStartPhaseError>()
                .map(|e| (e.phase, e.reason))
                .unwrap_or(("unknown", "unknown"));
            AgentStartError::Transport {
                detail: error.to_string(),
                phase,
                reason,
            }
        })?;
        self.agent_pending
            .retain(|(session, live, _), _| session != &id || *live == generation);
        match self.confirm_native_start(&id, generation, file.as_deref()) {
            Ok(native) => Ok(octarium_agent_protocol::AgentStartResult::new(
                generation, native,
            )),
            Err(error) => {
                RuntimeSupervisor::stop(self, &id, Duration::from_secs(1));
                Err(AgentStartError::InvalidResume {
                    detail: error.to_string(),
                })
            }
        }
    }
    fn send(
        &mut self,
        id: &SessionId,
        intent: SessionIntent,
    ) -> Result<octarium_agent_protocol::Receipt, AgentCommandError> {
        let command = encode_intent(intent)?;
        let kind = command["type"]
            .as_str()
            .expect("typed Pi command")
            .to_owned();
        let generation = RuntimeSupervisor::status(self, id);
        let request = RuntimeSupervisor::send_command(self, id, command)?;
        if let RuntimeStatus::Running { generation } = generation {
            self.agent_pending
                .insert((id.clone(), generation, request.clone()), kind);
        }
        Ok(octarium_agent_protocol::Receipt(request))
    }
    fn extension_response_typed(
        &mut self,
        id: &SessionId,
        reply: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        RuntimeSupervisor::extension_response_typed(self, id, reply.into()).map_err(|error| {
            error
                .downcast_ref::<RuntimeCommandError>()
                .cloned()
                .map(Into::into)
                .unwrap_or(AgentCommandError::InvalidCommand)
        })
    }
    fn stop(&mut self, id: &SessionId, timeout: Duration) -> AgentStopOutcome {
        RuntimeSupervisor::stop(self, id, timeout).into()
    }
    fn take_history_response(
        &mut self,
        session: &SessionId,
        generation: u64,
        request: &str,
    ) -> Option<AgentEnvelope> {
        let event = self.take_history_raw(session, generation, request)?;
        let mut reply = self.normalize_polled_events(vec![event]).pop()?;
        if let AgentEvent::Response(response) = &mut reply.kind {
            // The supervisor has already proved the exact accepted get_entries
            // receipt; the native command tag is optional.
            response.command = Some(octarium_agent_protocol::SessionOperation::ReadHistory);
        }
        Some(reply)
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        let events = RuntimeSupervisor::poll(self);
        self.normalize_polled_events(events)
    }
    fn bounded_poll(&mut self) -> Option<&mut dyn octarium_agent_protocol::BoundedPoll> {
        Some(self)
    }
    fn accounted_poll(&mut self) -> Option<&mut dyn octarium_agent_protocol::AccountedPoll> {
        Some(self)
    }
    fn subagents(&mut self) -> Option<&mut dyn octarium_agent_protocol::SubagentObserver> {
        Some(self)
    }
    fn queue_custody(&mut self) -> Option<&mut dyn octarium_agent_protocol::QueueCustody> {
        Some(self)
    }
}

impl octarium_agent_protocol::BoundedPoll for RuntimeSupervisor {
    fn max_envelopes_per_record(&self) -> usize {
        2
    }

    fn poll(&mut self, max_records: usize) -> Vec<AgentEnvelope> {
        octarium_agent_protocol::BoundedPoll::poll_with_status(self, max_records).envelopes
    }

    fn poll_with_status(&mut self, max_records: usize) -> BoundedPollBatch {
        if max_records == 0 {
            return BoundedPollBatch::default();
        }
        let (events, drained) = self.poll_bounded_with_status(max_records);
        BoundedPollBatch {
            envelopes: self.normalize_polled_events(events),
            drained,
        }
    }
}

impl octarium_agent_protocol::AccountedPoll for RuntimeSupervisor {
    fn max_envelopes_per_record(&self) -> usize {
        <Self as octarium_agent_protocol::BoundedPoll>::max_envelopes_per_record(self)
    }

    fn poll_accounted(
        &mut self,
        max_records: usize,
        max_source_bytes: usize,
    ) -> AccountedPollBatch {
        // Either zero allowance must not reach normalization: its correlation
        // bookkeeping is state, even with an empty raw batch.
        if max_records == 0 || max_source_bytes == 0 {
            return AccountedPollBatch::default();
        }
        let batch = self.poll_accounted_raw(max_records, max_source_bytes);
        AccountedPollBatch {
            envelopes: self.normalize_polled_events(batch.events),
            examined_records: batch.examined_records,
            examined_source_bytes: batch.examined_source_bytes,
            drained: batch.drained,
            contract_violation: false,
            refused_head_source_bytes: batch.refused_head_source_bytes,
        }
    }
}

#[cfg(test)]
mod tests;
