use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use morino_agent_protocol::{
    AgentCapabilities, AgentCommandError, AgentEnvelope, AgentEvent, AgentFactory, AgentIdentity,
    AgentKey, AgentLaunchRequest, AgentObservation, AgentProfile, AgentRegistration, AgentRegistry,
    AgentRuntimeHost, AgentStartError, AgentStartResult, AgentStatus, AgentStopOutcome,
    AgentVersion, AgentWake, AvailableModel, Capability, ExtensionReply, ModelCapabilities,
    ModelCatalog, ModelDefaults, ModelIdentity, NativeSessionRef, PromptDelivery, Receipt,
    RegistryError, SessionIntent, ThinkingLevel, ToolDisplayProfile, select_auto_approve_option,
};
use morino_domain::{SessionId, session::tool::ToolCategory};

struct FakeProfile;

impl AgentProfile for FakeProfile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new("fake"),
            display_name: "Fake".into(),
            version: AgentVersion::default(),
        }
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
            .with(Capability::StreamingDeltas)
            .with(Capability::QueueSteering)
    }
}

struct FakeHost;

impl AgentRuntimeHost for FakeHost {
    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        Err(AgentCommandError::InvalidCommand)
    }

    fn status(&self, _session: &SessionId) -> AgentStatus {
        AgentStatus::NotRunning
    }

    fn start(&mut self, _request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        Err(AgentStartError::Unavailable {
            reason: "fake".into(),
            hint: None,
        })
    }

    fn send(
        &mut self,
        session: &SessionId,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        if let Some(capability) = intent.required_capability()
            && !AgentCapabilities::none().supports(capability)
        {
            return Err(AgentCommandError::Unsupported { capability });
        }
        Err(AgentCommandError::NotRunning {
            session_id: session.clone(),
        })
    }

    fn stop(&mut self, session: &SessionId, _timeout: Duration) -> AgentStopOutcome {
        AgentStopOutcome::NotRunning {
            session_id: session.clone(),
        }
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        Vec::new()
    }
}

struct FakeFactory;

impl AgentFactory for FakeFactory {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        Box::new(FakeHost)
    }
}

#[test]
fn capability_set_is_a_total_bitset() {
    let full = AgentCapabilities::full();
    for capability in Capability::ALL {
        assert!(full.supports(capability), "{capability:?}");
    }
    assert_eq!(full.iter().count(), Capability::ALL.len());
    assert!(AgentCapabilities::none().is_empty());
    assert!(AgentCapabilities::none().iter().next().is_none());

    let partial = AgentCapabilities::full().without(Capability::SubagentControl);
    assert!(!partial.supports(Capability::SubagentControl));
    assert!(partial.supports(Capability::Compaction));
    assert_eq!(partial.iter().count(), Capability::ALL.len() - 1);
}

#[test]
fn thinking_level_round_trips_including_unknown() {
    assert_eq!(ThinkingLevel::from("max"), ThinkingLevel::Max);
    assert_eq!(
        ThinkingLevel::from("turbo"),
        ThinkingLevel::Unknown("turbo".into())
    );
    assert_eq!(
        String::from(ThinkingLevel::Unknown("turbo".into())),
        "turbo"
    );
    assert!(!ThinkingLevel::Unknown("turbo".into()).is_known());
    assert_eq!(ThinkingLevel::from("xhigh").as_str(), "xhigh");
}

#[test]
fn model_catalog_resolves_selection() {
    let model = AvailableModel {
        provider: "p".into(),
        id: "m".into(),
        name: "Model".into(),
        reasoning: true,
        metadata: serde_json::Map::new(),
    };
    let identity = model.identity();
    let catalog = ModelCatalog {
        models: vec![model],
        capabilities: vec![ModelCapabilities {
            model: identity.clone(),
            levels: vec![ThinkingLevel::Low, ThinkingLevel::High],
            default_thinking: ThinkingLevel::Low,
            continuation_thinking: ThinkingLevel::High,
            virtual_model: false,
        }],
        default: ModelDefaults {
            model: Some(identity.clone()),
            thinking: Some(ThinkingLevel::Low),
        },
        session_options: Vec::new(),
    };
    assert_eq!(
        catalog.model(&identity).map(|m| m.name.as_str()),
        Some("Model")
    );
    assert_eq!(
        catalog.capabilities_of(&identity).map(|c| c.levels.len()),
        Some(2)
    );
    assert!(catalog.model(&ModelIdentity::new("p", "absent")).is_none());
}

#[test]
fn tool_profile_is_ordered_and_falls_back() {
    let profile = ToolDisplayProfile::new()
        .exact("shell", ToolCategory::Execute)
        .prefix("read", ToolCategory::Read);
    assert_eq!(profile.resolve("shell"), ToolCategory::Execute);
    assert_eq!(profile.resolve("read_file"), ToolCategory::Read);
    assert_eq!(profile.resolve("unknown"), ToolCategory::Generic);
    assert!(ToolDisplayProfile::default().is_empty());
}

#[test]
fn intents_declare_the_capability_they_need() {
    let prompt = |delivery| SessionIntent::Prompt {
        text: "hi".into(),
        images: Vec::new(),
        delivery,
    };
    assert_eq!(prompt(PromptDelivery::Now).required_capability(), None);
    assert_eq!(
        prompt(PromptDelivery::Steer).required_capability(),
        Some(Capability::QueueSteering)
    );
    assert_eq!(
        prompt(PromptDelivery::FollowUp).required_capability(),
        Some(Capability::QueueFollowUp)
    );
    assert_eq!(SessionIntent::Abort.required_capability(), None);
    assert_eq!(
        SessionIntent::Compact { instructions: None }.required_capability(),
        Some(Capability::Compaction)
    );
    assert_eq!(SessionIntent::Abort.name(), "abort");
}

#[test]
fn launch_request_is_typed_and_optional_resume() {
    let session = SessionId::new("s-1");
    let fresh = AgentLaunchRequest::new(session.clone(), "/ws");
    assert!(!fresh.is_resume());
    assert!(fresh.selection.is_empty());

    let resumed = fresh.resuming(NativeSessionRef::opaque("thread", "t-1"));
    assert!(resumed.is_resume());
    assert_eq!(
        resumed.resume.as_ref().and_then(NativeSessionRef::as_file),
        None
    );
}

#[test]
fn registry_rejects_duplicates_and_exposes_ports() {
    let mut registry = AgentRegistry::new();
    let key = AgentKey::new("fake");
    registry
        .register(AgentRegistration::new(
            Arc::new(FakeProfile),
            Arc::new(FakeFactory),
        ))
        .expect("first registration");
    assert_eq!(
        registry.register(AgentRegistration::new(
            Arc::new(FakeProfile),
            Arc::new(FakeFactory)
        )),
        Err(RegistryError::Duplicate(key.clone()))
    );

    assert!(registry.host(&key).is_ok());
    assert_eq!(
        registry.catalog(&key).err(),
        Some(RegistryError::NoCatalog(key.clone()))
    );
    assert_eq!(
        registry.profile(&AgentKey::new("absent")).err(),
        Some(RegistryError::Unknown(AgentKey::new("absent")))
    );
}

#[test]
fn capabilities_are_honest_about_unsupported_intents() {
    let mut host = FakeHost;
    let session = SessionId::new("s");
    assert_eq!(host.status(&session), AgentStatus::NotRunning);
    let error = host
        .send(&session, SessionIntent::Compact { instructions: None })
        .expect_err("fake declares no compaction");
    assert_eq!(
        error,
        AgentCommandError::Unsupported {
            capability: Capability::Compaction
        }
    );
    assert_eq!(host.poll().len(), 0);
    assert!(host.queue_custody().is_none());
    assert!(host.subagents().is_none());
}

/// Fake host used to pin the delivery obligations rather than the shape of any
/// particular agent. The queue stands in for an implementation's own transport.
struct WakingHost {
    queue: Arc<Mutex<Vec<AgentEnvelope>>>,
    wake: Option<AgentWake>,
}

impl WakingHost {
    fn enqueue(&mut self, envelope: AgentEnvelope) {
        self.queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(envelope);
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}

impl AgentRuntimeHost for WakingHost {
    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        Err(AgentCommandError::InvalidCommand)
    }

    fn set_event_ready_wake(&mut self, wake: Option<AgentWake>) {
        self.wake = wake;
    }

    fn status(&self, _session: &SessionId) -> AgentStatus {
        AgentStatus::NotRunning
    }

    fn start(&mut self, _request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        Err(AgentStartError::Unavailable {
            reason: "fake".into(),
            hint: None,
        })
    }

    fn send(
        &mut self,
        session: &SessionId,
        _intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        Err(AgentCommandError::NotRunning {
            session_id: session.clone(),
        })
    }

    fn stop(&mut self, session: &SessionId, _timeout: Duration) -> AgentStopOutcome {
        AgentStopOutcome::NotRunning {
            session_id: session.clone(),
        }
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        std::mem::take(
            &mut *self
                .queue
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()),
        )
    }
}

#[test]
fn command_inventory_bounds_and_compares_argument_hints() {
    use morino_agent_protocol::response::{AgentCommand, CommandInventory};
    let command = |name: &str, hint: String| AgentCommand {
        name: name.into(),
        description: None,
        input_hint: Some(hint),
        source: "agent".into(),
    };
    let inventory = |commands| CommandInventory {
        commands,
        ..Default::default()
    };
    assert!(
        inventory(vec![command("review", "x".repeat(65_536))])
            .normalized()
            .is_ok()
    );
    assert!(
        inventory(vec![command("review", "x".repeat(65_537))])
            .normalized()
            .is_err()
    );
    assert!(
        inventory(
            (0..16)
                .map(|i| command(&format!("cmd-{i}"), "x".repeat(65_536)))
                .collect()
        )
        .normalized()
        .is_err()
    );
    assert_eq!(
        inventory(vec![
            command("review", "path".into()),
            command("review", "path".into())
        ])
        .normalized()
        .unwrap()
        .commands
        .len(),
        1
    );
    assert_eq!(
        inventory(vec![
            command("review", "path".into()),
            command("review", "other".into())
        ])
        .normalized()
        .unwrap_err(),
        "conflicting command definitions"
    );
}

