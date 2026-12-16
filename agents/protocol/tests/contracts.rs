use std::{sync::Arc, time::Duration};

use octarium_agent_protocol::{
    AgentCapabilities, AgentCommandError, AgentEnvelope, AgentEvent, AgentFactory, AgentIdentity,
    AgentKey, AgentLaunchRequest, AgentObservation, AgentProfile, AgentRegistration, AgentRegistry,
    AgentRuntimeHost, AgentStartError, AgentStartResult, AgentStatus, AgentStopOutcome,
    AgentVersion, AgentWake, AvailableModel, Capability, ExtensionReply, ModelCapabilities,
    ModelCatalog, ModelDefaults, ModelIdentity, NativeSessionRef, PromptDelivery, Receipt,
    RegistryError, SessionIntent, ThinkingLevel, ToolDisplayProfile, select_auto_approve_option,
};
use octarium_domain::SessionId;
use octarium_domain::session::tool::ToolCategory;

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
    queue: Arc<std::sync::Mutex<Vec<AgentEnvelope>>>,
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
    use octarium_agent_protocol::response::{AgentCommand, CommandInventory};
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
    let queue = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = Arc::new(std::sync::Mutex::new(usize::MAX));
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
    use octarium_domain::session::permission::{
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
