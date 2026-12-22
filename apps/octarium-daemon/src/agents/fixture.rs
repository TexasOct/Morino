//! Deterministic agent used only by isolated E2E tests.
//!
//! It is composed only when `MORINO_DAEMON_FIXTURE_AGENT` is set, so a normal
//! daemon never registers it. It speaks the real agent port and emits real
//! session events; no provider process, credential or network path is used.
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use octarium_agent_protocol::{
    AgentCapabilities, AgentCatalog, AgentCatalogError, AgentCommandError, AgentEnvelope,
    AgentEvent, AgentFactory, AgentIdentity, AgentKey, AgentLaunchRequest, AgentObservation,
    AgentProfile, AgentRegistration, AgentResponse, AgentRuntimeHost, AgentStartResult,
    AgentStatus, AgentStopOutcome, AvailableModel, Capability, CapturedHistory, ClearedQueue,
    ExtensionReply, ModelCatalog, NativeSessionIdentity, NativeSessionRef, PromptDelivery,
    QueueCustody, Receipt, ResponsePayload, SavedOpening, SavedSession, SessionIntent,
    SessionOperation, SessionSelection, SessionSettingsFacts, SettingsDiscovery, SubagentAction,
    SubagentCapabilities, SubagentObserver, ThinkingLevel,
};
use octarium_domain::{
    SessionId,
    session::{
        event::SessionEvent,
        message::{
            ContentBlock, ExtensionMethod, ExtensionRequest, MessageDelta, MessageRole,
            NormalizedMessage,
        },
        permission::{
            PermissionDecision, PermissionOption, PermissionOptionKind, PermissionRequest,
        },
        subagents::{
            SubagentEvent, SubagentInspectionRequest, SubagentState,
            observation::{
                ControlDeliveryState, ObservationControlReceipt, ObservationControls,
                ObservationCoverage, ObservationEvent, ObservationField, ObservationFields,
                ObservationFreshness, ObservationIdentity, ObservationInspectReply,
                ObservationInspection, ObservationNode, ObservationNodeKind, ObservationOmitted,
                ObservationSnapshot, ObservationSteerRequest, ObservationTruncated,
            },
        },
    },
};

pub const KEY: &str = "fixture";
pub const ENV: &str = "MORINO_DAEMON_FIXTURE_AGENT";
const PERMISSION: &str = "fixture-permission";
const QUEUE_HOLD: &str = "MORINO_DAEMON_FIXTURE_QUEUE_HOLD";

pub fn requested() -> bool {
    std::env::var_os(ENV).is_some()
}

pub fn registration() -> AgentRegistration {
    AgentRegistration::new(Arc::new(Profile), Arc::new(Factory))
        .with_catalog(Arc::new(FixtureCatalog))
}

struct Profile;
impl AgentProfile for Profile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new(KEY),
            display_name: "Fixture agent".into(),
            version: Default::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        let mut capabilities = AgentCapabilities::none()
            .with(Capability::Approvals)
            .with(Capability::ExtensionUi)
            .with(Capability::SubagentEvents)
            .with(Capability::SubagentControl);
        if std::env::var_os(QUEUE_HOLD).is_some() {
            capabilities = capabilities
                .with(Capability::QueueSteering)
                .with(Capability::QueueFollowUp)
                .with(Capability::QueueControl);
        }
        if std::env::var_os("MORINO_DAEMON_FIXTURE_SETTINGS").is_some() {
            capabilities
                .with(Capability::ModelSwitch)
                .with(Capability::ThinkingLevels)
        } else {
            capabilities
        }
    }
    fn settings_discovery(&self) -> SettingsDiscovery {
        if std::env::var_os("MORINO_DAEMON_FIXTURE_SETTINGS").is_some() {
            SettingsDiscovery::Session
        } else {
            SettingsDiscovery::Offline
        }
    }
}