#[test]
fn wake_runs_only_after_the_event_is_drainable() {
    let queue = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::new(Mutex::new(usize::MAX));
    let probe = Arc::clone(&queue);
    let slot = Arc::clone(&observed);
    let mut host = WakingHost {
        queue: Arc::clone(&queue),
        wake: None,
    };
    host.set_event_ready_wake(Some(Arc::new(move || {
        // Obligation 1: whatever the wake observes must already be drainable,
        // otherwise an empty poll would swallow the signal.
        *slot.lock().unwrap_or_else(|poison| poison.into_inner()) = probe
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len();
    })));

    host.enqueue(AgentEnvelope {
        session_id: SessionId::new("s"),
        generation: 1,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Stderr("x".into()),
    });

    assert_eq!(
        *observed.lock().unwrap_or_else(|poison| poison.into_inner()),
        1
    );
    assert_eq!(host.poll().len(), 1);
    // Obligation 2: an empty poll means nothing was pending.
    assert_eq!(host.poll().len(), 0);
}

#[test]
fn auto_approve_selection_prefers_allow_once_and_refuses_reject_only() {
    use morino_domain::session::permission::{
        PermissionOption, PermissionOptionKind, PermissionRequest,
    };

    let with_both = PermissionRequest::new(
        "p-1".into(),
        "bash".into(),
        "Run command".into(),
        vec![
            PermissionOption::new(
                "always".into(),
                "Allow always".into(),
                PermissionOptionKind::AllowAlways,
            ),
            PermissionOption::new(
                "once".into(),
                "Allow once".into(),
                PermissionOptionKind::AllowOnce,
            ),
            PermissionOption::new(
                "deny".into(),
                "Deny".into(),
                PermissionOptionKind::RejectOnce,
            ),
        ],
    );
    assert_eq!(
        select_auto_approve_option(&with_both).map(|o| o.id.as_str()),
        Some("once")
    );

    let always_only = PermissionRequest::new(
        "p-2".into(),
        "bash".into(),
        "Run command".into(),
        vec![
            PermissionOption::new(
                "deny".into(),
                "Deny".into(),
                PermissionOptionKind::RejectOnce,
            ),
            PermissionOption::new(
                "always".into(),
                "Allow always".into(),
                PermissionOptionKind::AllowAlways,
            ),
        ],
    );
    assert_eq!(
        select_auto_approve_option(&always_only).map(|o| o.id.as_str()),
        Some("always")
    );

    let reject_only = PermissionRequest::new(
        "p-3".into(),
        "bash".into(),
        "Run command".into(),
        vec![
            PermissionOption::new(
                "deny".into(),
                "Deny".into(),
                PermissionOptionKind::RejectOnce,
            ),
            PermissionOption::new(
                "never".into(),
                "Reject always".into(),
                PermissionOptionKind::RejectAlways,
            ),
        ],
    );
    assert!(select_auto_approve_option(&reject_only).is_none());

    let profile = FakeProfile;
    assert!(profile.auto_approve_mode().is_none());
}

