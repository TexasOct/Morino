//! Static capabilities constrain every session-intent transport entrance.
use octarium_agent_protocol::{
    AgentCapabilities, AgentIdentity, AgentKey, AgentProfile, Capability, PromptDelivery,
    SessionIntent,
};

use super::*;
use crate::{resource::ComposerMode, runtime::host::AcceptedPrompt};

struct MinimalProfile;
impl AgentProfile for MinimalProfile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new("minimal"),
            display_name: "Minimal".into(),
            version: Default::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
    }
}
fn minimal(h: &mut Harness) {
    h.service.agent_profile = Some(Arc::new(MinimalProfile));
}

#[test]
fn unsupported_intents_never_reach_transport_or_allocate_receipts() {
    let mut h = Harness::new();
    let id = SessionId::new("minimal-intents");
    h.open(&id.0);
    h.run_start(&id);
    minimal(&mut h);
    for (intent, capability) in [
        (
            SessionIntent::SetModel {
                model: octarium_agent_protocol::ModelIdentity::new("p", "m"),
            },
            Capability::ModelSwitch,
        ),
        (
            SessionIntent::SetThinking {
                level: octarium_agent_protocol::ThinkingLevel::High,
            },
            Capability::ThinkingLevels,
        ),
        (
            SessionIntent::ReadThinkingLevels,
            Capability::ThinkingLevels,
        ),
        (
            SessionIntent::RenameSession {
                name: Some("name".into()),
            },
            Capability::SessionRename,
        ),
        (
            SessionIntent::Compact { instructions: None },
            Capability::Compaction,
        ),
        (SessionIntent::ClearQueue, Capability::QueueControl),
        (
            SessionIntent::RunBash {
                command: "echo hi".into(),
            },
            Capability::Bash,
        ),
        (
            SessionIntent::Prompt {
                text: "steer".into(),
                images: Vec::new(),
                delivery: PromptDelivery::Steer,
            },
            Capability::QueueSteering,
        ),
        (
            SessionIntent::Prompt {
                text: "follow".into(),
                images: Vec::new(),
                delivery: PromptDelivery::FollowUp,
            },
            Capability::QueueFollowUp,
        ),
    ] {
        assert_eq!(
            h.service.send_command(&id, intent),
            Err(ExecutionFeedback::Unsupported { capability })
        );
    }
    assert!(h.service.sessions[&id].host.pending.is_empty());
    assert!(
        h.service
            .test_runtime()
            .lock()
            .unwrap()
            .ordinary_commands
            .is_empty()
    );
    assert!(
        h.service
            .send_command(&id, SessionIntent::ReadSelection)
            .is_ok(),
        "universal reads remain usable"
    );
}