fn fixture_settings(id: &SessionId) -> SessionSelection {
    use octarium_domain::session::settings::{SessionOption, SessionOptionChoice};
    let model = AvailableModel {
        provider: "fixture-provider".into(),
        id: "opaque-model".into(),
        name: "Backend fixture model".into(),
        reasoning: true,
        metadata: Default::default(),
    };
    let facts = SessionSettingsFacts::discovered(19, vec![model.clone()], true, true)
        .with_input(octarium_domain::session::prompt::PromptInputPolicy::new(
            true, None,
        ))
        .with_thinking_levels(vec![ThinkingLevel::Unknown("opaque-level".into())])
        .with_choices(
            Vec::new(),
            vec![SessionOptionChoice::new(
                "opaque-level",
                "Backend fixture level",
            )],
        )
        .with_options(vec![SessionOption::new(
            "opaque-option",
            "Backend fixture setting",
            "old-value",
            vec![SessionOptionChoice::new(
                "new-value",
                "Backend fixture choice",
            )],
        )]);
    SessionSelection {
        session_id: id.0.clone(),
        model: Some(model),
        thinking_level: Some(ThinkingLevel::Unknown("opaque-level".into())),
        settings: Some(facts),
        is_streaming: Some(false),
        is_compacting: Some(false),
        ..Default::default()
    }
}

struct Factory;
impl AgentFactory for Factory {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        Box::new(Host::default())
    }
}

struct Host {
    running: HashMap<SessionId, u64>,
    queued: HashMap<SessionId, Vec<AgentEvent>>,
    receipts: u64,
    stop_holds: HashMap<SessionId, (PathBuf, PathBuf)>,
    wrong_correlation: HashSet<SessionId>,
    shutdown_hold: Option<(PathBuf, PathBuf)>,
    queue_hold: Option<(PathBuf, PathBuf)>,
    queue_inventory: HashMap<SessionId, ClearedQueue>,
    question_queue: HashMap<SessionId, std::collections::VecDeque<ExtensionRequest>>,
    active_question: HashMap<SessionId, String>,
    held_clears: Vec<(SessionId, u64, PathBuf, AgentEvent)>,
    stream_append: Option<PathBuf>,
    held_appends: Vec<(SessionId, u64, PathBuf)>,
    queue_reservations: HashMap<(SessionId, u64), usize>,
}