#[test]
fn formal_model_check_retained_observation_safety() {
    use morino_agent_protocol::verify::{StateModel, explore_bfs};
    use morino_domain::session::subagents::{
        MAX_RETAINED_INSPECTIONS, SubagentState,
        observation::{
            ControlDeliveryState, OBSERVATION_CONTROL_KIND, OBSERVATION_INSPECTION_KIND,
            OBSERVATION_KIND, ObservationControls, ObservationCoverage, ObservationEvent,
            ObservationField, ObservationFields, ObservationFreshness, ObservationIdentity,
            ObservationInspectReply, ObservationInspection, ObservationNode, ObservationNodeKind,
            ObservationOmitted, ObservationSnapshot, ObservationTarget, ObservationTruncated,
            RetainedObservation,
        },
    };

    const OWNERS: [&str; 2] = ["owner-a", "owner-b"];
    const EPOCHS: [&str; 2] = ["e1", "e2"];
    const REQUESTS: [&str; 2] = ["r1", "r2"];
    const DELIVERY_STATES: [ControlDeliveryState; 4] = [
        ControlDeliveryState::Queued,
        ControlDeliveryState::Delivered,
        ControlDeliveryState::Refused,
        ControlDeliveryState::Unknown,
    ];

    fn make_identity(owner: &str) -> ObservationIdentity {
        ObservationIdentity {
            owner_session_uuid: owner.into(),
            provider_id: "provider".into(),
            run_id: "run-1".into(),
            node_id: "node-1".into(),
        }
    }

    fn make_snapshot(owner: &str, epoch: &str, revision: u64) -> ObservationEvent {
        ObservationEvent::Snapshot(Some(Box::new(ObservationSnapshot {
            kind: OBSERVATION_KIND.into(),
            inventory_mode: None,
            version: 1,
            owner_session_uuid: owner.into(),
            epoch: epoch.into(),
            revision,
            coverage: ObservationCoverage {
                complete: true,
                modes: Vec::new(),
                limitations: Vec::new(),
            },
            roots: vec![ObservationNode {
                identity: make_identity(owner),
                parent: None,
                kind: ObservationNodeKind::Agent,
                label: "child".into(),
                state: SubagentState::Running,
                mode: None,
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
        })))
    }

    fn make_receipt(
        owner: &str,
        epoch: &str,
        request_id: &str,
        state: ControlDeliveryState,
    ) -> ObservationEvent {
        ObservationEvent::Control(Some(Box::new(
            morino_domain::session::subagents::observation::ObservationControlReceipt {
                kind: OBSERVATION_CONTROL_KIND.into(),
                version: 1,
                request_id: request_id.into(),
                target: ObservationTarget {
                    identity: make_identity(owner),
                    epoch: epoch.into(),
                },
                state,
                reason: None,
            },
        )))
    }

    fn make_inspection(owner: &str, epoch: &str, request_id: &str) -> ObservationEvent {
        ObservationEvent::Inspection(Some(Box::new(ObservationInspection {
            history: None,
            reply: ObservationInspectReply {
                stream: None,
                history: None,
                producer: None,
                kind: OBSERVATION_INSPECTION_KIND.into(),
                version: 1,
                request_id: request_id.into(),
                target: ObservationTarget {
                    identity: make_identity(owner),
                    epoch: epoch.into(),
                },
                revision: 1,
                node_kind: Some(ObservationNodeKind::Agent),
                label: None,
                status: Some(SubagentState::Running),
                execution_error: None,
                host_step: None,
                task: None,
                messages: Vec::new(),
                transcript: None,
                final_output: None,
                fields: ObservationFields {
                    task: ObservationField::Absent,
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
            },
            source: "{}".into(),
        })))
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct RetainedKey {
        owner: Option<u8>,
        epoch: Option<u8>,
        retired_mask: u8,
        revision: u64,
        connected: bool,
        receipts: [Option<ControlDeliveryState>; 2],
        inspection_mask: u8,
        violation: Option<&'static str>,
    }

    #[derive(Clone, Debug)]
    enum Action {
        Snapshot {
            owner: u8,
            epoch: u8,
            revision: u64,
        },
        Disconnect,
        Inspect {
            owner: u8,
            epoch: u8,
            req: u8,
        },
        Receipt {
            owner: u8,
            epoch: u8,
            req: u8,
            state: ControlDeliveryState,
        },
    }

    impl RetainedKey {
        fn replay(&self) -> RetainedObservation {
            let mut retained = RetainedObservation::default();
            let Some(owner_idx) = self.owner else {
                return retained;
            };
            let owner = OWNERS[owner_idx as usize];
            for (idx, epoch) in EPOCHS.iter().enumerate() {
                if self.retired_mask & (1 << idx) != 0 {
                    retained.apply(make_snapshot(owner, epoch, 1));
                }
            }
            if let Some(epoch_idx) = self.epoch {
                let epoch = EPOCHS[epoch_idx as usize];
                retained.apply(make_snapshot(owner, epoch, self.revision));
                for (req_idx, state) in self.receipts.iter().enumerate() {
                    if let Some(state) = *state {
                        retained.apply(make_receipt(owner, epoch, REQUESTS[req_idx], state));
                    }
                }
                for (req_idx, req) in REQUESTS.iter().enumerate() {
                    if self.inspection_mask & (1 << req_idx) != 0 {
                        retained.apply(make_inspection(owner, epoch, req));
                    }
                }
            }
            if !self.connected {
                retained.apply(ObservationEvent::Snapshot(None));
            }
            retained
        }
    }

    struct RetainedModel;

    impl StateModel for RetainedModel {
        type State = RetainedKey;
        type Action = Action;

        fn init_states(&self) -> Vec<Self::State> {
            vec![RetainedKey {
                owner: None,
                epoch: None,
                retired_mask: 0,
                revision: 0,
                connected: false,
                receipts: [None, None],
                inspection_mask: 0,
                violation: None,
            }]
        }

        fn actions(&self, state: &Self::State) -> Vec<Self::Action> {
            if state.owner.is_none() {
                return vec![Action::Snapshot {
                    owner: 0,
                    epoch: 0,
                    revision: 1,
                }];
            }
            let mut out = vec![
                Action::Disconnect,
                Action::Snapshot {
                    owner: 1,
                    epoch: 0,
                    revision: 2,
                },
                Action::Snapshot {
                    owner: 0,
                    epoch: 0,
                    revision: 1,
                },
                Action::Snapshot {
                    owner: 0,
                    epoch: 0,
                    revision: 2,
                },
                Action::Snapshot {
                    owner: 0,
                    epoch: 1,
                    revision: 1,
                },
                Action::Snapshot {
                    owner: 0,
                    epoch: 1,
                    revision: 2,
                },
                Action::Inspect {
                    owner: 1,
                    epoch: state.epoch.unwrap_or(0),
                    req: 0,
                },
                Action::Inspect {
                    owner: 0,
                    epoch: state.epoch.unwrap_or(0),
                    req: 0,
                },
            ];
            for req in 0..2u8 {
                for delivery in DELIVERY_STATES {
                    out.push(Action::Receipt {
                        owner: 0,
                        epoch: state.epoch.unwrap_or(0),
                        req,
                        state: delivery,
                    });
                }
            }
            // Also try stale-epoch and foreign-owner receipts.
            out.push(Action::Receipt {
                owner: 1,
                epoch: state.epoch.unwrap_or(0),
                req: 0,
                state: ControlDeliveryState::Delivered,
            });
            out.push(Action::Receipt {
                owner: 0,
                epoch: 0,
                req: 0,
                state: ControlDeliveryState::Queued,
            });
            out
        }

        fn step(&self, state: &Self::State, action: &Self::Action) -> Self::State {
            let mut retained = state.replay();
            let event = match *action {
                Action::Snapshot {
                    owner,
                    epoch,
                    revision,
                } => make_snapshot(OWNERS[owner as usize], EPOCHS[epoch as usize], revision),
                Action::Disconnect => ObservationEvent::Snapshot(None),
                Action::Inspect { owner, epoch, req } => make_inspection(
                    OWNERS[owner as usize],
                    EPOCHS[epoch as usize],
                    REQUESTS[req as usize],
                ),
                Action::Receipt {
                    owner,
                    epoch,
                    req,
                    state: delivery,
                } => make_receipt(
                    OWNERS[owner as usize],
                    EPOCHS[epoch as usize],
                    REQUESTS[req as usize],
                    delivery,
                ),
            };
            retained.apply(event);

            let mut violation = None;
            let owner = retained.snapshot.as_ref().and_then(|s| {
                OWNERS
                    .iter()
                    .position(|&candidate| candidate == s.owner_session_uuid)
                    .map(|idx| idx as u8)
            });
            let epoch = retained.snapshot.as_ref().and_then(|s| {
                EPOCHS
                    .iter()
                    .position(|&candidate| candidate == s.epoch)
                    .map(|idx| idx as u8)
            });
            let revision = retained.snapshot.as_ref().map_or(0, |s| s.revision);
            let mut retired_mask = state.retired_mask;
            if let (Some(prev), Some(next)) = (state.epoch, epoch)
                && prev != next
            {
                retired_mask |= 1 << prev;
            }
            if state.owner.is_some() && owner != state.owner {
                violation = Some("owner_changed");
            } else if let Some(next_epoch) = epoch
                && retired_mask & (1 << next_epoch) != 0
            {
                violation = Some("retired_epoch_resurrected");
            } else if state.epoch == epoch && revision < state.revision {
                violation = Some("revision_regressed");
            } else if !retained.connected
                && retained.snapshot.as_ref().is_some_and(|s| {
                    s.roots.iter().any(|node| {
                        node.freshness != Some(ObservationFreshness::Disconnected)
                            || node.controls.is_some()
                    })
                })
            {
                violation = Some("disconnected_node_retained_live_state");
            } else if retained.inspections.len() > MAX_RETAINED_INSPECTIONS
                || retained.control_receipts.len() > MAX_RETAINED_INSPECTIONS
            {
                violation = Some("retained_capacity_exceeded");
            }

            let mut receipts = [None, None];
            for (idx, req) in REQUESTS.iter().enumerate() {
                receipts[idx] = retained
                    .control_receipts
                    .iter()
                    .find(|item| item.request_id == *req)
                    .map(|item| item.state);
                if state.epoch == epoch
                    && let Some(prev) = state.receipts[idx]
                    && prev.is_terminal()
                    && receipts[idx] != Some(prev)
                {
                    violation = Some("terminal_receipt_regressed_or_flipped");
                }
            }
            let mut inspection_mask = 0u8;
            for (idx, req) in REQUESTS.iter().enumerate() {
                if retained
                    .inspections
                    .iter()
                    .any(|item| item.reply.request_id == *req)
                {
                    inspection_mask |= 1 << idx;
                }
            }

            RetainedKey {
                owner,
                epoch,
                retired_mask,
                revision,
                connected: retained.connected,
                receipts,
                inspection_mask,
                violation,
            }
        }

        fn check_invariants(&self, state: &Self::State) -> Result<(), String> {
            match state.violation {
                Some(reason) => Err(reason.into()),
                None => Ok(()),
            }
        }
    }

    let report = explore_bfs(&RetainedModel, 20_000).expect("retained observation model holds");
    assert!(report.states_explored >= 100);
}

#[test]
fn formal_model_check_async_steer_hook_safety_and_liveness() {
    use morino_agent_protocol::verify::{StateModel, explore_bfs};

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum Phase {
        Running,
        ChildExited,
        ProcessCrashed,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum ReqState {
        Idle,
        Queued,
        Delivered,
        Refused,
        Unknown,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct SteerState {
        hook_registered: bool,
        phase: Phase,
        reqs: [ReqState; 2],
        delivered_count: [u8; 2],
        delivered_after_exit: bool,
    }

    #[derive(Clone, Debug)]
    enum Action {
        Submit(usize),
        ChildToolBoundary,
        ChildExit,
        ProcessCrash,
    }

    struct AsyncSteerModel;

    impl StateModel for AsyncSteerModel {
        type State = SteerState;
        type Action = Action;

        fn init_states(&self) -> Vec<Self::State> {
            [false, true]
                .into_iter()
                .map(|hook_registered| SteerState {
                    hook_registered,
                    phase: Phase::Running,
                    reqs: [ReqState::Idle, ReqState::Idle],
                    delivered_count: [0, 0],
                    delivered_after_exit: false,
                })
                .collect()
        }

        fn actions(&self, state: &Self::State) -> Vec<Self::Action> {
            if state.phase != Phase::Running {
                return Vec::new();
            }
            let mut actions = Vec::new();
            for idx in 0..2 {
                if state.reqs[idx] == ReqState::Idle {
                    actions.push(Action::Submit(idx));
                }
            }
            actions.push(Action::ChildToolBoundary);
            actions.push(Action::ChildExit);
            actions.push(Action::ProcessCrash);
            actions
        }

        fn step(&self, state: &Self::State, action: &Self::Action) -> Self::State {
            let mut next = state.clone();
            match *action {
                Action::Submit(idx) => {
                    next.reqs[idx] = if next.hook_registered && next.phase == Phase::Running {
                        ReqState::Queued
                    } else {
                        ReqState::Refused
                    };
                }
                Action::ChildToolBoundary => {
                    if next.hook_registered
                        && let Some(idx) = next.reqs.iter().position(|r| *r == ReqState::Queued)
                    {
                        if next.phase != Phase::Running {
                            next.delivered_after_exit = true;
                        }
                        next.reqs[idx] = ReqState::Delivered;
                        next.delivered_count[idx] = next.delivered_count[idx].saturating_add(1);
                    }
                }
                Action::ChildExit => {
                    next.phase = Phase::ChildExited;
                    for req in &mut next.reqs {
                        if *req == ReqState::Queued {
                            *req = ReqState::Refused;
                        }
                    }
                }
                Action::ProcessCrash => {
                    next.phase = Phase::ProcessCrashed;
                    for req in &mut next.reqs {
                        if *req == ReqState::Queued {
                            *req = ReqState::Unknown;
                        }
                    }
                }
            }
            next
        }

        fn check_invariants(&self, state: &Self::State) -> Result<(), String> {
            if state.delivered_after_exit {
                return Err("delivered after child exit or crash".into());
            }
            for idx in 0..2 {
                if state.delivered_count[idx] > 1 {
                    return Err(format!("request {idx} delivered more than once"));
                }
                if !state.hook_registered
                    && (state.delivered_count[idx] > 0
                        || matches!(state.reqs[idx], ReqState::Queued | ReqState::Delivered))
                {
                    return Err(format!(
                        "request {idx} queued/delivered without registered hook"
                    ));
                }
            }
            Ok(())
        }

        fn check_terminal_liveness(&self, state: &Self::State) -> Result<(), String> {
            if state.reqs.contains(&ReqState::Queued) {
                return Err("terminal state retained unresolved Queued steer request".into());
            }
            Ok(())
        }
    }

    let report = explore_bfs(&AsyncSteerModel, 10_000).expect("async steer model holds");
    assert!(report.terminal_states > 0);
}

#[test]
fn formal_model_check_parent_retirement_safety() {
    use morino_domain::session::{
        event::SessionEvent,
        projection::ConversationState,
        subagents::{
            HostMonitorKind, HostMonitorState, STATUS_KIND, SessionLiveness, SubagentCaps,
            SubagentEvent, SubagentHostStep, SubagentNode, SubagentNodeKind, SubagentOmitted,
            SubagentSnapshot, SubagentState,
        },
    };

    const STATES: [SubagentState; 8] = [
        SubagentState::Queued,
        SubagentState::Running,
        SubagentState::Complete,
        SubagentState::Failed,
        SubagentState::Partial,
        SubagentState::Paused,
        SubagentState::Stopped,
        SubagentState::Rejected,
    ];
    const HOST_STATES: [HostMonitorState; 5] = [
        HostMonitorState::Pending,
        HostMonitorState::Running,
        HostMonitorState::Done,
        HostMonitorState::Cancelled,
        HostMonitorState::Error,
    ];

    let mut checked = 0usize;
    for child_state in STATES {
        for host_state in HOST_STATES {
            for nested in [false, true] {
                for omitted_mask in 0..8u8 {
                    let omitted_runs = u64::from(omitted_mask & 1 != 0);
                    let omitted_children = u64::from(omitted_mask & 2 != 0);
                    let byte_limit_exceeded = omitted_mask & 4 != 0;
                    let any_omitted = omitted_mask != 0;
                    let child_active =
                        matches!(child_state, SubagentState::Queued | SubagentState::Running);
                    let host_active = matches!(
                        host_state,
                        HostMonitorState::Pending | HostMonitorState::Running
                    );

                    let leaf = SubagentNode {
                        id: "leaf".into(),
                        observation_target: None,
                        kind: SubagentNodeKind::HostStep,
                        label: "leaf".into(),
                        state: child_state,
                        started_at: None,
                        updated_at: None,
                        ended_at: None,
                        activity: None,
                        host_step: Some(SubagentHostStep {
                            kind: HostMonitorKind::Command,
                            provider: None,
                            role: None,
                            state: host_state,
                            verdict: None,
                            reason_code: None,
                            detail: None,
                            target: None,
                            stale: None,
                            report: None,
                        }),
                        children: Vec::new(),
                    };
                    let root = if nested {
                        SubagentNode {
                            id: "outer".into(),
                            observation_target: None,
                            kind: SubagentNodeKind::Workflow,
                            label: "outer".into(),
                            state: SubagentState::Complete,
                            started_at: None,
                            updated_at: None,
                            ended_at: None,
                            activity: None,
                            host_step: None,
                            children: vec![leaf],
                        }
                    } else {
                        leaf
                    };
                    let snapshot = SubagentSnapshot {
                        kind: STATUS_KIND.into(),
                        observation_companion: None,
                        version: 1,
                        generated_at: 1.0,
                        caps: SubagentCaps {
                            max_runs: 20,
                            max_children_per_node: 8,
                            max_depth: 3,
                            max_string_length: 160,
                            max_serialized_bytes: 32768,
                        },
                        omitted: SubagentOmitted {
                            runs: omitted_runs,
                            children: omitted_children,
                            byte_limit_exceeded,
                        },
                        runs: vec![root],
                    };
                    let expected_block = child_active || host_active || any_omitted;
                    assert_eq!(snapshot.blocks_parent_retirement(), expected_block);

                    for active in [false, true] {
                        for registered in [false, true] {
                            let mut conv = ConversationState::default();
                            conv.apply(SessionEvent::Subagents(SubagentEvent::Snapshot(Some(
                                Box::new(snapshot.clone()),
                            ))));
                            conv.apply(SessionEvent::SessionLiveness(SessionLiveness {
                                active,
                                subagents_registered: registered,
                            }));
                            if active {
                                assert!(
                                    conv.blocks_archive(),
                                    "active provider must block archive"
                                );
                            } else if registered {
                                assert!(
                                    !conv.blocks_archive(),
                                    "registered quiescent provider settles archive hold"
                                );
                            } else {
                                assert_eq!(
                                    conv.blocks_archive(),
                                    expected_block,
                                    "absent provider must preserve snapshot retirement decision"
                                );
                            }
                            assert_eq!(
                                conv.requires_close_confirmation(),
                                active || expected_block
                            );
                            checked += 1;
                        }
                    }
                }
            }
        }
    }
    assert_eq!(checked, 8 * 5 * 2 * 8 * 4);
}

#[test]
fn stateful_property_test_subagent_trace_oracle() {
    use morino_agent_protocol::{
        SubagentAction, SubagentCapabilities,
        verify::{SubagentTraceOracle, run_stateful_model},
    };
    use morino_domain::session::subagents::{
        SubagentInspectionRequest, SubagentState,
        observation::{
            ControlDeliveryState, OBSERVATION_CONTROL_KIND, OBSERVATION_INSPECTION_KIND,
            OBSERVATION_KIND, ObservationControlReceipt, ObservationCoverage, ObservationEvent,
            ObservationField, ObservationFields, ObservationFreshness, ObservationIdentity,
            ObservationInspectReply, ObservationInspectRequest, ObservationInspection,
            ObservationNode, ObservationNodeKind, ObservationOmitted, ObservationSnapshot,
            ObservationSteerRequest, ObservationTarget, ObservationTruncated,
        },
    };

    let make_id = |owner: &str, run: &str, node: &str| ObservationIdentity {
        owner_session_uuid: owner.into(),
        provider_id: "provider".into(),
        run_id: run.into(),
        node_id: node.into(),
    };
    let make_snapshot = |owner: &str, epoch: &str, revision: u64, omitted: u64, complete: bool| {
        ObservationEvent::Snapshot(Some(Box::new(ObservationSnapshot {
            kind: OBSERVATION_KIND.into(),
            inventory_mode: None,
            version: 1,
            owner_session_uuid: owner.into(),
            epoch: epoch.into(),
            revision,
            coverage: ObservationCoverage {
                complete,
                modes: Vec::new(),
                limitations: Vec::new(),
            },
            roots: vec![ObservationNode {
                identity: make_id(owner, "run-1", "node-1"),
                parent: None,
                kind: ObservationNodeKind::Agent,
                label: "child".into(),
                state: SubagentState::Running,
                mode: None,
                execution: None,
                detached: false,
                workflow_key: None,
                predecessor: None,
                context: None,
                runner: None,
                freshness: Some(ObservationFreshness::Live),
                controls: None,
                started_at: None,
                updated_at: None,
                ended_at: None,
                activity: None,
                host_step: None,
                children: Vec::new(),
            }],
            active_executions: 1,
            omitted: ObservationOmitted {
                roots: omitted,
                nodes: 0,
                history: 0,
            },
            history_error: None,
        })))
    };

    #[derive(Clone, Debug)]
    enum Op {
        Snapshot {
            epoch: u8,
            revision: u64,
            omitted: bool,
        },
        Disconnect,
        ForeignSnapshot,
        Inspect {
            req: u8,
            epoch: u8,
        },
        Receipt {
            req: u8,
            epoch: u8,
            delivery: ControlDeliveryState,
        },
    }

    let caps = AgentCapabilities::none()
        .with(Capability::SubagentEvents)
        .with(Capability::SubagentControl);
    let executed = run_stateful_model(
        0..64,
        40,
        |rng, _| match rng.gen_range(5) {
            0 => Op::Snapshot {
                epoch: rng.gen_range(2) as u8,
                revision: (rng.gen_range(5) + 1) as u64,
                omitted: rng.gen_bool(),
            },
            1 => Op::Disconnect,
            2 => Op::ForeignSnapshot,
            3 => Op::Inspect {
                req: rng.gen_range(3) as u8,
                epoch: rng.gen_range(2) as u8,
            },
            _ => Op::Receipt {
                req: rng.gen_range(3) as u8,
                epoch: rng.gen_range(2) as u8,
                delivery: match rng.gen_range(4) {
                    0 => ControlDeliveryState::Queued,
                    1 => ControlDeliveryState::Delivered,
                    2 => ControlDeliveryState::Refused,
                    _ => ControlDeliveryState::Unknown,
                },
            },
        },
        |ops| {
            let mut oracle = SubagentTraceOracle::new(caps);
            oracle
                .record_discovered(SubagentCapabilities {
                    refresh: true,
                    inspect: true,
                    steer: true,
                })
                .map_err(|e| e.to_string())?;
            let mut terminal: std::collections::HashMap<(u8, u8), ControlDeliveryState> =
                std::collections::HashMap::new();
            for op in ops {
                match *op {
                    Op::Snapshot {
                        epoch,
                        revision,
                        omitted,
                    } => {
                        let event = make_snapshot(
                            "owner-a",
                            if epoch == 0 { "e1" } else { "e2" },
                            revision,
                            u64::from(omitted),
                            !omitted,
                        );
                        oracle
                            .record_observation(&event)
                            .map_err(|e| e.to_string())?;
                    }
                    Op::Disconnect => {
                        oracle
                            .record_observation(&ObservationEvent::Snapshot(None))
                            .map_err(|e| e.to_string())?;
                    }
                    Op::ForeignSnapshot => {
                        let event = make_snapshot("owner-b", "e9", 99, 0, true);
                        oracle
                            .record_observation(&event)
                            .map_err(|e| e.to_string())?;
                    }
                    Op::Inspect { req, epoch } => {
                        let ep = if epoch == 0 { "e1" } else { "e2" };
                        let req_id = format!("insp-{req}");
                        let target = ObservationTarget {
                            identity: make_id("owner-a", "run-1", "node-1"),
                            epoch: ep.into(),
                        };
                        let action = SubagentAction::Inspect(
                            SubagentInspectionRequest::Observation(ObservationInspectRequest {
                                request_id: req_id.clone(),
                                target: target.clone(),
                                limit: 5,
                            }),
                        );
                        oracle
                            .record_action_attempt(&action, Ok(()))
                            .map_err(|e| e.to_string())?;
                        let event =
                            ObservationEvent::Inspection(Some(Box::new(ObservationInspection {
                                history: None,
                                reply: ObservationInspectReply {
                                    stream: None,
                                    history: None,
                                    producer: None,
                                    kind: OBSERVATION_INSPECTION_KIND.into(),
                                    version: 1,
                                    request_id: req_id,
                                    target,
                                    revision: 1,
                                    node_kind: Some(ObservationNodeKind::Agent),
                                    label: None,
                                    status: Some(SubagentState::Running),
                                    execution_error: None,
                                    host_step: None,
                                    task: None,
                                    messages: Vec::new(),
                                    transcript: None,
                                    final_output: None,
                                    fields: ObservationFields {
                                        task: ObservationField::Absent,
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
                                },
                                source: "{}".into(),
                            })));
                        oracle
                            .record_observation(&event)
                            .map_err(|e| e.to_string())?;
                    }
                    Op::Receipt {
                        req,
                        epoch,
                        delivery,
                    } => {
                        let key = (epoch, req);
                        let state = *terminal.get(&key).unwrap_or(&delivery);
                        if state.is_terminal() {
                            terminal.insert(key, state);
                        }
                        let ep = if epoch == 0 { "e1" } else { "e2" };
                        let event =
                            ObservationEvent::Control(Some(Box::new(ObservationControlReceipt {
                                kind: OBSERVATION_CONTROL_KIND.into(),
                                version: 1,
                                request_id: format!("ctrl-{req}"),
                                target: ObservationTarget {
                                    identity: make_id("owner-a", "run-1", "node-1"),
                                    epoch: ep.into(),
                                },
                                state,
                                reason: None,
                            })));
                        oracle
                            .record_observation(&event)
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
            Ok(())
        },
    )
    .expect("valid oracle traces must pass");
    assert_eq!(executed, 64);

    // Negative checks: ensure the oracle actually rejects every class of violation.
    let mut no_control = SubagentTraceOracle::new(AgentCapabilities::none());
    assert_eq!(
        no_control
            .record_discovered(SubagentCapabilities {
                refresh: false,
                inspect: false,
                steer: true,
            })
            .unwrap_err()
            .invariant,
        "capability_soundness"
    );
    let steer_action = SubagentAction::Steer(ObservationSteerRequest {
        request_id: "s-1".into(),
        target: ObservationTarget {
            identity: make_id("owner-a", "run-1", "node-1"),
            epoch: "e1".into(),
        },
        message: "go".into(),
        receipt_only: false,
    });
    assert_eq!(
        no_control
            .record_action_attempt(&steer_action, Ok(()))
            .unwrap_err()
            .invariant,
        "capability_soundness"
    );

    let mut dup_oracle = SubagentTraceOracle::new(caps);
    let ObservationEvent::Snapshot(Some(mut dup_snap)) = make_snapshot("owner-a", "e1", 1, 0, true)
    else {
        unreachable!()
    };
    let copy_node = dup_snap.roots[0].clone();
    dup_snap.roots.push(copy_node);
    assert_eq!(
        dup_oracle
            .record_observation(&ObservationEvent::Snapshot(Some(dup_snap)))
            .unwrap_err()
            .invariant,
        "unique_node_identity"
    );

    let mut coverage_oracle = SubagentTraceOracle::new(caps);
    assert_eq!(
        coverage_oracle
            .record_observation(&make_snapshot("owner-a", "e1", 1, 1, true))
            .unwrap_err()
            .invariant,
        "coverage_honesty"
    );

    let mut receipt_oracle = SubagentTraceOracle::new(caps);
    receipt_oracle
        .record_observation(&make_snapshot("owner-a", "e1", 1, 0, true))
        .unwrap();
    let receipt = |state| {
        ObservationEvent::Control(Some(Box::new(ObservationControlReceipt {
            kind: OBSERVATION_CONTROL_KIND.into(),
            version: 1,
            request_id: "req-1".into(),
            target: ObservationTarget {
                identity: make_id("owner-a", "run-1", "node-1"),
                epoch: "e1".into(),
            },
            state,
            reason: None,
        })))
    };
    receipt_oracle
        .record_observation(&receipt(ControlDeliveryState::Queued))
        .unwrap();
    assert_eq!(
        receipt_oracle.record_process_exit().unwrap_err().invariant,
        "steer_liveness_on_exit"
    );
    receipt_oracle
        .record_observation(&receipt(ControlDeliveryState::Delivered))
        .unwrap();
    assert_eq!(
        receipt_oracle
            .record_observation(&receipt(ControlDeliveryState::Queued))
            .unwrap_err()
            .invariant,
        "control_receipt_monotonicity"
    );
    assert_eq!(
        receipt_oracle
            .record_observation(&receipt(ControlDeliveryState::Refused))
            .unwrap_err()
            .invariant,
        "control_receipt_monotonicity"
    );
}

#[test]
fn formal_model_check_queue_dispatch_gate_and_custody() {
    use morino_agent_protocol::{
        QueueDispatchGate,
        verify::{StateModel, explore_bfs},
    };

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum QueueItem {
        Unsent,
        Dispatched,
        UnknownDelivery,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct GateState {
        attached_rev: Option<u64>,
        target_rev: Option<u64>,
        ready: bool,
        held: bool,
        paused: bool,
        turn_active: bool,
        item: QueueItem,
        dispatch_count: u8,
        replayed_unknown: bool,
        dispatched_without_auth: bool,
    }

    #[derive(Clone, Debug)]
    enum Action {
        SetAuthority(Option<u64>, bool),
        SetTargetRev(Option<u64>),
        AcquireHold,
        ReleaseHold,
        TurnEnd,
        Cancel,
        TransportFail,
        ExplicitResume,
        TryDispatch,
    }

    struct GateModel;

    impl StateModel for GateModel {
        type State = GateState;
        type Action = Action;

        fn init_states(&self) -> Vec<Self::State> {
            vec![GateState {
                attached_rev: None,
                target_rev: Some(1),
                ready: false,
                held: false,
                paused: false,
                turn_active: true,
                item: QueueItem::Unsent,
                dispatch_count: 0,
                replayed_unknown: false,
                dispatched_without_auth: false,
            }]
        }

        fn actions(&self, state: &Self::State) -> Vec<Self::Action> {
            if matches!(
                state.item,
                QueueItem::Dispatched | QueueItem::UnknownDelivery
            ) && !state.turn_active
            {
                return Vec::new();
            }
            vec![
                Action::SetAuthority(None, false),
                Action::SetAuthority(None, true),
                Action::SetAuthority(Some(1), true),
                Action::SetAuthority(Some(2), true),
                Action::SetTargetRev(None),
                Action::SetTargetRev(Some(1)),
                Action::SetTargetRev(Some(2)),
                Action::AcquireHold,
                Action::ReleaseHold,
                Action::TurnEnd,
                Action::Cancel,
                Action::TransportFail,
                Action::ExplicitResume,
                Action::TryDispatch,
            ]
        }

        fn step(&self, state: &Self::State, action: &Self::Action) -> Self::State {
            let mut next = state.clone();
            match *action {
                Action::SetAuthority(rev, ready) => {
                    next.attached_rev = rev;
                    next.ready = ready;
                }
                Action::SetTargetRev(rev) => {
                    next.target_rev = rev;
                }
                Action::AcquireHold => next.held = true,
                Action::ReleaseHold => next.held = false,
                Action::TurnEnd => next.turn_active = false,
                Action::Cancel => {
                    next.paused = true;
                    next.turn_active = false;
                }
                Action::TransportFail => {
                    next.paused = true;
                    next.turn_active = false;
                    if next.item == QueueItem::Unsent {
                        next.item = QueueItem::UnknownDelivery;
                    }
                }
                Action::ExplicitResume => {
                    if next.item == QueueItem::Unsent {
                        next.paused = false;
                    }
                }
                Action::TryDispatch => {
                    let gate = QueueDispatchGate::default();
                    gate.set_authority(next.attached_rev, next.ready);
                    let authorized = if let Some(rev) = next.target_rev {
                        gate.with_ready(rev, || true).is_some()
                    } else {
                        gate.with_selection(None, || true).is_some()
                    };
                    if authorized && !next.held && !next.paused && !next.turn_active {
                        match next.item {
                            QueueItem::Unsent => {
                                if !next.ready || next.attached_rev != next.target_rev {
                                    next.dispatched_without_auth = true;
                                }
                                next.item = QueueItem::Dispatched;
                                next.dispatch_count = next.dispatch_count.saturating_add(1);
                                next.turn_active = true;
                            }
                            QueueItem::UnknownDelivery => {
                                next.replayed_unknown = true;
                            }
                            QueueItem::Dispatched => {}
                        }
                    }
                }
            }
            next
        }

        fn check_invariants(&self, state: &Self::State) -> Result<(), String> {
            if state.replayed_unknown {
                return Err("UnknownDelivery prompt was replayed".into());
            }
            if state.dispatched_without_auth {
                return Err("prompt dispatched without matching gate authority".into());
            }
            if state.dispatch_count > 1 {
                return Err("prompt dispatched more than once".into());
            }
            Ok(())
        }
    }

    let report = explore_bfs(&GateModel, 25_000).expect("queue dispatch gate model holds");
    assert!(report.states_explored >= 100 && report.terminal_states > 0);

    // Liveness check on the deterministic happy path using the real gate & hold.
    let gate = QueueDispatchGate::default();
    assert_eq!(gate.with_ready(1, || true), None);
    let released = Arc::new(Mutex::new(false));
    let flag = Arc::clone(&released);
    let hold = morino_agent_protocol::QueueDispatchHold::new(move || {
        *flag.lock().unwrap() = true;
    });
    gate.set_authority(Some(1), true);
    drop(hold);
    assert!(*released.lock().unwrap());
    assert_eq!(gate.with_ready(1, || true), Some(true));
}

#[test]
fn formal_model_check_session_lifecycle_and_generation_isolation() {
    use morino_agent_protocol::{
        AgentStatus,
        verify::{StateModel, explore_bfs},
    };

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct LifecycleState {
        generation: u64,
        status: u8, // 0=NotRunning, 1=Running, 2=Stopping
        pending_exit: bool,
        pending_cleanup: bool,
        exited_emitted_for_current: bool,
        post_exit_event_emitted: bool,
        gen_regressed: bool,
    }

    #[derive(Clone, Debug)]
    enum Action {
        Start,
        EmitEvent,
        Stop,
        Crash,
        EmitExited,
        CleanupComplete,
    }

    struct LifecycleModel;

    impl StateModel for LifecycleModel {
        type State = LifecycleState;
        type Action = Action;

        fn init_states(&self) -> Vec<Self::State> {
            vec![LifecycleState {
                generation: 0,
                status: 0,
                pending_exit: false,
                pending_cleanup: false,
                exited_emitted_for_current: false,
                post_exit_event_emitted: false,
                gen_regressed: false,
            }]
        }

        fn actions(&self, state: &Self::State) -> Vec<Self::Action> {
            let mut out = Vec::new();
            match state.status {
                0 if !state.pending_exit && !state.pending_cleanup && state.generation < 3 => {
                    out.push(Action::Start);
                }
                1 => {
                    out.push(Action::EmitEvent);
                    out.push(Action::Stop);
                    out.push(Action::Crash);
                }
                2 => {
                    if state.pending_exit {
                        out.push(Action::EmitExited);
                    }
                    if state.pending_cleanup {
                        out.push(Action::CleanupComplete);
                    }
                }
                _ => {}
            }
            out
        }

        fn step(&self, state: &Self::State, action: &Self::Action) -> Self::State {
            let mut next = state.clone();
            match action {
                Action::Start => {
                    let prev = next.generation;
                    let bumped = prev + 1;
                    if bumped <= prev {
                        next.gen_regressed = true;
                    }
                    next.generation = bumped;
                    next.status = 1;
                    next.pending_exit = true;
                    next.pending_cleanup = true;
                    next.exited_emitted_for_current = false;
                    let status = AgentStatus::Running { generation: bumped };
                    assert!(status.is_running());
                }
                Action::EmitEvent => {
                    if next.exited_emitted_for_current {
                        next.post_exit_event_emitted = true;
                    }
                }
                Action::Stop | Action::Crash => {
                    next.status = 2;
                    let status = AgentStatus::Stopping {
                        generation: next.generation,
                    };
                    assert!(!status.is_running());
                }
                Action::EmitExited => {
                    next.pending_exit = false;
                    next.exited_emitted_for_current = true;
                    if !next.pending_cleanup {
                        next.status = 0;
                    }
                }
                Action::CleanupComplete => {
                    next.pending_cleanup = false;
                    if !next.pending_exit {
                        next.status = 0;
                    }
                }
            }
            next
        }

        fn check_invariants(&self, state: &Self::State) -> Result<(), String> {
            if state.gen_regressed {
                return Err("generation failed to strictly increase".into());
            }
            if state.post_exit_event_emitted {
                return Err("event emitted after Exited for the same generation".into());
            }
            if state.status == 0 && (state.pending_exit || state.pending_cleanup) {
                return Err("NotRunning reported while exit or cleanup pending".into());
            }
            Ok(())
        }

        fn check_terminal_liveness(&self, state: &Self::State) -> Result<(), String> {
            if state.pending_exit || state.pending_cleanup {
                return Err("terminal lifecycle state left pending exit or cleanup".into());
            }
            Ok(())
        }
    }

    let report = explore_bfs(&LifecycleModel, 1_000).expect("session lifecycle model holds");
    assert!(report.terminal_states > 0);
}

#[test]
fn formal_model_check_turn_cancellation_and_approvals_fail_closed() {
    use morino_agent_protocol::verify::{StateModel, explore_bfs};

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum Slot {
        Empty,
        Pending(u8), // consumer epoch at request time
        Approved,
        Denied,
        Cancelled,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct ApprovalState {
        turn: u8, // 1 or 2
        turn_active: bool,
        abort_admitted: bool,
        consumer: Option<u8>,
        slots: [Slot; 2],
        approved_without_consumer: bool,
        leaked_cancel_to_next_turn: bool,
    }

    #[derive(Clone, Debug)]
    enum Action {
        SetConsumer(Option<u8>),
        Request(usize),
        Approve(usize),
        Deny(usize),
        Timeout(usize),
        AdmitAbort,
        EndTurn,
        StartTurn2,
    }

    struct ApprovalModel;

    impl StateModel for ApprovalModel {
        type State = ApprovalState;
        type Action = Action;

        fn init_states(&self) -> Vec<Self::State> {
            vec![ApprovalState {
                turn: 1,
                turn_active: true,
                abort_admitted: false,
                consumer: Some(1),
                slots: [Slot::Empty, Slot::Empty],
                approved_without_consumer: false,
                leaked_cancel_to_next_turn: false,
            }]
        }

        fn actions(&self, state: &Self::State) -> Vec<Self::Action> {
            if !state.turn_active {
                if state.turn == 1 {
                    return vec![Action::StartTurn2];
                }
                return Vec::new();
            }
            let mut out = vec![
                Action::SetConsumer(None),
                Action::SetConsumer(Some(2)),
                Action::AdmitAbort,
                Action::EndTurn,
            ];
            for idx in 0..2 {
                match state.slots[idx] {
                    Slot::Empty => out.push(Action::Request(idx)),
                    Slot::Pending(_) => {
                        out.push(Action::Approve(idx));
                        out.push(Action::Deny(idx));
                        out.push(Action::Timeout(idx));
                    }
                    _ => {}
                }
            }
            out
        }

        fn step(&self, state: &Self::State, action: &Self::Action) -> Self::State {
            let mut next = state.clone();
            match *action {
                Action::SetConsumer(epoch) => {
                    next.consumer = epoch;
                    for slot in &mut next.slots {
                        if let Slot::Pending(bound) = *slot
                            && next.consumer != Some(bound)
                        {
                            *slot = Slot::Cancelled;
                        }
                    }
                }
                Action::Request(idx) => {
                    next.slots[idx] = match next.consumer {
                        Some(epoch) if !next.abort_admitted => Slot::Pending(epoch),
                        _ => Slot::Cancelled,
                    };
                }
                Action::Approve(idx) => {
                    if let Slot::Pending(bound) = next.slots[idx] {
                        if next.consumer != Some(bound) {
                            next.approved_without_consumer = true;
                        } else {
                            next.slots[idx] = Slot::Approved;
                        }
                    }
                }
                Action::Deny(idx) => {
                    if matches!(next.slots[idx], Slot::Pending(_)) {
                        next.slots[idx] = Slot::Denied;
                    }
                }
                Action::Timeout(idx) => {
                    if matches!(next.slots[idx], Slot::Pending(_)) {
                        next.slots[idx] = Slot::Cancelled;
                    }
                }
                Action::AdmitAbort => {
                    next.abort_admitted = true;
                    for slot in &mut next.slots {
                        if matches!(*slot, Slot::Pending(_)) {
                            *slot = Slot::Cancelled;
                        }
                    }
                }
                Action::EndTurn => {
                    next.turn_active = false;
                    for slot in &mut next.slots {
                        if matches!(*slot, Slot::Pending(_)) {
                            *slot = Slot::Cancelled;
                        }
                    }
                }
                Action::StartTurn2 => {
                    next.turn = 2;
                    next.turn_active = true;
                    next.abort_admitted = false;
                    next.slots = [Slot::Empty, Slot::Empty];
                    if next.abort_admitted {
                        next.leaked_cancel_to_next_turn = true;
                    }
                }
            }
            next
        }

        fn check_invariants(&self, state: &Self::State) -> Result<(), String> {
            if state.approved_without_consumer {
                return Err("approval succeeded without matching consumer epoch".into());
            }
            if state.leaked_cancel_to_next_turn {
                return Err("cancellation leaked into next turn".into());
            }
            if !state.turn_active && state.slots.iter().any(|s| matches!(s, Slot::Pending(_))) {
                return Err("pending permission survived turn end".into());
            }
            Ok(())
        }

        fn check_terminal_liveness(&self, state: &Self::State) -> Result<(), String> {
            if state.slots.iter().any(|s| matches!(s, Slot::Pending(_))) {
                return Err("terminal turn state left pending permission".into());
            }
            Ok(())
        }
    }

    let report = explore_bfs(&ApprovalModel, 25_000).expect("approval fail-closed model holds");
    assert!(report.terminal_states > 0);
}

#[test]
fn formal_model_check_auto_approve_option_selection_exhaustive() {
    use morino_agent_protocol::select_auto_approve_in;
    use morino_domain::session::permission::{
        PermissionOption, PermissionOptionKind, PermissionRequest,
    };

    const KINDS: [PermissionOptionKind; 4] = [
        PermissionOptionKind::AllowOnce,
        PermissionOptionKind::AllowAlways,
        PermissionOptionKind::RejectOnce,
        PermissionOptionKind::RejectAlways,
    ];

    fn check_sequence(seq: &[PermissionOptionKind]) {
        let options: Vec<PermissionOption> = seq
            .iter()
            .enumerate()
            .map(|(i, kind)| PermissionOption::new(format!("opt-{i}"), format!("Opt {i}"), *kind))
            .collect();
        let request =
            PermissionRequest::new("req-1".into(), "tool".into(), "Title".into(), options);
        let picked = select_auto_approve_option(&request);
        let expected_index = seq
            .iter()
            .position(|kind| *kind == PermissionOptionKind::AllowOnce)
            .or_else(|| {
                seq.iter()
                    .position(|kind| *kind == PermissionOptionKind::AllowAlways)
            });
        assert_eq!(
            picked.map(|option| option.id.clone()),
            expected_index.map(|i| format!("opt-{i}")),
            "mismatch for {seq:?}"
        );
        let raw_picked = select_auto_approve_in(seq, |kind| Some(*kind));
        assert_eq!(
            raw_picked.copied(),
            expected_index.map(|i| seq[i]),
            "select_auto_approve_in mismatch for {seq:?}"
        );
    }

    let mut checked = 0usize;
    let mut stack = Vec::new();
    for len in 1..=4 {
        fn visit(
            kinds: &[PermissionOptionKind; 4],
            target: usize,
            stack: &mut Vec<PermissionOptionKind>,
            checked: &mut usize,
            f: &impl Fn(&[PermissionOptionKind]),
        ) {
            if stack.len() == target {
                f(stack);
                *checked += 1;
                return;
            }
            for kind in kinds {
                stack.push(*kind);
                visit(kinds, target, stack, checked, f);
                stack.pop();
            }
        }
        visit(&KINDS, len, &mut stack, &mut checked, &check_sequence);
    }
    assert_eq!(checked, 4 + 16 + 64 + 256);
}

#[test]
fn formal_model_check_history_pagination_and_continuity() {
    use morino_agent_protocol::{
        HistoryCursorScope, HistoryPage, HistoryPageError, HistoryPageLimits, HistoryPageSource,
        verify::verify_history_page_source,
    };
    use morino_domain::session::history::{EntryMeta, SessionEntry, SessionEntryKind};

    struct VecHistorySource {
        scope: HistoryCursorScope,
        entries: Vec<SessionEntry>,
        accept_foreign: bool,
        unstable_flip: bool,
        over_limit: bool,
    }

    impl HistoryPageSource for VecHistorySource {
        fn read(
            &mut self,
            before: Option<&morino_agent_protocol::HistoryContinuation>,
            limits: HistoryPageLimits,
        ) -> Result<HistoryPage, HistoryPageError> {
            let end = match before {
                None => self.entries.len(),
                Some(token) => match self.scope.resolve(token) {
                    Ok(bytes) => {
                        let raw: [u8; 8] = bytes
                            .try_into()
                            .map_err(|_| HistoryPageError::InvalidContinuation)?;
                        usize::try_from(u64::from_le_bytes(raw))
                            .map_err(|_| HistoryPageError::InvalidContinuation)?
                    }
                    Err(HistoryPageError::ForeignContinuation) if self.accept_foreign => {
                        self.entries.len()
                    }
                    Err(err) => return Err(err),
                },
            };
            let take = if self.over_limit {
                limits.max_entries() + 1
            } else {
                limits.max_entries()
            };
            let start = end.saturating_sub(take);
            let mut slice = self.entries[start..end].to_vec();
            if self.unstable_flip {
                self.unstable_flip = false;
                slice.pop();
            }
            let next_older = if start > 0 {
                Some(self.scope.continuation(&(start as u64).to_le_bytes())?)
            } else {
                None
            };
            Ok(HistoryPage::new(
                slice,
                next_older,
                end - start,
                end - start,
            ))
        }
    }

    let make_entries = |count: usize| -> Vec<SessionEntry> {
        (0..count)
            .map(|i| SessionEntry {
                meta: EntryMeta::without_raw(Some(format!("e-{i}")), None, None),
                kind: SessionEntryKind::Unknown { entry_type: None },
            })
            .collect()
    };

    for total in [0usize, 1, 5, 12] {
        let entries = make_entries(total);
        for limit in [1usize, 2, 5, 20] {
            let mut source = VecHistorySource {
                scope: HistoryCursorScope::new(),
                entries: entries.clone(),
                accept_foreign: false,
                unstable_flip: false,
                over_limit: false,
            };
            let collected =
                verify_history_page_source(&mut source, HistoryPageLimits::new(limit).unwrap(), 32)
                    .expect("valid pagination holds");
            let expected: Vec<Option<String>> = entries.iter().map(|e| e.meta.id.clone()).collect();
            let actual: Vec<Option<String>> = collected.iter().map(|e| e.meta.id.clone()).collect();
            assert_eq!(actual, expected, "total={total}, limit={limit}");
        }
    }

    // Negative checks.
    let mut bad_foreign = VecHistorySource {
        scope: HistoryCursorScope::new(),
        entries: make_entries(3),
        accept_foreign: true,
        unstable_flip: false,
        over_limit: false,
    };
    assert_eq!(
        verify_history_page_source(&mut bad_foreign, HistoryPageLimits::new(2).unwrap(), 5)
            .unwrap_err()
            .invariant,
        "history_foreign_cursor_isolation"
    );

    let mut bad_unstable = VecHistorySource {
        scope: HistoryCursorScope::new(),
        entries: make_entries(3),
        accept_foreign: false,
        unstable_flip: true,
        over_limit: false,
    };
    assert_eq!(
        verify_history_page_source(&mut bad_unstable, HistoryPageLimits::new(2).unwrap(), 5)
            .unwrap_err()
            .invariant,
        "history_page_stability"
    );

    let mut bad_limit = VecHistorySource {
        scope: HistoryCursorScope::new(),
        entries: make_entries(3),
        accept_foreign: false,
        unstable_flip: false,
        over_limit: true,
    };
    assert_eq!(
        verify_history_page_source(&mut bad_limit, HistoryPageLimits::new(1).unwrap(), 5)
            .unwrap_err()
            .invariant,
        "history_page_entry_limit"
    );
}

#[test]
fn stateful_property_test_whole_protocol_oracle() {
    use morino_agent_protocol::{
        NativeSessionIdentity, ObservationOrigin, SessionRecoverySupport,
        observation::ObservationProducer,
        verify::{ProtocolTraceOracle, run_stateful_model},
    };
    use morino_domain::session::{
        activity::ActivityState,
        event::SessionEvent,
        permission::{PermissionOption, PermissionOptionKind, PermissionRequest},
        subagents::{
            SubagentEvent,
            observation::{
                OBSERVATION_KIND, ObservationCoverage, ObservationEvent, ObservationOmitted,
                ObservationSnapshot,
            },
        },
    };

    let caps = AgentCapabilities::none()
        .with(Capability::ToolEvents)
        .with(Capability::Approvals)
        .with(Capability::SubagentEvents)
        .with(Capability::SubagentControl)
        .with(Capability::SavedHistory);

    let session = SessionId::new("s-oracle");
    let producer = ObservationProducer::default();
    let envelope = |generation: u64, kind: AgentEvent| AgentEnvelope {
        session_id: session.clone(),
        generation,
        observation: producer.observe(ObservationOrigin::Synthetic),
        kind,
    };

    #[derive(Clone, Debug)]
    enum Op {
        ToolStart(u8),
        ToolEnd(u8),
        PermReq(u8),
        PermSettle(u8),
        SubagentSnapshot(u64),
        UnsupportedCompact,
        Restart,
    }

    let executed = run_stateful_model(
        0..64,
        45,
        |rng, _| match rng.gen_range(7) {
            0 => Op::ToolStart(rng.gen_range(3) as u8),
            1 => Op::ToolEnd(rng.gen_range(3) as u8),
            2 => Op::PermReq(rng.gen_range(3) as u8),
            3 => Op::PermSettle(rng.gen_range(3) as u8),
            4 => Op::SubagentSnapshot((rng.gen_range(4) + 1) as u64),
            5 => Op::UnsupportedCompact,
            _ => Op::Restart,
        },
        |ops| {
            let mut oracle = ProtocolTraceOracle::new(caps);
            let mut generation = 1u64;
            let mut pending_perms = std::collections::HashSet::new();
            let mut active_tools = std::collections::HashSet::new();
            let start = AgentStartResult::new(
                generation,
                NativeSessionIdentity::new(
                    session.clone(),
                    NativeSessionRef::opaque("session", "native-1"),
                ),
            )
            .with_negotiated_recovery(SessionRecoverySupport {
                exact_native_load: true,
                history_replay: false,
                live_reattach: false,
            });
            oracle
                .record_start(&session, &start)
                .map_err(|e| e.to_string())?;

            for op in ops {
                match *op {
                    Op::ToolStart(id) => {
                        let key = format!("t-{id}");
                        if active_tools.insert(key.clone()) {
                            oracle
                                .record_envelope(&envelope(
                                    generation,
                                    AgentEvent::Session(SessionEvent::ToolStart {
                                        tool_call_id: key,
                                        tool_name: "tool".into(),
                                        args: serde_json::json!({}),
                                    }),
                                ))
                                .map_err(|e| e.to_string())?;
                        }
                    }
                    Op::ToolEnd(id) => {
                        let key = format!("t-{id}");
                        active_tools.remove(&key);
                        oracle
                            .record_envelope(&envelope(
                                generation,
                                AgentEvent::Session(SessionEvent::ToolEnd {
                                    state: ActivityState::Succeeded,
                                    tool_call_id: key,
                                    tool_name: "tool".into(),
                                    result: serde_json::json!({}),
                                    is_error: false,
                                    execution_duration: None,
                                    projection: None,
                                }),
                            ))
                            .map_err(|e| e.to_string())?;
                    }
                    Op::PermReq(id) => {
                        let key = format!("p-{id}");
                        if pending_perms.insert(key.clone()) {
                            oracle
                                .record_envelope(&envelope(
                                    generation,
                                    AgentEvent::PermissionRequested(PermissionRequest::new(
                                        key,
                                        "tool".into(),
                                        "Allow".into(),
                                        vec![PermissionOption::new(
                                            "once".into(),
                                            "Allow once".into(),
                                            PermissionOptionKind::AllowOnce,
                                        )],
                                    )),
                                ))
                                .map_err(|e| e.to_string())?;
                        }
                    }
                    Op::PermSettle(id) => {
                        let key = format!("p-{id}");
                        if pending_perms.remove(&key) {
                            oracle
                                .record_envelope(&envelope(
                                    generation,
                                    AgentEvent::PermissionSettled {
                                        request: key,
                                        timed_out: false,
                                    },
                                ))
                                .map_err(|e| e.to_string())?;
                        }
                    }
                    Op::SubagentSnapshot(revision) => {
                        oracle
                            .record_envelope(&envelope(
                                generation,
                                AgentEvent::Session(SessionEvent::Subagents(
                                    SubagentEvent::Observation(ObservationEvent::Snapshot(Some(
                                        Box::new(ObservationSnapshot {
                                            kind: OBSERVATION_KIND.into(),
                                            inventory_mode: None,
                                            version: 1,
                                            owner_session_uuid: "owner-1".into(),
                                            epoch: format!("epoch-{generation}"),
                                            revision,
                                            coverage: ObservationCoverage {
                                                complete: true,
                                                modes: Vec::new(),
                                                limitations: Vec::new(),
                                            },
                                            roots: Vec::new(),
                                            active_executions: 0,
                                            omitted: ObservationOmitted {
                                                roots: 0,
                                                nodes: 0,
                                                history: 0,
                                            },
                                            history_error: None,
                                        }),
                                    ))),
                                )),
                            ))
                            .map_err(|e| e.to_string())?;
                    }
                    Op::UnsupportedCompact => {
                        oracle
                            .record_intent(
                                &SessionIntent::Compact { instructions: None },
                                Err(&AgentCommandError::Unsupported {
                                    capability: Capability::Compaction,
                                }),
                            )
                            .map_err(|e| e.to_string())?;
                    }
                    Op::Restart => {
                        for key in pending_perms.drain() {
                            oracle
                                .record_envelope(&envelope(
                                    generation,
                                    AgentEvent::PermissionSettled {
                                        request: key,
                                        timed_out: false,
                                    },
                                ))
                                .map_err(|e| e.to_string())?;
                        }
                        active_tools.clear();
                        oracle
                            .record_envelope(&envelope(
                                generation,
                                AgentEvent::Exited { code: Some(0) },
                            ))
                            .map_err(|e| e.to_string())?;
                        generation += 1;
                        let start = AgentStartResult::new(
                            generation,
                            NativeSessionIdentity::new(
                                session.clone(),
                                NativeSessionRef::opaque("session", "native-1"),
                            ),
                        );
                        oracle
                            .record_start(&session, &start)
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
            Ok(())
        },
    )
    .expect("valid whole-protocol traces must pass");
    assert_eq!(executed, 64);

    // Negative checks on ProtocolTraceOracle.
    let mut oracle = ProtocolTraceOracle::new(caps);
    let s1 = AgentStartResult::new(
        1,
        NativeSessionIdentity::new(session.clone(), NativeSessionRef::opaque("session", "n1")),
    );
    oracle.record_start(&session, &s1).unwrap();
    assert_eq!(
        oracle.record_start(&session, &s1).unwrap_err().invariant,
        "generation_monotonicity"
    );
    assert_eq!(
        oracle
            .record_intent(
                &SessionIntent::Compact { instructions: None },
                Ok(&Receipt::new("bad")),
            )
            .unwrap_err()
            .invariant,
        "intent_capability_soundness"
    );
    oracle
        .record_envelope(&envelope(
            1,
            AgentEvent::PermissionRequested(PermissionRequest::new(
                "p-leak".into(),
                "tool".into(),
                "Allow".into(),
                Vec::new(),
            )),
        ))
        .unwrap();
    assert_eq!(
        oracle
            .record_envelope(&envelope(
                1,
                AgentEvent::PermissionRequested(PermissionRequest::new(
                    "p-leak".into(),
                    "tool".into(),
                    "Allow".into(),
                    Vec::new(),
                )),
            ))
            .unwrap_err()
            .invariant,
        "duplicate_pending_permission"
    );
    assert_eq!(
        oracle
            .record_envelope(&envelope(1, AgentEvent::Exited { code: Some(0) }))
            .unwrap_err()
            .invariant,
        "unsettled_permissions_on_exit"
    );
    assert_eq!(
        oracle
            .record_envelope(&envelope(1, AgentEvent::Stderr("late".into())))
            .unwrap_err()
            .invariant,
        "post_exit_event"
    );
}

#[test]
fn formal_bfs_live_history_ui_delivery_preserves_order_and_uniqueness() {
    use morino_agent_protocol::{
        SessionSelection, SessionSettingsFacts,
        verify::{StateModel, UiDeliveryOracle, explore_bfs},
    };
    use morino_domain::session::{
        activity::ActivityState,
        conversation::{HistoryApplyMode, TimelineItem},
        event::SessionEvent,
        history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
        message::{ContentBlock, HistoryReconciliation, MessageRole, NormalizedMessage},
        settings::{SessionOption, SessionOptionChange, SessionOptionChoice},
    };
    use serde_json::json;

    const CANONICAL: [&str; 5] = [
        "user-1",
        "Thinking: t1-think",
        "t1-reply",
        "user-2",
        "t2-reply",
    ];

    fn make_live(idx: usize) -> NormalizedMessage {
        let (uuid, role, blocks, stop) = match idx {
            0 => (
                "u1",
                MessageRole::User,
                vec![ContentBlock::Text("user-1".into())],
                None,
            ),
            1 => (
                "t1-th",
                MessageRole::Assistant,
                vec![ContentBlock::Thinking("t1-think".into())],
                None,
            ),
            2 => (
                "t1-tx",
                MessageRole::Assistant,
                vec![ContentBlock::Text("t1-reply".into())],
                None,
            ),
            3 => (
                "u2",
                MessageRole::User,
                vec![ContentBlock::Text("user-2".into())],
                None,
            ),
            4 => (
                "t2-tx",
                MessageRole::Assistant,
                vec![ContentBlock::Text("t2-reply".into())],
                Some("end_turn"),
            ),
            _ => unreachable!(),
        };
        let mut msg = NormalizedMessage::new(role, blocks, json!({"wire": idx, "uuid": uuid}));
        if idx > 0 && idx != 3 {
            msg.source_entry_id = Some(uuid.into());
        }
        msg.state = (idx != 2).then_some(ActivityState::Succeeded);
        msg.stop_reason = stop.map(str::to_owned);
        msg
    }

    fn make_disk_entry(idx: usize) -> SessionEntry {
        let (uuid, parent, role, blocks, stop) = match idx {
            0 => (
                "u1",
                None,
                MessageRole::User,
                vec![ContentBlock::Text("user-1".into())],
                None,
            ),
            1 => (
                "t1-th",
                Some("u1"),
                MessageRole::Assistant,
                vec![ContentBlock::Thinking("t1-think".into())],
                None,
            ),
            2 => (
                "t1-tx",
                Some("t1-th"),
                MessageRole::Assistant,
                vec![ContentBlock::Text("t1-reply".into())],
                Some("end_turn"),
            ),
            3 => (
                "u2",
                Some("t1-tx"),
                MessageRole::User,
                vec![ContentBlock::Text("user-2".into())],
                None,
            ),
            4 => (
                "t2-tx",
                Some("u2"),
                MessageRole::Assistant,
                vec![ContentBlock::Text("t2-reply".into())],
                Some("end_turn"),
            ),
            _ => unreachable!(),
        };
        let mut msg = NormalizedMessage::new(
            role,
            blocks,
            json!({"disk": true, "uuid": uuid, "parentUuid": parent}),
        );
        msg.source_entry_id = Some(uuid.into());
        msg.state = Some(ActivityState::Succeeded);
        msg.stop_reason = stop.map(str::to_owned);
        msg.history_reconciliation = HistoryReconciliation::NormalizedContent;
        SessionEntry {
            meta: EntryMeta::new(
                Some(uuid.into()),
                parent.map(str::to_owned),
                None,
                json!({"id": uuid}),
            ),
            kind: SessionEntryKind::Message(msg),
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct State {
        live: u8,
        disk: u8,
        cursor: u8,
        work_dur: bool,
        reads: u8,
        trace: Vec<Step>,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    enum Step {
        Live(u8),
        WorkDuration,
        Read { full: bool, start: u8, end: u8 },
    }

    #[derive(Clone, Debug)]
    enum Action {
        LiveNext,
        PersistNext,
        WorkDuration,
        ReadIncremental,
        ReadFull,
    }

    impl State {
        fn replay(&self) -> Result<UiDeliveryOracle, String> {
            let mut oracle = UiDeliveryOracle::new();
            for step in &self.trace {
                match *step {
                    Step::Live(idx) => {
                        oracle
                            .record_session_event(&SessionEvent::MessageEnd {
                                message: make_live(idx as usize),
                            })
                            .map_err(|e| e.to_string())?;
                    }
                    Step::WorkDuration => {
                        oracle
                            .record_work_duration(Duration::from_secs(12))
                            .map_err(|e| e.to_string())?;
                    }
                    Step::Read { full, start, end } => {
                        let entries = (start..end)
                            .map(|i| make_disk_entry(i as usize))
                            .collect::<Vec<_>>();
                        let leaf_id = entries.last().and_then(|e| e.meta.id.clone());
                        oracle
                            .record_history_batch(
                                HistoryBatch {
                                    entries,
                                    leaf_id,
                                    usage: None,
                                    hooks: Vec::new(),
                                    hook_retention: None,
                                },
                                if full {
                                    HistoryApplyMode::Full
                                } else {
                                    HistoryApplyMode::Incremental
                                },
                            )
                            .map_err(|e| e.to_string())?;
                        oracle
                            .assert_chronological_subsequence(&CANONICAL)
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
            oracle
                .assert_chronological_subsequence(&CANONICAL)
                .map_err(|e| e.to_string())?;
            Ok(oracle)
        }
    }

    struct DeliveryModel;
    impl StateModel for DeliveryModel {
        type State = State;
        type Action = Action;

        fn init_states(&self) -> Vec<Self::State> {
            vec![State {
                live: 0,
                disk: 0,
                cursor: 0,
                work_dur: false,
                reads: 0,
                trace: Vec::new(),
            }]
        }

        fn actions(&self, s: &Self::State) -> Vec<Self::Action> {
            let mut out = Vec::new();
            if s.live < 5 {
                out.push(Action::LiveNext);
            }
            if s.disk < s.live {
                out.push(Action::PersistNext);
            }
            if s.live == 3 && !s.work_dur {
                out.push(Action::WorkDuration);
            }
            if s.cursor < s.disk && s.reads < 2 {
                out.push(Action::ReadIncremental);
                if s.disk == 5 && s.live == 5 {
                    out.push(Action::ReadFull);
                }
            }
            out
        }

        fn step(&self, s: &Self::State, action: &Self::Action) -> Self::State {
            let mut next = s.clone();
            match action {
                Action::LiveNext => {
                    next.trace.push(Step::Live(next.live));
                    next.live += 1;
                }
                Action::PersistNext => {
                    next.disk += 1;
                }
                Action::WorkDuration => {
                    next.work_dur = true;
                    next.trace.push(Step::WorkDuration);
                }
                Action::ReadIncremental => {
                    next.trace.push(Step::Read {
                        full: false,
                        start: next.cursor,
                        end: next.disk,
                    });
                    next.cursor = next.disk;
                    next.reads += 1;
                }
                Action::ReadFull => {
                    next.trace.push(Step::Read {
                        full: true,
                        start: 0,
                        end: next.disk,
                    });
                    next.cursor = next.disk;
                    next.reads += 1;
                }
            }
            next
        }

        fn check_invariants(&self, state: &Self::State) -> Result<(), String> {
            let _ = state.replay()?;
            Ok(())
        }

        fn check_terminal_liveness(&self, state: &Self::State) -> Result<(), String> {
            let oracle = state.replay()?;
            if state.cursor < state.disk {
                return Ok(());
            }
            let live_left = oracle
                .conversation()
                .timeline
                .iter()
                .filter(|item| matches!(item, TimelineItem::Message(_)))
                .count();
            if live_left != 0 {
                return Err(format!(
                    "terminal state left {live_left} un-reconciled live rows"
                ));
            }
            let rendered: Vec<String> = oracle
                .conversation()
                .timeline
                .iter()
                .filter_map(|item| match item {
                    TimelineItem::HistoryMessage(m) => Some(m.plain_text()),
                    _ => None,
                })
                .collect();
            let expected: Vec<String> = CANONICAL.iter().map(|s| (*s).to_owned()).collect();
            if rendered != expected {
                return Err(format!(
                    "terminal order mismatch: {rendered:?} != {expected:?}"
                ));
            }
            Ok(())
        }
    }

    let report = explore_bfs(&DeliveryModel, 20_000)
        .expect("all live/history interleavings preserve UI order and uniqueness");
    assert!(report.states_explored > 50);
    assert!(report.terminal_states > 0);

    // Negative controls on UiDeliveryOracle.
    let mut dup_oracle = UiDeliveryOracle::new();
    let mut live_dup = make_live(2);
    live_dup.source_entry_id = Some("dup-id".into());
    dup_oracle
        .record_session_event(&SessionEvent::MessageEnd { message: live_dup })
        .unwrap();
    let mut hist_dup = make_disk_entry(2);
    hist_dup.meta.id = Some("dup-id".into());
    let SessionEntryKind::Message(ref mut hmsg) = hist_dup.kind else {
        unreachable!()
    };
    hmsg.source_entry_id = Some("dup-id".into());
    hmsg.blocks = vec![ContentBlock::Text("different-body".into())];
    assert_eq!(
        dup_oracle
            .record_history_batch(
                HistoryBatch {
                    entries: vec![hist_dup],
                    leaf_id: Some("dup-id".into()),
                    usage: None,
                    hooks: Vec::new(),
                    hook_retention: None,
                },
                HistoryApplyMode::Incremental,
            )
            .unwrap_err()
            .invariant,
        "no_duplicate_source_entry_id"
    );

    let mut order_oracle = UiDeliveryOracle::new();
    order_oracle
        .record_session_event(&SessionEvent::MessageEnd {
            message: make_live(3),
        })
        .unwrap();
    order_oracle
        .record_session_event(&SessionEvent::MessageEnd {
            message: make_live(2),
        })
        .unwrap();
    assert_eq!(
        order_oracle
            .assert_chronological_subsequence(&CANONICAL)
            .unwrap_err()
            .invariant,
        "turn_chronology_monotonicity"
    );

    let mut settings_oracle = UiDeliveryOracle::new();
    let initial = SessionSelection {
        session_id: "s1".into(),
        model: None,
        thinking_level: Some(ThinkingLevel::High),
        session_name: None,
        session_file: None,
        is_streaming: Some(false),
        is_compacting: Some(false),
        settings: Some(
            SessionSettingsFacts::discovered(1, Vec::new(), true, true)
                .with_thinking_levels(vec![ThinkingLevel::Low, ThinkingLevel::High])
                .with_options(vec![SessionOption::new(
                    "permissionMode",
                    "Permission Mode",
                    "default",
                    vec![
                        SessionOptionChoice::new("default", "Default"),
                        SessionOptionChoice::new("bypassPermissions", "Bypass Permissions"),
                    ],
                )]),
        ),
    };
    settings_oracle.record_selection(&initial).unwrap();
    let mut collapsed = initial.clone();
    collapsed.is_streaming = Some(true);
    collapsed.settings = Some(
        SessionSettingsFacts::discovered(2, Vec::new(), true, false)
            .with_thinking_levels(Vec::new()),
    );
    assert_eq!(
        settings_oracle
            .record_selection(&collapsed)
            .unwrap_err()
            .invariant,
        "streaming_thinking_stability"
    );
    assert_eq!(
        settings_oracle
            .record_setting_intent_outcome(
                &SessionIntent::SetThinking {
                    level: ThinkingLevel::High,
                },
                false,
            )
            .unwrap_err()
            .invariant,
        "ui_advertised_thinking_honesty"
    );
    assert_eq!(
        settings_oracle
            .record_setting_intent_outcome(
                &SessionIntent::SetOption(SessionOptionChange::new(
                    "permissionMode",
                    "bypassPermissions",
                )),
                false,
            )
            .unwrap_err()
            .invariant,
        "ui_advertised_option_honesty"
    );

    let mut interrupted_oracle = UiDeliveryOracle::new();
    let interrupted_msg = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("[Request interrupted by user]".into())],
        json!({"type": "user"}),
    );
    assert_eq!(
        interrupted_oracle
            .record_session_event(&SessionEvent::MessageEnd {
                message: interrupted_msg,
            })
            .unwrap_err()
            .invariant,
        "no_redundant_synthetic_user_bubble"
    );

    let mut meta_oracle = UiDeliveryOracle::new();
    let meta_msg = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("companion text".into())],
        json!({"type": "user", "isMeta": true}),
    );
    assert_eq!(
        meta_oracle
            .record_session_event(&SessionEvent::MessageEnd { message: meta_msg })
            .unwrap_err()
            .invariant,
        "no_redundant_synthetic_user_bubble"
    );
}