#[test]
fn specialized_compact_queue_replay_and_deferred_paths_enforce_capabilities() {
    let mut h = Harness::new();
    let id = SessionId::new("minimal-specialized");
    h.open(&id.0);
    h.run_start(&id);
    minimal(&mut h);
    let lease = h.service.lease(&id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    assert_eq!(
        h.service
            .send_inspection_command(
                &lease,
                SessionIntent::Compact { instructions: None },
                deadline
            )
            .unwrap_err()
            .code,
        octarium_api::ErrorCode::Unsupported
    );
    let owner = admitted_queue_owner(&mut h, &lease, deadline);
    assert_eq!(
        h.service
            .send_queue_phase(&lease, false, deadline)
            .unwrap_err()
            .code,
        octarium_api::ErrorCode::Unsupported
    );
    assert!(
        h.service.queue_pinned_owners.is_empty(),
        "unsupported clear cannot reserve custody"
    );
    assert_eq!(h.service.sessions[&id].host.queue_control_deadline, None);
    h.service.release_queue_owner(&lease, deadline);
    drop(owner);
    let payload = AcceptedPrompt {
        request_id: "old".into(),
        text: "keep bytes".into(),
        images: Vec::new(),
        slot: octarium_domain::session::DraftMode::FollowUp,
        queued: true,
    };
    assert_eq!(
        h.service
            .replay_queue_payload(
                &lease,
                &payload,
                &octarium_api::identity::QueueItemId::new(
                    lease.clone(),
                    std::num::NonZeroU64::new(1).unwrap()
                ),
                deadline
            )
            .unwrap_err()
            .code,
        octarium_api::ErrorCode::Unsupported
    );
    h.service
        .defer_prompt(&id, "retained unsent".into(), true, ComposerMode::Steer);
    h.service.flush_deferred_prompt(&id);
    assert!(
        h.service.deferred_prompt(&id).is_none(),
        "hard refusal is never automatically retried"
    );
    assert!(matches!(
        h.service.sessions[&id].prompt_failure,
        Some((
            _,
            super::super::PromptFailure::Feedback(ExecutionFeedback::Unsupported {
                capability: Capability::QueueSteering
            })
        ))
    ));
    assert!(h.service.sessions[&id].host.pending.is_empty());
    assert!(
        h.service
            .test_runtime()
            .lock()
            .unwrap()
            .ordinary_commands
            .is_empty()
    );
}

#[test]
fn non_queuing_stop_owns_one_abort_and_retains_its_exact_late_receipt_without_custody() {
    let mut h = Harness::new();
    let id = SessionId::new("minimal-stop");
    h.open(&id.0);
    let generation = h.run_start(&id);
    minimal(&mut h);
    h.service.test_runtime().lock().unwrap().custody_unavailable = true;
    let lease = h.service.lease(&id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let owner = admitted_queue_owner(&mut h, &lease, deadline);
    assert!(!h.service.stop_requires_queue_clear(&id));
    h.service.send_initial_abort(&lease, deadline).unwrap();
    let host = &h.service.sessions[&id].host;
    assert_eq!(host.pending.len(), 1);
    assert_eq!(host.pending["fake-request"].kind, "abort");
    assert_eq!(host.pending["fake-request"].deadline, deadline);
    assert_eq!(host.queue_control_deadline, Some(deadline));
    assert!(h.service.queue_pinned_owners.is_empty());
    assert_eq!(
        h.service.test_runtime().lock().unwrap().ordinary_commands,
        [serde_json::json!({"type":"abort"})]
    );
    assert_eq!(
        h.service
            .send_initial_abort(&lease, deadline)
            .unwrap_err()
            .code,
        octarium_api::ErrorCode::Busy
    );
    assert!(
        !h.service
            .queue_response_matches(&id, "fake-request", Some("clear_queue"))
    );
    assert!(
        h.service
            .queue_response_matches(&id, "fake-request", Some("abort"))
    );
    assert!(
        h.service
            .tick_idle(Instant::now() + Duration::from_secs(60), Duration::ZERO)
            .is_empty()
    );
    // Timeout detaches correlation, but cannot manufacture physical drain proof.
    assert!(
        h.service
            .detach_queue_receipts(&lease, owner.id().clone(), deadline)
    );
    h.service.finish_queue_control(&lease, deadline);
    assert!(h.service.queue_control_pending(&id));
    assert!(h.service.completed_queue_drains().is_empty());
    let mut response = octarium_agent_protocol::AgentResponse {
        id: Some("fake-request".into()),
        command: Some(octarium_agent_protocol::SessionOperation::Abort),
        success: true,
        error: None,
        payload: octarium_agent_protocol::ResponsePayload::Ack,
        selection_metadata: None,
        output: None,
    };
    assert!(
        h.service
            .take_detached_queue_response(&id, generation + 1, &response)
            .is_none()
    );
    response.id = Some("foreign".into());
    assert!(
        h.service
            .take_detached_queue_response(&id, generation, &response)
            .is_none()
    );
    response.id = Some("fake-request".into());
    response.command = Some(octarium_agent_protocol::SessionOperation::ClearQueue);
    assert!(
        h.service
            .take_detached_queue_response(&id, generation, &response)
            .is_none()
    );
    response.command = Some(octarium_agent_protocol::SessionOperation::Abort);
    let (operation, actual_lease, receipt) = h
        .service
        .take_detached_queue_response(&id, generation, &response)
        .unwrap();
    assert_eq!(operation, *owner.id());
    assert_eq!(actual_lease, lease);
    assert_eq!(receipt.kind, "abort");
    assert_eq!(receipt.deadline, deadline);
    assert!(
        h.service
            .take_detached_queue_response(&id, generation, &response)
            .is_none()
    );
    h.service
        .finish_detached_queue_response(owner.id(), &lease, &response);
    assert!(!h.service.queue_control_pending(&id));
    assert!(h.service.queue_owners.is_empty());
    assert_eq!(h.service.generation(&id), Some(generation));
    let source = h.service.test_runtime();
    let runtime = source.lock().unwrap();
    assert_eq!(runtime.ordinary_commands.len(), 1);
    assert!(runtime.stop_calls.is_empty());
    assert!(runtime.custody_releases.is_empty());
}

#[test]
fn non_queuing_stop_refusal_keeps_no_receipt_or_deadline() {
    for failure in ["expired", "replaced", "closed", "backpressure", "contended"] {
        let mut h = Harness::new();
        let id = SessionId::new(failure);
        h.open(&id.0);
        let generation = h.run_start(&id);
        minimal(&mut h);
        let lease = h.service.lease(&id).unwrap();
        let deadline = if failure == "expired" {
            Instant::now() - Duration::from_secs(1)
        } else {
            Instant::now() + Duration::from_secs(30)
        };
        let _owner = admitted_queue_owner(&mut h, &lease, deadline);
        let source = h.service.test_runtime();
        {
            let mut runtime = source.lock().unwrap();
            runtime.custody_unavailable = true;
            if failure == "replaced" {
                runtime.running.insert(id.clone(), generation + 1);
            }
            if failure == "backpressure" {
                runtime.send_error = Some(RuntimeCommandError::Backpressure {
                    session_id: id.clone(),
                    capacity: 1,
                });
            }
        }
        if failure == "closed" {
            h.service.sessions.get_mut(&id).unwrap().close_open = false;
        }
        let guard = (failure == "contended").then(|| source.lock().unwrap());
        let error = h.service.send_initial_abort(&lease, deadline).unwrap_err();
        assert_eq!(
            error.code,
            match failure {
                "expired" => octarium_api::ErrorCode::DeadlineExceeded,
                "replaced" => octarium_api::ErrorCode::StaleGeneration,
                "closed" => octarium_api::ErrorCode::Stopping,
                "backpressure" => octarium_api::ErrorCode::Backpressure,
                _ => octarium_api::ErrorCode::Busy,
            }
        );
        drop(guard);
        assert!(h.service.sessions[&id].host.pending.is_empty());
        assert!(!h.service.queue_control_pending(&id));
        assert!(h.service.queue_pinned_owners.is_empty());
        assert!(source.lock().unwrap().ordinary_commands.is_empty());
    }
}

#[test]
fn any_queue_capability_or_absent_profile_preserves_clear_and_custody_requirements() {
    struct QueueProfile(Capability);
    impl AgentProfile for QueueProfile {
        fn identity(&self) -> AgentIdentity {
            MinimalProfile.identity()
        }
        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities::none().with(self.0)
        }
    }
    let mut h = Harness::new();
    let id = SessionId::new("queue-capabilities");
    h.open(&id.0);
    h.run_start(&id);
    let lease = h.service.lease(&id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let _owner = admitted_queue_owner(&mut h, &lease, deadline);
    h.service.test_runtime().lock().unwrap().custody_unavailable = true;
    for capability in [
        None,
        Some(Capability::QueueControl),
        Some(Capability::QueueSteering),
        Some(Capability::QueueFollowUp),
    ] {
        h.service.agent_profile = capability
            .map(|capability| Arc::new(QueueProfile(capability)) as Arc<dyn AgentProfile>);
        assert!(h.service.stop_requires_queue_clear(&id));
        assert_eq!(
            h.service
                .send_initial_abort(&lease, deadline)
                .unwrap_err()
                .code,
            octarium_api::ErrorCode::Backpressure
        );
        assert!(!h.service.queue_control_pending(&id));
        assert!(h.service.sessions[&id].host.pending.is_empty());
    }
    assert!(
        h.service
            .test_runtime()
            .lock()
            .unwrap()
            .ordinary_commands
            .is_empty()
    );
}

#[test]
fn extension_capability_refusal_remains_dedicated_and_precedes_expiry() {
    let mut h = Harness::new();
    let id = SessionId::new("minimal-extension");
    h.open(&id.0);
    h.run_start(&id);
    minimal(&mut h);
    let lease = h.service.lease(&id).unwrap();
    for deadline in [None, Some(Instant::now() - Duration::from_secs(1))] {
        let error = h
            .service
            .deliver_extension_response(&lease, typed_extension_reply().into(), deadline)
            .unwrap_err();
        assert_eq!(error.code, octarium_api::ErrorCode::Unsupported);
    }
    assert!(h.service.sessions[&id].host.pending.is_empty());
    assert!(
        h.service
            .test_runtime()
            .lock()
            .unwrap()
            .extension_responses
            .is_empty()
    );
    h.service.agent_profile = None;
    h.service.test_runtime().lock().unwrap().send_error = Some(RuntimeCommandError::Unsupported {
        capability: Capability::ExtensionUi,
    });
    assert_eq!(
        h.service
            .deliver_extension_response(&lease, typed_extension_reply().into(), None)
            .unwrap_err()
            .code,
        octarium_api::ErrorCode::Unsupported
    );
}

#[test]
fn every_prompt_delivery_uses_product_canonical_text_not_native_encoder_policy() {
    let mut h = Harness::new();
    let id = SessionId::new("canonical-prompt");
    h.open(&id.0);
    h.run_start(&id);
    h.service
        .send_command(
            &id,
            SessionIntent::Prompt {
                text: "  direct 🦀\n".into(),
                images: Vec::new(),
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    // Ordinary receipts would otherwise block the independent replay path.
    h.service
        .sessions
        .get_mut(&id)
        .unwrap()
        .host
        .pending
        .clear();
    let lease = h.service.lease(&id).unwrap();
    let payload = AcceptedPrompt {
        request_id: "source".into(),
        text: "\n replay \t".into(),
        images: Vec::new(),
        slot: octarium_domain::session::DraftMode::FollowUp,
        queued: true,
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let _owner = admitted_queue_owner(&mut h, &lease, deadline);
    h.service.send_queue_phase(&lease, false, deadline).unwrap();
    h.service
        .sessions
        .get_mut(&id)
        .unwrap()
        .host
        .pending
        .clear();
    let item_id = octarium_api::identity::QueueItemId::new(
        lease.clone(),
        std::num::NonZeroU64::new(1).unwrap(),
    );
    h.service
        .replay_queue_payload(&lease, &payload, &item_id, deadline)
        .unwrap();
    h.service.finish_queue_control(&lease, deadline);
    h.service.release_queue_owner(&lease, deadline);
    h.service
        .sessions
        .get_mut(&id)
        .unwrap()
        .host
        .pending
        .clear();
    h.service
        .defer_prompt(&id, " \n deferred \t".into(), false, ComposerMode::Steer);
    h.service.flush_deferred_prompt(&id);
    let runtime = h.service.test_runtime();
    let runtime = runtime.lock().unwrap();
    assert_eq!(
        runtime.semantic_prompt_texts,
        ["direct 🦀", "replay", "deferred"]
    );
    assert_eq!(
        h.service.sessions[&id]
            .host
            .last_prompt_delivery
            .as_ref()
            .unwrap()
            .text,
        " \n deferred \t",
        "original recovery payload remains unchanged"
    );
}

#[test]
fn unprofiled_direct_host_preserves_typed_adapter_refusal_instead_of_start_failure() {
    let mut h = Harness::new();
    let id = SessionId::new("unprofiled-refusal");
    h.open(&id.0);
    h.run_start(&id);
    h.service.agent_profile = None;
    h.service.test_runtime().lock().unwrap().send_error = Some(RuntimeCommandError::Unsupported {
        capability: Capability::Bash,
    });
    assert_eq!(
        h.service.send_command(
            &id,
            SessionIntent::RunBash {
                command: "echo hi".into()
            }
        ),
        Err(ExecutionFeedback::Unsupported {
            capability: Capability::Bash
        })
    );
    assert!(h.service.sessions[&id].host.pending.is_empty());
}

#[test]
fn delivered_prompt_receipt_is_exact_version_full_lease_and_native_id_without_images() {
    let mut h = Harness::new();
    let id = SessionId::new("delivered-native-receipt");
    h.open(&id.0);
    h.run_start(&id);
    assert!(h.service.delivered_prompt_receipt(&id).is_none());
    h.service
        .defer_prompt(&id, "original".into(), false, ComposerMode::Steer);
    let version = h.service.deferred_prompt(&id).unwrap().version;
    h.service.flush_deferred_prompt(&id);
    let (delivered, lease, receipt) = h.service.delivered_prompt_receipt(&id).unwrap();
    assert_eq!(delivered, version);
    assert_eq!(lease, h.service.lease(&id).unwrap());
    assert_eq!(
        h.service.test_pending_command(&id, &receipt).unwrap().kind,
        "prompt"
    );
    assert!(
        h.service.sessions[&id].host.accepted_prompts.is_empty(),
        "receipt must not depend on image recovery"
    );
    h.service.defer_prompt(
        &id,
        "replacement pending".into(),
        false,
        ComposerMode::Steer,
    );
    assert_ne!(h.service.deferred_prompt(&id).unwrap().version, delivered);
    assert_eq!(
        h.service.delivered_prompt_receipt(&id).unwrap(),
        (delivered, lease, receipt)
    );
}

#[test]
fn runtime_command_rejection_maps_to_rejected_feedback_with_original_detail() {
    let mut h = Harness::new();
    let id = SessionId::new("rejected-feedback");
    h.open(&id.0);
    h.run_start(&id);
    let message = "ACP prompt exceeds maximum payload size";
    h.service.test_runtime().lock().unwrap().send_error = Some(RuntimeCommandError::Rejected {
        code: Some("acp_prompt_refused".into()),
        message: message.into(),
    });
    assert_eq!(
        h.service.send_command(
            &id,
            SessionIntent::Prompt {
                text: "hello".into(),
                images: vec![],
                delivery: PromptDelivery::Now,
            }
        ),
        Err(ExecutionFeedback::Rejected(message.into()))
    );
    assert_eq!(
        h.service.last_feedback(&id),
        Some(&ExecutionFeedback::Rejected(message.into()))
    );
    h.service.test_runtime().lock().unwrap().send_error = Some(RuntimeCommandError::InvalidCommand);
    assert_eq!(
        h.service.send_command(
            &id,
            SessionIntent::Prompt {
                text: "hello".into(),
                images: vec![],
                delivery: PromptDelivery::Now,
            }
        ),
        Err(ExecutionFeedback::Rejected(String::from(
            "invalid runtime command"
        )))
    );
}