impl Default for Host {
    fn default() -> Self {
        let shutdown_hold = std::env::var("MORINO_DAEMON_FIXTURE_SHUTDOWN_HOLD")
            .ok()
            .and_then(|spec| {
                let (marker, release) = spec.split_once('|')?;
                Some((PathBuf::from(marker), PathBuf::from(release)))
            });
        Self {
            running: HashMap::new(),
            queued: HashMap::new(),
            receipts: 0,
            stop_holds: HashMap::new(),
            wrong_correlation: HashSet::new(),
            shutdown_hold,
            queue_hold: std::env::var(QUEUE_HOLD).ok().and_then(|spec| {
                let (marker, release) = spec.split_once('|')?;
                Some((PathBuf::from(marker), PathBuf::from(release)))
            }),
            queue_inventory: HashMap::new(),
            question_queue: HashMap::new(),
            active_question: HashMap::new(),
            held_clears: Vec::new(),
            stream_append: std::env::var_os("MORINO_DAEMON_FIXTURE_STREAM_APPEND")
                .map(PathBuf::from),
            held_appends: Vec::new(),
            queue_reservations: HashMap::new(),
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let Some((marker, release)) = &self.shutdown_hold else {
            return;
        };
        let _ = std::fs::write(marker, b"fixture shutdown");
        let deadline = Instant::now() + Duration::from_secs(30);
        while !release.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn fixture_questions() -> Vec<ExtensionRequest> {
    vec![
        ExtensionRequest {
            id: "fixture-question-1".into(),
            method: ExtensionMethod::Select,
            title: Some("选择验证范围".into()),
            message: Some("这次回归先覆盖哪一层？".into()),
            options: vec![
                "仅 Composer 与队列".into(),
                "Composer + Controller 回执".into(),
                "全量门禁与实窗验收".into(),
            ],
            placeholder: None,
            prefill: None,
            timeout_ms: Some(600_000),
            raw: serde_json::Value::Null,
        },
        ExtensionRequest {
            id: "fixture-question-2".into(),
            method: ExtensionMethod::Input,
            title: Some("第一个要补的回归用例叫什么？".into()),
            message: Some("输入用例名后继续，下一题会按序到达。".into()),
            options: Vec::new(),
            placeholder: Some("例如：队列暂停后恢复投递".into()),
            prefill: None,
            timeout_ms: Some(600_000),
            raw: serde_json::Value::Null,
        },
        ExtensionRequest {
            id: "fixture-question-3".into(),
            method: ExtensionMethod::Confirm,
            title: Some("提交后是否立即恢复待发队列？".into()),
            message: Some("连续提问期间不会自动投递待发队列。".into()),
            options: Vec::new(),
            placeholder: None,
            prefill: None,
            timeout_ms: Some(600_000),
            raw: serde_json::Value::Null,
        },
    ]
}

impl Host {
    fn receipt(&mut self) -> String {
        self.receipts = self.receipts.wrapping_add(1);
        format!("fixture-receipt-{}", self.receipts)
    }
}

impl Host {
    fn queue(&mut self, id: &SessionId, event: AgentEvent) {
        self.queued.entry(id.clone()).or_default().push(event);
    }
    fn settled(&mut self, id: &SessionId) {
        self.queue(
            id,
            AgentEvent::Session(SessionEvent::TurnEnd {
                raw: serde_json::json!({"fixture": true}),
            }),
        );
        self.queue(
            id,
            AgentEvent::Session(SessionEvent::AgentEnd { will_retry: false }),
        );
        self.queue(id, AgentEvent::Session(SessionEvent::AgentSettled));
    }
}

fn fixture_identity(session: &SessionId) -> ObservationIdentity {
    ObservationIdentity {
        owner_session_uuid: session.0.clone(),
        provider_id: KEY.to_owned(),
        run_id: "fixture-run".to_owned(),
        node_id: "fixture-child".to_owned(),
    }
}

fn fixture_snapshot(session: &SessionId) -> ObservationSnapshot {
    ObservationSnapshot {
        kind: "pi-subagents.async-status-snapshot".to_owned(),
        inventory_mode: None,
        version: 1,
        owner_session_uuid: session.0.clone(),
        epoch: "fixture-epoch".to_owned(),
        revision: 1,
        coverage: ObservationCoverage {
            complete: true,
            modes: vec!["fixture".to_owned()],
            limitations: Vec::new(),
        },
        roots: vec![ObservationNode {
            identity: fixture_identity(session),
            parent: None,
            kind: ObservationNodeKind::Agent,
            label: "Fixture child".to_owned(),
            state: SubagentState::Running,
            mode: Some("fixture".to_owned()),
            execution: None,
            detached: false,
            workflow_key: None,
            predecessor: None,
            context: None,
            runner: None,
            freshness: Some(ObservationFreshness::Live),
            controls: Some(ObservationControls { steer: true }),
            started_at: None,
            updated_at: None,
            ended_at: None,
            activity: None,
            host_step: None,
            children: Vec::new(),
        }],
        active_executions: 1,
        omitted: ObservationOmitted {
            roots: 0,
            nodes: 0,
            history: 0,
        },
        history_error: None,
    }
}

impl SubagentObserver for Host {
    fn validate(
        &mut self,
        session: &SessionId,
        action: &SubagentAction,
    ) -> Result<(), AgentCommandError> {
        if !self.running.contains_key(session) {
            return Err(AgentCommandError::NotRunning {
                session_id: session.clone(),
            });
        }
        let target = match action {
            SubagentAction::Refresh => return Ok(()),
            SubagentAction::Inspect(SubagentInspectionRequest::Observation(request)) => {
                &request.target
            }
            SubagentAction::Steer(request) => &request.target,
        };
        if target.identity.owner_session_uuid == session.0 {
            Ok(())
        } else {
            Err(AgentCommandError::Rejected {
                code: Some("wrong-owner".to_owned()),
                message: "the fixture target belongs to another session".to_owned(),
            })
        }
    }

    fn discover(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError> {
        if !self.running.contains_key(session) {
            return Err(AgentCommandError::NotRunning {
                session_id: session.clone(),
            });
        }
        let receipt = self.receipt();
        let response_id = if self.wrong_correlation.contains(session) {
            format!("fixture-receipt-wrong-{receipt}")
        } else {
            receipt.clone()
        };
        self.queue(
            session,
            AgentEvent::Response(Box::new(AgentResponse {
                id: Some(response_id),
                command: Some(SessionOperation::DiscoverCommands),
                success: true,
                error: None,
                payload: ResponsePayload::Commands(Ok(
                    octarium_agent_protocol::response::CommandInventory {
                        revision: Some(1),
                        commands: Vec::new(),
                        subagents: SubagentCapabilities {
                            refresh: true,
                            inspect: true,
                            steer: true,
                        },
                    },
                )),
                selection_metadata: None,
                output: None,
            })),
        );
        Ok(Receipt::new(receipt))
    }

    fn refresh(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError> {
        if !self.running.contains_key(session) {
            return Err(AgentCommandError::NotRunning {
                session_id: session.clone(),
            });
        }
        let snapshot = fixture_snapshot(session);
        self.queue(
            session,
            AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                ObservationEvent::Snapshot(Some(Box::new(snapshot))),
            ))),
        );
        Ok(Receipt::new(self.receipt()))
    }

    fn inspect(
        &mut self,
        session: &SessionId,
        request: SubagentInspectionRequest,
    ) -> Result<Receipt, AgentCommandError> {
        if !self.running.contains_key(session) {
            return Err(AgentCommandError::NotRunning {
                session_id: session.clone(),
            });
        }
        let receipt = self.receipt();
        let SubagentInspectionRequest::Observation(request) = request;
        let reply = ObservationInspectReply {
            stream: None,
            history: None,
            producer: None,
            kind: "octarium.subagents.inspect-reply".to_owned(),
            version: 1,
            request_id: request.request_id.clone(),
            target: request.target.clone(),
            revision: 1,
            node_kind: Some(ObservationNodeKind::Agent),
            label: Some("Fixture child".to_owned()),
            status: Some(SubagentState::Running),
            execution_error: None,
            host_step: None,
            task: Some("fixture child task".to_owned()),
            messages: Vec::new(),
            transcript: None,
            final_output: None,
            fields: ObservationFields {
                task: ObservationField::Available,
                transcript: ObservationField::Absent,
                output: ObservationField::Absent,
            },
            field_errors: None,
            truncated: ObservationTruncated {
                task: false,
                messages: 0,
                final_output: false,
                transcript: false,
            },
            error: None,
        };
        self.queue(
            session,
            AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                ObservationEvent::Inspection(Some(Box::new(ObservationInspection {
                    history: None,
                    reply,
                    source: "fixture".to_owned(),
                }))),
            ))),
        );
        Ok(Receipt::new(receipt))
    }

    fn steer(
        &mut self,
        session: &SessionId,
        request: ObservationSteerRequest,
    ) -> Result<Receipt, AgentCommandError> {
        if !self.running.contains_key(session) {
            return Err(AgentCommandError::NotRunning {
                session_id: session.clone(),
            });
        }
        let receipt = self.receipt();
        self.queue(
            session,
            AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                ObservationEvent::Control(Some(Box::new(ObservationControlReceipt {
                    kind: "octarium.subagents.control-reply".to_owned(),
                    version: 1,
                    request_id: request.request_id.clone(),
                    target: request.target.clone(),
                    state: ControlDeliveryState::Delivered,
                    reason: None,
                }))),
            ))),
        );
        Ok(Receipt::new(receipt))
    }
}

