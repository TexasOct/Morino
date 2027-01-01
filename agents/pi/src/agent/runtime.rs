//! Live-session host and response/event adaptation. Command translation lives
//! in `commands`; physical stop/drain custody stays in the process owner.
use std::{any::Any, time::Duration};

use morino_agent_protocol::{
    AccountedPoll, AccountedPollBatch, AgentCommandError, AgentEnvelope, AgentEvent,
    AgentLaunchRequest, AgentResponse, AgentRuntimeHost, AgentStartError, AgentStartResult,
    AgentStatus, AgentStopOutcome, AgentWake, BoundedPoll, BoundedPollBatch, ExtensionReply,
    NativeSessionRef, PreparedStart, QueueCustody, Receipt, ResponsePayload, SessionIntent,
    SessionOperation, StartPreparation, SubagentObserver, intent::ExtensionAnswer,
    response::SelectionMetadata,
};
use morino_domain::SessionId;
use morino_logging::{LogContext, Logger};

use super::commands::{encode_intent, operation_from_wire};
use crate::{
    process::{
        PreparedPi, RuntimeCommandError, RuntimeEvent, RuntimeEventKind, RuntimeStartError,
        RuntimeStartPhaseError, RuntimeStatus, RuntimeStopOutcome, RuntimeSupervisor,
    },
    protocol::{self, DecodedRecord, ExtensionUiResponse, PiEvent, RpcResponse},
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
impl From<ExtensionUiResponse> for ExtensionReply {
    fn from(response: ExtensionUiResponse) -> Self {
        use protocol::ExtensionUiResponsePayload;
        Self {
            id: response.id,
            answer: match response.payload {
                ExtensionUiResponsePayload::Value { value } => ExtensionAnswer::Value(value),
                ExtensionUiResponsePayload::Confirm { confirmed } => {
                    ExtensionAnswer::Confirmed(confirmed)
                }
                ExtensionUiResponsePayload::Cancelled { .. } => ExtensionAnswer::Cancelled,
            },
        }
    }
}
impl From<ExtensionReply> for ExtensionUiResponse {
    fn from(reply: ExtensionReply) -> Self {
        use protocol::ExtensionUiResponsePayload;
        Self::new(
            reply.id,
            match reply.answer {
                ExtensionAnswer::Value(value) => ExtensionUiResponsePayload::Value { value },
                ExtensionAnswer::Confirmed(confirmed) => {
                    ExtensionUiResponsePayload::Confirm { confirmed }
                }
                ExtensionAnswer::Cancelled => {
                    ExtensionUiResponsePayload::Cancelled { cancelled: true }
                }
            },
        )
    }
}

/// Decode using the accepted operation when available. The peer's optional
/// command remains intact so foreign/ambiguous answers cannot consume custody.
pub fn normalize_response(response: RpcResponse, accepted: Option<&str>) -> AgentResponse {
    let data = response.data.clone().unwrap_or(serde_json::Value::Null);
    let operation = accepted.or(response.command.as_deref());
    let selection_metadata = (operation == Some("get_state")).then(|| SelectionMetadata {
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
    });
    let payload = match operation {
        Some("bash") => ResponsePayload::Bash {
            blocks: data["output"]
                .as_str()
                .map(|text| {
                    vec![morino_domain::session::message::ContentBlock::Text(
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
            ResponsePayload::ClearedQueue(morino_agent_protocol::ClearedQueue {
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
impl From<RpcResponse> for AgentResponse {
    fn from(response: RpcResponse) -> Self {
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
            .filter_map(|event| {
                if let RuntimeEventKind::Record(DecodedRecord::Response(response)) = &event.kind
                    && let Some(id) = &response.id
                    && self.ignored_uninspect_receipts.remove(&(
                        event.session_id.clone(),
                        event.generation,
                        id.clone(),
                    ))
                {
                    return None;
                }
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
                    self.ignored_uninspect_receipts
                        .retain(|(id, generation, _)| {
                            id != &event.session_id || *generation != event.generation
                        });
                }
                let native = self
                    .native_sessions
                    .get(&(event.session_id.clone(), event.generation))
                    .map(|native| native.session_id.0.clone())
                    .unwrap_or_else(|| event.session_id.0.clone());
                Some(normalize_native_event(event, accepted.as_deref(), &native))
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
    fn set_logger(&mut self, logger: Option<Logger>) {
        RuntimeSupervisor::set_logger(self, logger);
    }
    fn bind_session_identity(&mut self, id: &SessionId, context: LogContext) {
        RuntimeSupervisor::bind_session_identity(self, id, context);
    }
    fn set_event_ready_wake(&mut self, wake: Option<AgentWake>) {
        RuntimeSupervisor::set_event_ready_wake(self, wake);
    }
    fn status(&self, id: &SessionId) -> AgentStatus {
        RuntimeSupervisor::status(self, id).into()
    }
    fn has_pending_exit(&self, id: &SessionId, generation: u64) -> bool {
        RuntimeSupervisor::has_pending_exit(self, id, generation)
    }
    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        let recorded = request.resume.as_ref().and_then(NativeSessionRef::as_file);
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
        let generation = RuntimeSupervisor::start_selected_with_mcp(
            self,
            id.clone(),
            &request.workspace,
            request
                .storage_root
                .as_deref()
                .expect("validated storage authority"),
            file.as_deref(),
            &request.selection.into(),
            &request.mcp_servers,
        )
        .map_err(|error| {
            if let Some(typed) = error.downcast_ref::<RuntimeStartError>() {
                return match typed {
                    RuntimeStartError::Stopping {
                        session_id,
                        generation,
                    } => AgentStartError::Stopping {
                        session_id: session_id.clone(),
                        generation: *generation,
                    },
                    RuntimeStartError::Capacity { capacity } => AgentStartError::Capacity {
                        capacity: *capacity,
                    },
                };
            }
            let (phase, reason) = error
                .downcast_ref::<RuntimeStartPhaseError>()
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
            Ok(native) => Ok(AgentStartResult::new(generation, native)),
            Err(error) => {
                RuntimeSupervisor::stop(self, &id, Duration::from_secs(1));
                Err(AgentStartError::InvalidResume {
                    detail: error.to_string(),
                })
            }
        }
    }
    fn prepare_start(
        &self,
        request: &AgentLaunchRequest,
        preparation: StartPreparation,
    ) -> Option<Result<Box<dyn Any + Send>, AgentStartError>> {
        let identity = preparation
            .identity
            .map(|context| (request.session.clone(), context));
        let (mut temp, rebind) = self.clone_for_prepare(preparation.logger, identity);
        match AgentRuntimeHost::start(&mut temp, request.clone()) {
            Ok(started) => Some(Ok(Box::new(PreparedPi {
                session: request.session.clone(),
                supervisor: Some(temp),
                native: started.native,
                rebind,
            }) as Box<dyn Any + Send>)),
            Err(error) => Some(Err(error)),
        }
    }
    fn install_start(
        &mut self,
        request: AgentLaunchRequest,
        prepared: PreparedStart,
    ) -> Result<AgentStartResult, AgentStartError> {
        let mut prepared = prepared
            .into_payload()
            .downcast::<PreparedPi>()
            .map_err(|_| AgentStartError::InvalidResume {
                detail: "Prepared Pi start belongs to another adapter".into(),
            })?;
        if prepared.session != request.session {
            return Err(AgentStartError::InvalidResume {
                detail: "Prepared Pi connection belongs to another session".into(),
            });
        }
        let temp = prepared
            .supervisor
            .take()
            .ok_or_else(|| AgentStartError::Unavailable {
                reason: "Prepared Pi connection was already consumed".into(),
                hint: None,
            })?;
        self.install_prepared(
            request.session,
            temp,
            prepared.native.clone(),
            &prepared.rebind,
        )
    }
    fn send(
        &mut self,
        id: &SessionId,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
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
        Ok(Receipt(request))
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
        RuntimeSupervisor::stop_within(self, id, timeout).into()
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
            response.command = Some(SessionOperation::ReadHistory);
        }
        Some(reply)
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        let events = RuntimeSupervisor::poll(self);
        self.normalize_polled_events(events)
    }
    fn bounded_poll(&mut self) -> Option<&mut dyn BoundedPoll> {
        Some(self)
    }
    fn accounted_poll(&mut self) -> Option<&mut dyn AccountedPoll> {
        Some(self)
    }
    fn subagents(&mut self) -> Option<&mut dyn SubagentObserver> {
        Some(self)
    }
    fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
        Some(self)
    }
}

impl BoundedPoll for RuntimeSupervisor {
    fn max_envelopes_per_record(&self) -> usize {
        2
    }

    fn poll(&mut self, max_records: usize) -> Vec<AgentEnvelope> {
        BoundedPoll::poll_with_status(self, max_records).envelopes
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

impl AccountedPoll for RuntimeSupervisor {
    fn max_envelopes_per_record(&self) -> usize {
        <Self as BoundedPoll>::max_envelopes_per_record(self)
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
mod tests {
    use morino_agent_protocol::{
        AgentLaunchRequest, AgentObservation, NativeSessionRef, ThinkingLevel,
    };
    use morino_domain as domain;
    use serde_json::{Value, json};

    use super::*;
    use crate::protocol::{RpcResponse, decode_record};

    fn response(raw: Value) -> RpcResponse {
        match decode_record(raw) {
            DecodedRecord::Response(response) => response,
            _ => panic!("response fixture"),
        }
    }
    fn event(kind: RuntimeEventKind) -> RuntimeEvent {
        RuntimeEvent {
            session_id: SessionId::new("owner"),
            generation: 9,
            observation: AgentObservation::synthetic(),
            kind,
        }
    }

    #[test]
    fn accepted_operation_decodes_commandless_and_mislabelled_answers_without_losing_claims() {
        for claimed in [None, Some("get_entries")] {
            let mut raw = json!({"type":"response","id":"original","success":true,"data":{"sessionId":"owner","model":{"provider":"p","id":"m","name":"M","reasoning":false},"thinkingLevel":"future"}});
            if let Some(claimed) = claimed {
                raw["command"] = claimed.into();
            }
            let result = normalize_response(response(raw), Some("get_state"));
            assert_eq!(result.id.as_deref(), Some("original"));
            assert_eq!(result.command.as_deref(), claimed);
            let ResponsePayload::Selection(Ok(selection)) = result.payload else {
                panic!("accepted verb must own decoding")
            };
            assert_eq!(
                selection.thinking_level,
                Some(ThinkingLevel::Unknown("future".into()))
            );
            assert_eq!(
                (selection.is_streaming, selection.is_compacting),
                (None, None)
            );
            assert!(
                result.output.is_none(),
                "wire selection is not a second projection route"
            );
        }
        let malformed = normalize_response(
            response(
                json!({"type":"response","success":true,"data":{"sessionId":"foreign","model":42}}),
            ),
            Some("get_state"),
        );
        assert!(matches!(
            malformed.payload,
            ResponsePayload::Selection(Err(_))
        ));
        assert_eq!(
            malformed.selection_metadata.unwrap().session_id.as_deref(),
            Some("foreign")
        );
    }

    #[test]
    fn foreign_liveness_is_rejected_before_identity_erasing_domain_conversion() {
        let incoming = event(RuntimeEventKind::Record(decode_record(
            json!({"type":"extension_ui_request","method":"setStatus","statusKey":"morino-session-liveness","statusText":json!({"kind":"morino.session-liveness","version":1,"sessionId":"foreign","active":false,"subagentsRegistered":true}).to_string()}),
        )));
        assert!(
            matches!(&incoming.kind, RuntimeEventKind::Record(DecodedRecord::Event(pi)) if matches!(pi.as_ref(), PiEvent::SessionLiveness { .. }))
        );
        let observation = incoming.observation.clone();
        let normalized = AgentEnvelope::from(incoming);
        assert_eq!(normalized.kind, AgentEvent::ForeignSession);
        assert_eq!(normalized.observation, observation);
        assert_eq!(normalized.generation, 9);
    }

    #[test]
    fn malformed_and_future_records_keep_their_diagnostics_and_generation() {
        let raw = json!({"type":"future_agent_event","details":[1,2]});
        let future =
            AgentEnvelope::from(event(RuntimeEventKind::Record(decode_record(raw.clone()))));
        assert_eq!(
            future.kind,
            AgentEvent::Session(crate::protocol::unknown_session_event(raw))
        );
        let malformed = AgentEnvelope::from(event(RuntimeEventKind::MalformedRecord {
            line: "broken source".into(),
            error: "invalid JSON".into(),
        }));
        assert!(
            matches!(malformed.kind, AgentEvent::MalformedRecord { line, error } if line == "broken source" && error == "invalid JSON")
        );
        assert_eq!(malformed.generation, 9);
    }

    #[cfg(unix)]
    #[test]
    fn neutral_host_correlates_commandless_process_responses_and_wakes_after_enqueue() {
        use std::{
            os::unix::fs::PermissionsExt,
            sync::{Arc, mpsc},
            time::Instant,
        };
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("runtime");
        std::fs::write(&script, format!("#!/usr/bin/env python3\nimport sys,json\nfor line in sys.stdin:\n command=json.loads(line)\n print(json.dumps({{'type':'response','id':command['id'],'success':True,'data':{{'sessionId':'native-owner','sessionFile':{},'model':{{'provider':'p','id':'m','name':'M','reasoning':False}},'thinkingLevel':'off','isStreaming':False}}}}),flush=True)\n", json!(directory.path().join("native.jsonl").to_str().unwrap()))).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut host = RuntimeSupervisor::new(script);
        let (wake, ready) = mpsc::channel();
        AgentRuntimeHost::set_event_ready_wake(
            &mut host,
            Some(Arc::new(move || {
                let _ = wake.send(());
            })),
        );
        let mut launch = AgentLaunchRequest::new(SessionId::new("owner"), directory.path());
        launch.storage_root = Some(directory.path().join("sessions"));
        let generation = AgentRuntimeHost::start(&mut host, launch).unwrap();
        assert_eq!(generation.native.session_id.0, "native-owner");
        let receipt = AgentRuntimeHost::send(
            &mut host,
            &SessionId::new("owner"),
            SessionIntent::ReadSelection,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let result = loop {
            ready
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            let batch = AgentRuntimeHost::poll(&mut host);
            if let Some(result) = batch.into_iter().find_map(|e| match e.kind {
                AgentEvent::Response(result) => Some((e.generation, result)),
                _ => None,
            }) {
                break result;
            }
        };
        assert_eq!(result.0, generation.generation);
        assert_eq!(result.1.id.as_deref(), Some(receipt.as_str()));
        assert!(result.1.command.is_none());
        assert!(
            matches!(result.1.payload, ResponsePayload::Selection(Ok(selection)) if selection.is_streaming == Some(false) && selection.is_compacting.is_none())
        );
        let outcome = AgentRuntimeHost::stop(
            &mut host,
            &SessionId::new("owner"),
            Duration::from_millis(50),
        );
        assert!(outcome.is_terminal());
        let _ = AgentRuntimeHost::poll(&mut host);
        assert!(host.agent_pending.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn late_history_receipt_crosses_another_pi_process_stdout_lane() {
        use std::{
            os::unix::fs::PermissionsExt,
            sync::{Arc, mpsc},
            time::Instant,
        };

        use morino_agent_protocol::{HistoryAnchor, SessionOperation};

        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("runtime");
        std::fs::write(&script, r#"#!/usr/bin/env python3
import json, os, sys
for line in sys.stdin:
    command = json.loads(line)
    if command['type'] == 'get_state':
        data = {'sessionId': str(os.getpid()), 'sessionFile': '/tmp/fixture-' + str(os.getpid()) + '.jsonl', 'isStreaming': False}
    elif command['type'] == 'get_entries':
        data = {'entries': []}
    else:
        continue
    print(json.dumps({'type':'response','id':command['id'],'success':True,'data':data}), flush=True)
"#).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut host = RuntimeSupervisor::new(script);
        let (wake, ready) = mpsc::channel();
        AgentRuntimeHost::set_event_ready_wake(
            &mut host,
            Some(Arc::new(move || {
                let _ = wake.send(());
            })),
        );
        let a = SessionId::new("a");
        let b = SessionId::new("b");
        let mut start = |session: &SessionId| {
            let mut launch = AgentLaunchRequest::new(session.clone(), directory.path());
            launch.storage_root = Some(directory.path().join("sessions"));
            AgentRuntimeHost::start(&mut host, launch)
                .unwrap()
                .generation
        };
        let a_generation = start(&a);
        let b_generation = start(&b);
        AgentRuntimeHost::poll(&mut host);
        while ready.try_recv().is_ok() {}
        let read = SessionIntent::ReadHistory {
            anchor: HistoryAnchor::Head,
        };
        let a_receipt = AgentRuntimeHost::send(&mut host, &a, read.clone()).unwrap();
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        let b_receipt = AgentRuntimeHost::send(&mut host, &b, read).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let b_reply = loop {
            if let Some(reply) = host.take_history_response(&b, b_generation, b_receipt.as_str()) {
                break reply;
            }
            assert!(
                Instant::now() < deadline,
                "targeted receive did not deliver B's receipt"
            );
            let _ = ready.recv_timeout(Duration::from_millis(5));
        };
        assert!(b_reply.is_history_response(&b, b_generation, b_receipt.as_str()));
        assert!(matches!(b_reply.kind, AgentEvent::Response(reply)
            if reply.command == Some(SessionOperation::ReadHistory)
                && matches!(&reply.payload, ResponsePayload::History(Some(batch)) if batch.entries.is_empty())));
        assert!(
            host.take_history_response(&b, b_generation, b_receipt.as_str())
                .is_none()
        );
        let remaining = AgentRuntimeHost::poll(&mut host);
        assert!(remaining.iter().any(|event| event.session_id == a && event.generation == a_generation
            && matches!(&event.kind, AgentEvent::Response(reply) if reply.id.as_deref() == Some(a_receipt.as_str()))));
        for session in [&a, &b] {
            assert!(
                AgentRuntimeHost::stop(&mut host, session, Duration::from_millis(50)).is_terminal()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn neutral_host_preserves_stdout_observations_across_native_start_confirmation() {
        use std::{
            os::unix::fs::PermissionsExt,
            sync::{Arc, mpsc},
            time::Instant,
        };

        use morino_domain::session::{event::SessionEvent, message::ContentBlock};

        let directory = tempfile::tempdir().unwrap();
        let session_file = directory.path().join("native.jsonl");
        let script = directory.path().join("runtime");
        // One response payload serves both receipts; only the id differs per command.
        let source = r#"#!/usr/bin/env python3
import json, sys
response = {
    "type": "response",
    "success": True,
    "data": {
        "sessionId": "fixture-native",
        "sessionFile": %SESSION_FILE%,
        "model": {"provider": "p", "id": "m", "name": "M", "reasoning": False},
        "thinkingLevel": "off",
        "isStreaming": False,
    },
}
seen = 0
for line in sys.stdin:
    command = json.loads(line)
    if command.get("type") != "get_state":
        continue
    seen += 1
    text = "fixture-pre-confirmation" if seen == 1 else "fixture-post-confirmation"
    print(json.dumps({"type": "message_start", "message": {
        "role": "user",
        "content": [{"type": "text", "text": text}],
        "timestamp": 1,
    }}), flush=True)
    response["id"] = command["id"]
    print(json.dumps(response), flush=True)
"#;
        std::fs::write(
            &script,
            source.replace(
                "%SESSION_FILE%",
                &json!(session_file.to_str().unwrap()).to_string(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut host = RuntimeSupervisor::new(script);
        let (wake, ready) = mpsc::channel();
        AgentRuntimeHost::set_event_ready_wake(
            &mut host,
            Some(Arc::new(move || {
                let _ = wake.send(());
            })),
        );
        let owner = SessionId::new("owner");
        let mut launch = AgentLaunchRequest::new(owner.clone(), directory.path());
        launch.storage_root = Some(directory.path().join("sessions"));
        let started = AgentRuntimeHost::start(&mut host, launch).unwrap();
        assert_eq!(started.native.session_id.0, "fixture-native");
        assert_eq!(
            started.native.locator.as_file(),
            Some(session_file.as_path())
        );
        // Sent only after startup consumed its own get_state reply from the same pipe.
        let receipt =
            AgentRuntimeHost::send(&mut host, &owner, SessionIntent::ReadSelection).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut envelopes = Vec::new();
        loop {
            ready
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            let mut batch = AgentRuntimeHost::poll(&mut host);
            let received = batch.iter().any(|envelope| {
                matches!(&envelope.kind,
                    AgentEvent::Response(response)
                        if response.id.as_deref() == Some(receipt.as_str()))
            });
            envelopes.append(&mut batch);
            if received {
                break;
            }
        }
        let mut starts = Vec::new();
        let mut responses = Vec::new();
        for envelope in envelopes {
            match envelope.kind {
                AgentEvent::Session(SessionEvent::MessageStart { message }) => starts.push((
                    envelope.session_id,
                    envelope.generation,
                    envelope.observation,
                    message,
                )),
                AgentEvent::Response(response) => {
                    responses.push((envelope.session_id, envelope.generation, response))
                }
                _ => {}
            }
        }
        assert_eq!(
            responses.len(),
            1,
            "the startup handshake reply must not reach the neutral stream"
        );
        let (response_session, response_generation, response) = &responses[0];
        assert_eq!(response_session, &owner);
        assert_eq!(*response_generation, started.generation);
        assert_eq!(response.id.as_deref(), Some(receipt.as_str()));
        assert!(response.command.is_none());
        assert!(matches!(
            &response.payload,
            ResponsePayload::Selection(Ok(_))
        ));
        assert_eq!(
            starts.len(),
            2,
            "each stdout message_start must be delivered exactly once"
        );
        let texts: Vec<_> = starts
            .iter()
            .map(|(_, _, _, message)| match message.content_blocks() {
                [ContentBlock::Text(text)] => text.clone(),
                blocks => panic!("fixture text observation became {blocks:?}"),
            })
            .collect();
        assert_eq!(
            texts,
            ["fixture-pre-confirmation", "fixture-post-confirmation"]
        );
        for (session, generation, observation, message) in &starts {
            assert_eq!(session, &owner);
            assert_eq!(*generation, started.generation);
            assert!(observation.is_stdout());
            assert!(message.producer_message_id.is_none());
        }
        assert_ne!(
            starts[0].2, starts[1].2,
            "the two stdout records must keep distinct observations"
        );
        assert!(
            AgentRuntimeHost::poll(&mut host).is_empty(),
            "polling after the receipt must not duplicate stdout observations"
        );
        let outcome = AgentRuntimeHost::stop(&mut host, &owner, Duration::from_millis(50));
        assert!(outcome.is_terminal());
        let _ = AgentRuntimeHost::poll(&mut host);
        assert!(host.agent_pending.is_empty());
    }

    #[test]
    fn canonical_pi_start_refuses_foreign_native_reference_before_process_start() {
        let directory = tempfile::tempdir().unwrap();
        let mut host = RuntimeSupervisor::new(directory.path().join("must-not-spawn"));
        let id = SessionId::new("opaque-owner");
        let request = AgentLaunchRequest::new(id.clone(), directory.path())
            .resuming(NativeSessionRef::opaque("memory", "thread:雪"));
        let error = AgentRuntimeHost::start(&mut host, request).unwrap_err();
        assert!(
            matches!(error, AgentStartError::InvalidResume { detail } if detail == "Pi requires a file-backed resume reference")
        );
        assert_eq!(
            AgentRuntimeHost::status(&host, &id),
            AgentStatus::NotRunning
        );
        assert!(AgentRuntimeHost::poll(&mut host).is_empty());
    }

    #[test]
    fn command_inventory_is_typed_and_observation_preserves_native_owner_for_routing() {
        let result = normalize_response(
            response(
                json!({"type":"response","command":"get_commands","success":true,"data":{"commands":[{"name":"morino-subagents-inspect","source":"extension"}]}}),
            ),
            Some("get_commands"),
        );
        assert!(
            result.output.is_none(),
            "raw inventory is not a second authority route"
        );
        assert!(
            matches!(result.payload, ResponsePayload::Commands(Ok(inventory)) if inventory.subagents.inspect && !inventory.subagents.steer)
        );
        let incoming = event(RuntimeEventKind::Record(decode_record(
            json!({"type":"extension_ui_request","method":"setWidget","widgetKey":"morino-subagents-control","widgetLines":[format!("MORINO_SUBAGENTS_CONTROL_JSON:{}", json!({"kind":"morino.subagents.control-reply","version":1,"requestId":"original","target":{"ownerSessionUuid":"foreign","providerId":"pi-subagents","runId":"r","nodeId":"n","epoch":"e"},"state":"unknown"}))]}),
        )));
        assert!(matches!(
            incoming.kind,
            RuntimeEventKind::Record(DecodedRecord::Event(_))
        ));
        assert!(matches!(AgentEnvelope::from(incoming).kind,
            AgentEvent::Session(domain::session::event::SessionEvent::Subagents(
                domain::session::subagents::SubagentEvent::Observation(
                    domain::session::subagents::observation::ObservationEvent::Control(Some(receipt))
                )
            )) if receipt.target.identity.owner_session_uuid == "foreign"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn prepare_start_and_install_start_rebind_events_and_generation_from_temporary_host() {
        use std::{
            os::unix::fs::PermissionsExt,
            sync::{Arc, mpsc},
            time::Instant,
        };

        use morino_agent_protocol::{AgentKey, PreparedStart, StartPreparation};
        use morino_domain::session::permission::PermissionConsumer;

        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("runtime");
        std::fs::write(
            &script,
            format!(
                "#!/usr/bin/env python3\nimport sys,json\nfor line in sys.stdin:\n command=json.loads(line)\n print(json.dumps({{'type':'response','id':command['id'],'success':True,'data':{{'sessionId':'native-prepared','sessionFile':{},'model':{{'provider':'p','id':'m','name':'M','reasoning':False}},'thinkingLevel':'off','isStreaming':False}}}}),flush=True)\n",
                json!(directory.path().join("native.jsonl").to_str().unwrap())
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let session = SessionId::new("prepared-owner");
        let mut request = AgentLaunchRequest::new(session.clone(), directory.path());
        request.storage_root = Some(directory.path().join("sessions"));

        // Prepare on a temporary RuntimeSupervisor, matching AgentDirectory::prepare_start.
        let temp = RuntimeSupervisor::new(&script);
        let payload = AgentRuntimeHost::prepare_start(
            &temp,
            &request,
            StartPreparation {
                permission_consumer: PermissionConsumer::default(),
                event_ready_wake: None,
                logger: None,
                identity: None,
            },
        )
        .expect("Pi participates in lock-free prepare_start")
        .expect("prepared Pi session");
        drop(temp);

        // Install into the real RuntimeSupervisor and verify live command roundtrip.
        let mut host = RuntimeSupervisor::new(&script);
        let (wake, ready) = mpsc::channel();
        AgentRuntimeHost::set_event_ready_wake(
            &mut host,
            Some(Arc::new(move || {
                let _ = wake.send(());
            })),
        );
        let prepared = PreparedStart::new(AgentKey::new("pi"), session.clone(), payload);
        let started = AgentRuntimeHost::install_start(&mut host, request, prepared).unwrap();
        assert_eq!(started.generation, 1);
        assert_eq!(started.native.session_id.0, "native-prepared");

        let receipt = AgentRuntimeHost::send(&mut host, &session, SessionIntent::ReadSelection)
            .expect("send on installed Pi host");
        let deadline = Instant::now() + Duration::from_secs(3);
        let response = loop {
            ready
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            let batch = AgentRuntimeHost::poll(&mut host);
            if let Some(found) = batch.into_iter().find_map(|envelope| match envelope.kind {
                AgentEvent::Response(response)
                    if response.id.as_deref() == Some(receipt.as_str()) =>
                {
                    Some((envelope.generation, response))
                }
                _ => None,
            }) {
                break found;
            }
        };
        assert_eq!(response.0, started.generation);
        assert!(matches!(
            response.1.payload,
            ResponsePayload::Selection(Ok(_))
        ));
        assert!(
            AgentRuntimeHost::stop(&mut host, &session, Duration::from_millis(200)).is_terminal()
        );
    }
}