impl AgentRuntimeHost for Host {
    fn status(&self, id: &SessionId) -> AgentStatus {
        self.running
            .get(id)
            .map_or(AgentStatus::NotRunning, |generation| AgentStatus::Running {
                generation: *generation,
            })
    }

    fn start(
        &mut self,
        request: AgentLaunchRequest,
    ) -> Result<AgentStartResult, octarium_agent_protocol::AgentStartError> {
        let native = NativeSessionIdentity::new(
            request.session.clone(),
            request
                .resume
                .clone()
                .unwrap_or_else(|| NativeSessionRef::opaque(KEY, &request.session.0)),
        );
        self.running.insert(request.session.clone(), 1);
        let snapshot = fixture_snapshot(&request.session);
        self.queue(
            &request.session,
            AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                ObservationEvent::Snapshot(Some(Box::new(snapshot))),
            ))),
        );
        if std::env::var_os("MORINO_DAEMON_FIXTURE_SETTINGS").is_some() {
            self.queue(
                &request.session,
                AgentEvent::SelectionChanged(Box::new(fixture_settings(&native.session_id))),
            );
        }
        Ok(AgentStartResult::new(1, native))
    }

    fn send(
        &mut self,
        id: &SessionId,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        if !self.running.contains_key(id) {
            return Err(AgentCommandError::NotRunning {
                session_id: id.clone(),
            });
        }
        if std::env::var_os("MORINO_DAEMON_FIXTURE_SETTINGS").is_some() {
            let response = match &intent {
                SessionIntent::ReadSelection => Some((
                    SessionOperation::ReadSelection,
                    ResponsePayload::Selection(Ok(fixture_settings(id))),
                )),
                SessionIntent::ReadHistory { .. } => Some((
                    SessionOperation::ReadHistory,
                    ResponsePayload::History(Some(
                        octarium_domain::session::history::HistoryBatch {
                            entries: Vec::new(),
                            leaf_id: None,
                            usage: None,
                            hooks: Vec::new(),
                            hook_retention: None,
                        },
                    )),
                )),
                _ => None,
            };
            if let Some((command, payload)) = response {
                let receipt = self.receipt();
                self.queue(
                    id,
                    AgentEvent::Response(Box::new(AgentResponse {
                        id: Some(receipt.clone()),
                        command: Some(command),
                        success: true,
                        error: None,
                        payload,
                        selection_metadata: None,
                        output: None,
                    })),
                );
                return Ok(Receipt::new(receipt));
            }
        }
        // Opt-in queue fixture: a real correlated clear response is withheld
        // until the test observes the original operation's terminal timeout.
        // Never sleep under the runtime lock; poll continues during the hold.
        if self.queue_hold.is_some() {
            let response = match &intent {
                SessionIntent::Prompt { text, delivery, .. } => {
                    let queued = !matches!(delivery, PromptDelivery::Now);
                    if queued {
                        let inventory = self.queue_inventory.entry(id.clone()).or_default();
                        match delivery {
                            PromptDelivery::Steer => inventory.steering.push(text.clone()),
                            PromptDelivery::FollowUp => inventory.follow_up.push(text.clone()),
                            PromptDelivery::Now => unreachable!(),
                        }
                    } else {
                        self.queue(id, AgentEvent::Session(SessionEvent::TurnStart));
                    }
                    Some((SessionOperation::Prompt, ResponsePayload::Prompt { queued }))
                }
                SessionIntent::ClearQueue => Some((
                    SessionOperation::ClearQueue,
                    ResponsePayload::ClearedQueue(
                        self.queue_inventory.remove(id).unwrap_or_default(),
                    ),
                )),
                _ => None,
            };
            if let Some((command, payload)) = response {
                let receipt = self.receipt();
                let event = AgentEvent::Response(Box::new(AgentResponse {
                    id: Some(receipt.clone()),
                    command: Some(command),
                    success: true,
                    error: None,
                    payload,
                    selection_metadata: None,
                    output: None,
                }));
                if matches!(intent, SessionIntent::ClearQueue) {
                    let (marker, release) = self.queue_hold.as_ref().unwrap();
                    std::fs::write(marker, id.0.as_bytes())
                        .map_err(|_| AgentCommandError::InvalidCommand)?;
                    self.held_clears
                        .push((id.clone(), self.running[id], release.clone(), event));
                } else {
                    self.queue(id, event);
                }
                return Ok(Receipt::new(receipt));
            }
        }
        match intent {
            SessionIntent::DiscoverCommands => {
                return <Self as SubagentObserver>::discover(self, id);
            }
            SessionIntent::Prompt { text, images, .. } => {
                if text.starts_with("fixture-question") {
                    let receipt = self.receipt();
                    let questions = fixture_questions();
                    let mut questions = std::collections::VecDeque::from(questions);
                    let first = questions.pop_front().expect("fixture questions");
                    self.active_question.insert(id.clone(), first.id.clone());
                    self.question_queue.insert(id.clone(), questions);
                    self.queue(id, AgentEvent::Session(SessionEvent::TurnStart));
                    self.queue(
                        id,
                        AgentEvent::Session(SessionEvent::ExtensionRequest(first)),
                    );
                    return Ok(Receipt::new(receipt));
                }
                if text == "fixture-stream-append"
                    && let Some(release) = self.stream_append.clone()
                {
                    let generation = self.running[id];
                    let receipt = self.receipt();
                    let message = NormalizedMessage::new(
                        MessageRole::Assistant,
                        vec![ContentBlock::Text("雪".repeat(1024))],
                        serde_json::Value::Null,
                    );
                    self.queue(id, AgentEvent::Session(SessionEvent::TurnStart));
                    self.queue(
                        id,
                        AgentEvent::Session(SessionEvent::MessageStart { message }),
                    );
                    self.queue(
                        id,
                        AgentEvent::Response(Box::new(AgentResponse {
                            id: Some(receipt.clone()),
                            command: Some(SessionOperation::Prompt),
                            success: true,
                            error: None,
                            payload: ResponsePayload::Ack,
                            selection_metadata: None,
                            output: None,
                        })),
                    );
                    self.held_appends.push((id.clone(), generation, release));
                    return Ok(Receipt::new(receipt));
                }
                if let Some(spec) = text.strip_prefix("fixture-stop-hold:")
                    && let Some((marker, release)) = spec.split_once('|')
                {
                    self.stop_holds
                        .insert(id.clone(), (PathBuf::from(marker), PathBuf::from(release)));
                }
                if text.contains("fixture-wrong-correlation") {
                    self.wrong_correlation.insert(id.clone());
                }
                // Give the E2E cancellation test a deterministic window in
                // which the operation is admitted but not yet delivered.
                if text.contains("cancel me") {
                    std::thread::sleep(Duration::from_millis(250));
                }
                if text.contains("fixture-slow") {
                    std::thread::sleep(Duration::from_millis(1_500));
                }
                let large = text.contains("fixture-large");
                let oversized = text.contains("fixture-oversized");
                let live = text.contains("fixture-live")
                    || text.contains("fixture-wrong-correlation")
                    || text.starts_with("fixture-stop-hold:");
                let content = if oversized {
                    // Above the chunked-object ceiling: the daemon must return a
                    // typed Oversized result rather than truncate a large result.
                    let response = "fixture oversized response ";
                    response
                        .repeat(octarium_protocol::MAX_CHUNKED_BYTES as usize / response.len() + 1)
                } else if large {
                    // Content plus its raw copy exceeds the reported 35 MB
                    // snapshot while remaining below the chunked-object ceiling.
                    "fixture large response ".repeat(800_000)
                } else if text.len() > 1_000_000 {
                    // Echo the exact large prompt so the E2E can read it back.
                    text.clone()
                } else {
                    "fixture response".to_owned()
                };
                let mut blocks = vec![ContentBlock::Text(content.clone())];
                blocks.extend(images.into_iter().map(|image| ContentBlock::Image {
                    mime_type: Some(image.mime_type),
                    data: Some(image.data.to_string()),
                }));
                let raw = if oversized {
                    serde_json::Value::Null
                } else {
                    serde_json::json!({"role": "assistant", "content": content})
                };
                let message = NormalizedMessage::new(MessageRole::Assistant, blocks, raw);
                self.queue(id, AgentEvent::Session(SessionEvent::TurnStart));
                self.queue(
                    id,
                    AgentEvent::Session(SessionEvent::MessageStart {
                        message: message.clone(),
                    }),
                );
                self.queue(
                    id,
                    AgentEvent::Session(SessionEvent::MessageEnd { message }),
                );
                if text.contains("cancel me")
                    || text.contains("fixture-slow")
                    || large
                    || oversized
                    || live
                {
                    let receipt = self.receipt();
                    if live {
                        self.queue(
                            id,
                            AgentEvent::Response(Box::new(AgentResponse {
                                id: Some(receipt.clone()),
                                command: Some(SessionOperation::Prompt),
                                success: true,
                                error: None,
                                payload: ResponsePayload::Ack,
                                selection_metadata: None,
                                output: None,
                            })),
                        );
                    }
                    self.settled(id);
                    return Ok(Receipt::new(receipt));
                }
                self.queue(
                    id,
                    AgentEvent::PermissionRequested(PermissionRequest::new(
                        PERMISSION.into(),
                        "fixture".into(),
                        "Allow the fixture tool?".into(),
                        vec![
                            PermissionOption::new(
                                "allow".into(),
                                "Allow once".into(),
                                PermissionOptionKind::AllowOnce,
                            ),
                            PermissionOption::new(
                                "reject".into(),
                                "Reject".into(),
                                PermissionOptionKind::RejectOnce,
                            ),
                        ],
                    )),
                );
            }
            SessionIntent::DecidePermission { request, decision } => {
                let timed_out = false;
                let _ = matches!(decision, PermissionDecision::Select(_));
                let receipt = self.receipt();
                // The service resolves `DecidePermission` only from this exact
                // correlated ack, not from turn-end heuristics.
                self.queue(
                    id,
                    AgentEvent::Response(Box::new(AgentResponse {
                        id: Some(receipt.clone()),
                        command: Some(SessionOperation::DecidePermission),
                        success: true,
                        error: None,
                        payload: ResponsePayload::Ack,
                        selection_metadata: None,
                        output: None,
                    })),
                );
                self.queue(id, AgentEvent::PermissionSettled { request, timed_out });
                self.settled(id);
                return Ok(Receipt::new(receipt));
            }
            SessionIntent::Abort => {
                self.queued.remove(id);
                if self.queue_hold.is_some() {
                    // The opt-in queue fixture exercises the full typed Stop
                    // operation. Settling is not an abort acknowledgement.
                    let receipt = self.receipt();
                    self.queue(
                        id,
                        AgentEvent::Response(Box::new(AgentResponse {
                            id: Some(receipt.clone()),
                            command: Some(SessionOperation::Abort),
                            success: true,
                            error: None,
                            payload: ResponsePayload::Ack,
                            selection_metadata: None,
                            output: None,
                        })),
                    );
                    self.settled(id);
                    return Ok(Receipt::new(receipt));
                }
                self.settled(id);
            }
            _ => {}
        }
        Ok(Receipt::new(self.receipt()))
    }

    fn extension_response_typed(
        &mut self,
        id: &SessionId,
        reply: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        if self.active_question.get(id) != Some(&reply.id) {
            return Err(AgentCommandError::InvalidCommand);
        }
        self.queue(
            id,
            AgentEvent::Session(SessionEvent::ExtensionRequestResolved {
                id: reply.id.clone(),
            }),
        );
        if let Some(next) = self
            .question_queue
            .get_mut(id)
            .and_then(std::collections::VecDeque::pop_front)
        {
            self.active_question.insert(id.clone(), next.id.clone());
            self.queue(
                id,
                AgentEvent::Session(SessionEvent::ExtensionRequest(next)),
            );
        } else {
            self.active_question.remove(id);
            self.question_queue.remove(id);
            self.settled(id);
        }
        Ok(())
    }

    fn stop(&mut self, id: &SessionId, timeout: Duration) -> AgentStopOutcome {
        if let Some((marker, release)) = self.stop_holds.remove(id) {
            let _ = std::fs::write(&marker, id.0.as_bytes());
            let deadline = Instant::now() + timeout.min(Duration::from_secs(30));
            while !release.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let Some(generation) = self.running.remove(id) else {
            return AgentStopOutcome::NotRunning {
                session_id: id.clone(),
            };
        };
        self.queued.remove(id);
        AgentStopOutcome::Stopped {
            session_id: id.clone(),
            generation,
            code: Some(0),
        }
    }

    fn subagents(&mut self) -> Option<&mut dyn SubagentObserver> {
        Some(self)
    }

    fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
        self.queue_hold.as_ref()?;
        Some(self)
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        let mut events = Vec::new();
        let mut waiting = Vec::new();
        for (session_id, generation, release, kind) in self.held_clears.drain(..) {
            if release.exists() {
                events.push(AgentEnvelope {
                    session_id,
                    generation,
                    observation: AgentObservation::synthetic(),
                    kind,
                });
            } else {
                waiting.push((session_id, generation, release, kind));
            }
        }
        self.held_clears = waiting;
        let mut ready_appends = Vec::new();
        self.held_appends
            .retain(|(session_id, generation, release)| {
                if self.running.get(session_id) != Some(generation) {
                    return false;
                }
                if !release.exists() {
                    return true;
                }
                ready_appends.push(AgentEnvelope {
                    session_id: session_id.clone(),
                    generation: *generation,
                    observation: AgentObservation::synthetic(),
                    kind: AgentEvent::Session(SessionEvent::MessageUpdate {
                        delta: MessageDelta::Text {
                            index: 0,
                            delta: "🦀".into(),
                        },
                    }),
                });
                false
            });
        for (session, generation) in &self.running {
            if let Some(queued) = self.queued.remove(session) {
                events.extend(queued.into_iter().map(|kind| AgentEnvelope {
                    session_id: session.clone(),
                    generation: *generation,
                    observation: AgentObservation::synthetic(),
                    kind,
                }));
            }
        }
        events.extend(ready_appends);
        events
    }
}

impl QueueCustody for Host {
    fn reserve(&mut self, session: &SessionId, generation: u64) -> bool {
        if self.running.get(session) != Some(&generation) {
            return false;
        }
        *self
            .queue_reservations
            .entry((session.clone(), generation))
            .or_default() += 1;
        true
    }

    fn drained(&mut self, _: &SessionId, _: u64) -> bool {
        false
    }

    fn release(&mut self, session: &SessionId, generation: u64) {
        let key = (session.clone(), generation);
        let reservations = self
            .queue_reservations
            .get_mut(&key)
            .expect("reserved fixture queue");
        *reservations -= 1;
        if *reservations == 0 {
            self.queue_reservations.remove(&key);
        }
    }
}

/// The fixture has no on-disk sessions and an empty model catalog. It exists so
/// the daemon's production composition accepts the registration; its runtime
/// behavior never reads or writes these paths.
struct FixtureCatalog;
impl AgentCatalog for FixtureCatalog {
    fn storage_root(&self, workspace: &Path) -> Result<std::path::PathBuf, AgentCatalogError> {
        Ok(workspace.join(".fixture-agent"))
    }
    fn saved_sessions(
        &self,
        _workspace: &Path,
        _storage_root: &Path,
    ) -> Result<Vec<SavedSession>, AgentCatalogError> {
        Ok(Vec::new())
    }
    fn open_saved(
        &self,
        _workspace: &Path,
        _expected: &SessionId,
        _native: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
    fn model_catalog(&self, _workspace: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        Ok(ModelCatalog::default())
    }
    fn read_captured(
        &self,
        _workspace: &Path,
        _expected: &SessionId,
        _native: &NativeSessionRef,
        _bytes: &[u8],
    ) -> Result<CapturedHistory, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
}
