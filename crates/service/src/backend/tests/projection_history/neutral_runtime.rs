//! Actual Backend admission/projection with no Pi wire record in the event path.
use std::time::Instant;

use octarium_agent_protocol::{
    AgentCapabilities, AgentEnvelope, AgentEvent, AgentIdentity, AgentKey, AgentObservation,
    AgentProfile, AgentResponse, AvailableModel, Capability, ResponsePayload, SessionIntent,
    SessionOperation, SessionSelection, SessionSettingsFacts, SettingsDiscovery, ThinkingLevel,
    response::SelectionMetadata,
};
use octarium_api::{
    SessionKey,
    commands::{ModelChoice, PromptMode, SettingsIntent, ThinkingChoice},
};
use octarium_domain::{
    RuntimeState,
    session::{event::SessionEvent, history::HistoryBatch, prompt::PromptInputPolicy},
};
use octarium_sessions::SettingsStage;

use super::*;

mod canonical_retention;
mod first_input;

fn deliver_neutral(h: &mut Harness, events: Vec<AgentEnvelope>) {
    h.worker.inner.pump();
    h.trace.lock().unwrap().neutral_events.extend(events);
    h.worker.state.services.runtime.request_poll();
    h.run_jobs();
    h.worker
        .state
        .services
        .runtime
        .drain(Duration::from_secs(10));
    h.worker.inner.pump();
}
fn envelope(key: &SessionKey, generation: u64, kind: AgentEvent) -> AgentEnvelope {
    AgentEnvelope {
        session_id: key.session.clone(),
        generation,
        observation: AgentObservation::synthetic(),
        kind,
    }
}
fn selection(request: String, id: &str) -> AgentResponse {
    AgentResponse {
        id: Some(request),
        command: None,
        success: true,
        error: None,
        payload: ResponsePayload::Selection(Ok(SessionSelection {
            session_id: id.into(),
            model: Some(AvailableModel {
                provider: "neutral".into(),
                id: "chosen".into(),
                name: "Chosen".into(),
                reasoning: false,
                metadata: Default::default(),
            }),
            thinking_level: Some(ThinkingLevel::Off),
            is_streaming: Some(false),
            is_compacting: None,
            ..Default::default()
        })),
        selection_metadata: Some(SelectionMetadata {
            session_id: Some(id.into()),
            name: Some(Some("Confirmed neutral title".into())),
            file: None,
        }),
        output: None,
    }
}

struct ReasoningProfile(bool);
impl AgentProfile for ReasoningProfile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new("neutral-selection"),
            display_name: "Neutral selection".into(),
            version: Default::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        let capabilities = AgentCapabilities::none();
        if self.0 {
            capabilities.with(Capability::ThinkingLevels)
        } else {
            capabilities
        }
    }
}

struct SessionDiscoveredProfile;
impl AgentProfile for SessionDiscoveredProfile {
    fn identity(&self) -> AgentIdentity {
        ReasoningProfile(false).identity()
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
    }
    fn settings_discovery(&self) -> SettingsDiscovery {
        SettingsDiscovery::Session
    }
}

#[test]
fn session_discovered_first_prompt_waits_for_correlated_bootstrap_and_history() {
    let mut h =
        harness_with_agent_policy(None, None, None, None, Arc::new(SessionDiscoveredProfile));
    let key = h.session_key("session-discovered-first");
    h.worker.open_session(key.clone()).unwrap();
    let prompt = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "first exact prompt".into(),
            mode: PromptMode::Prompt,
        })
        .unwrap();
    h.worker.run_once();
    h.settle_start(&key.session);
    let generation = h.worker.attached_generation(&key).unwrap();
    let state = h.issued("get_state");
    let observed = SessionSelection {
        session_id: key.session.0.clone(),
        is_streaming: Some(false),
        is_compacting: Some(false),
        settings: Some(
            SessionSettingsFacts::discovered(1, vec![], false, false)
                .with_input(PromptInputPolicy::new(false, None)),
        ),
        ..Default::default()
    };
    deliver_neutral(
        &mut h,
        vec![envelope(
            &key,
            generation,
            AgentEvent::SelectionChanged(Box::new(observed.clone())),
        )],
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .runtime_confirmed
    );
    assert!(
        !h.worker.state.sessions.sessions[&key.session]
            .settings
            .synchronized
    );
    assert_eq!(
        h.command_count("prompt"),
        0,
        "notification is not startup-read confirmation"
    );
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    deliver_neutral(
        &mut h,
        vec![envelope(
            &key,
            generation,
            AgentEvent::Response(Box::new(AgentResponse {
                id: Some(state),
                command: Some(SessionOperation::ReadSelection),
                success: true,
                error: None,
                payload: ResponsePayload::Selection(Ok(observed)),
                selection_metadata: None,
                output: None,
            })),
        )],
    );
    assert_eq!(
        h.command_count("prompt"),
        0,
        "history synchronization is still outstanding"
    );
    let history = h.issued("get_entries");
    deliver_neutral(
        &mut h,
        vec![envelope(
            &key,
            generation,
            AgentEvent::Response(Box::new(AgentResponse {
                id: Some(history),
                command: Some(SessionOperation::ReadHistory),
                success: true,
                error: None,
                payload: ResponsePayload::History(Some(HistoryBatch {
                    entries: vec![],
                    leaf_id: None,
                    usage: None,
                    hooks: vec![],
                    hook_retention: None,
                })),
                selection_metadata: None,
                output: None,
            })),
        )],
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .synchronized
    );
    assert!(matches!(
        prompt.try_poll().unwrap(),
        RequestPoll::Ready(Ok(octarium_api::CommandResult::Delivered(_)))
    ));
    assert_eq!(h.command_count("prompt"), 1);
    h.drain_runtime();
    assert_eq!(h.command_count("prompt"), 1);
}

struct ModelOnlyProfile;
impl AgentProfile for ModelOnlyProfile {
    fn identity(&self) -> AgentIdentity {
        ReasoningProfile(false).identity()
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none().with(Capability::ModelSwitch)
    }
}

#[test]
fn model_switch_without_reasoning_still_requires_model_confirmation() {
    for has_model in [false, true] {
        let mut h = harness_with_agent_policy(None, None, None, None, Arc::new(ModelOnlyProfile));
        let key = h.session_key("model-only-agent");
        h.worker.open_session(key.clone()).unwrap();
        h.worker
            .state
            .services
            .runtime
            .ensure_runtime(&key.session, Default::default())
            .unwrap();
        h.run_jobs();
        h.worker.inner.pump();
        let generation = h
            .worker
            .state
            .services
            .runtime
            .generation(&key.session)
            .unwrap();
        let mut response = selection(h.issued("get_state"), &key.session.0);
        let ResponsePayload::Selection(Ok(snapshot)) = &mut response.payload else {
            unreachable!()
        };
        snapshot.thinking_level = None;
        if !has_model {
            snapshot.model = None;
        }
        deliver_neutral(
            &mut h,
            vec![envelope(
                &key,
                generation,
                AgentEvent::Response(Box::new(response)),
            )],
        );
        let settings = &h.worker.state.sessions.sessions[&key.session].settings;
        assert_eq!(settings.runtime_confirmed, has_model);
        assert_eq!(settings.failure.is_some(), !has_model);
        assert_eq!(h.command_count("get_available_thinking_levels"), 0);
    }
}

#[test]
fn dormant_startup_model_choice_does_not_require_live_model_switching() {
    let mut h =
        harness_with_agent_policy(None, None, None, None, Arc::new(ReasoningProfile(false)));
    let key = h.session_key("startup-model-only");
    h.worker.open_session(key.clone()).unwrap();
    let model = AvailableModel {
        provider: "native".into(),
        id: "fixed".into(),
        name: "Fixed".into(),
        reasoning: false,
        metadata: Default::default(),
    };
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .models = vec![model.clone()];
    h.worker
        .settings(
            key.clone(),
            SettingsIntent::Model(ModelChoice {
                provider: model.provider.clone(),
                id: model.id.clone(),
            }),
        )
        .unwrap();
    let settings = &h.worker.state.sessions.sessions[&key.session].settings;
    assert_eq!(
        settings.local.as_ref().unwrap().model.as_ref(),
        Some(&model)
    );
    assert_eq!(settings.local.as_ref().unwrap().thinking_level, None);
    assert!(settings.local_explicit);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
    // Once attached, the same choice requires the live switch capability.
    h.worker
        .state
        .services
        .runtime
        .ensure_runtime(&key.session, Default::default())
        .unwrap();
    h.run_jobs();
    h.worker.inner.pump();
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .operation = None;
    let before = h.trace.lock().unwrap().commands.len();
    let error = h
        .worker
        .settings(
            key.clone(),
            SettingsIntent::Model(ModelChoice {
                provider: model.provider,
                id: model.id,
            }),
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(h.trace.lock().unwrap().commands.len(), before);
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .operation
            .is_none()
    );
}

#[test]
fn identity_and_single_flight_refusals_precede_capability_checks() {
    let mut h =
        harness_with_agent_policy(None, None, None, None, Arc::new(ReasoningProfile(false)));
    let key = h.session_key("precedence");
    let rename = h
        .backend
        .command(Command::RenameSession {
            session: key.clone(),
            name: "name".into(),
            expected_service: h.backend.identity(),
            expected_opening_incarnation: 0, // Deliberately absent opening.
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(rename.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::NotOpen)
    );
    assert_eq!(
        h.worker
            .settings(
                key.clone(),
                SettingsIntent::Thinking(ThinkingChoice("high".into()))
            )
            .unwrap_err()
            .code,
        ErrorCode::NotOpen
    );
    h.worker.open_session(key.clone()).unwrap();
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .begin(SettingsStage::Synchronizing, Instant::now());
    assert_eq!(
        h.worker
            .settings(
                key.clone(),
                SettingsIntent::Thinking(ThinkingChoice("high".into()))
            )
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .operation
            .is_some()
    );
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
}

#[test]
fn agent_without_reasoning_completes_settings_and_history_without_thinking_reads() {
    for has_model in [false, true] {
        let mut h =
            harness_with_agent_policy(None, None, None, None, Arc::new(ReasoningProfile(false)));
        let key = h.session_key("optional-reasoning");
        h.worker.open_session(key.clone()).unwrap();
        h.worker
            .state
            .services
            .runtime
            .ensure_runtime(&key.session, Default::default())
            .unwrap();
        h.run_jobs();
        h.worker.inner.pump();
        let generation = h
            .worker
            .state
            .services
            .runtime
            .generation(&key.session)
            .unwrap();
        let request = h.issued("get_state");
        let mut response = selection(request, &key.session.0);
        response.selection_metadata = None;
        let ResponsePayload::Selection(Ok(snapshot)) = &mut response.payload else {
            unreachable!()
        };
        snapshot.thinking_level = None;
        snapshot.is_compacting = Some(false);
        if !has_model {
            snapshot.model = None;
        }
        deliver_neutral(
            &mut h,
            vec![envelope(
                &key,
                generation,
                AgentEvent::Response(Box::new(response)),
            )],
        );
        let settings = &h.worker.state.sessions.sessions[&key.session].settings;
        assert!(settings.runtime_confirmed);
        assert!(settings.failure.is_none());
        assert!(
            settings
                .confirmed
                .as_ref()
                .unwrap()
                .thinking_level
                .is_none()
        );
        assert_eq!(
            settings.confirmed.as_ref().unwrap().model.is_some(),
            has_model
        );
        assert!(
            settings
                .operation
                .as_ref()
                .is_some_and(|op| op.state_done && op.levels_done && !op.history_done)
        );
        assert_eq!(h.command_count("get_available_thinking_levels"), 0);
        assert_eq!(h.command_count("get_entries"), 1);
        let history = AgentResponse {
            id: Some(h.issued("get_entries")),
            command: Some(SessionOperation::ReadHistory),
            success: true,
            error: None,
            payload: ResponsePayload::History(Some(HistoryBatch {
                entries: Vec::new(),
                leaf_id: None,
                usage: None,
                hooks: vec![],
                hook_retention: None,
            })),
            selection_metadata: None,
            output: None,
        };
        deliver_neutral(
            &mut h,
            vec![envelope(
                &key,
                generation,
                AgentEvent::Response(Box::new(history)),
            )],
        );
        let settings = &h.worker.state.sessions.sessions[&key.session].settings;
        assert!(
            settings.operation.is_none(),
            "optional levels must not strand bootstrap"
        );
        assert!(settings.failure.is_none());
        assert!(settings.levels.is_empty());
    }
}

#[test]
fn unsupported_mutations_refuse_before_startup_draft_or_settings_changes() {
    let mut h =
        harness_with_agent_policy(None, None, None, None, Arc::new(ReasoningProfile(false)));
    let key = h.session_key("unsupported-mutations");
    h.worker.open_session(key.clone()).unwrap();
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .drafts_mut()
        .prompt = "keep original draft".into();
    let original = h.worker.state.sessions.sessions[&key.session]
        .settings
        .local
        .clone();
    let rename = h
        .backend
        .command(rename_command(&h, &key, "changed".into()))
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(rename.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Unsupported)
    );
    assert_eq!(
        h.worker
            .settings(
                key.clone(),
                SettingsIntent::Thinking(ThinkingChoice("high".into()))
            )
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .operation
            .is_none()
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .local,
        original
    );
    for mode in [PromptMode::Steer, PromptMode::FollowUp] {
        let request = h
            .backend
            .command(Command::Prompt {
                session: key.clone(),
                text: "unsupported queued work".into(),
                mode,
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Unsupported)
        );
        assert!(
            h.worker
                .state
                .services
                .runtime
                .deferred_prompt(&key.session)
                .is_none()
        );
    }
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
    assert!(!h.worker.state.services.runtime.is_starting(&key.session));
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .drafts()
            .prompt,
        "keep original draft"
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .name
            .is_none()
    );
}

#[test]
fn reasoning_capability_still_requires_complete_effective_selection() {
    let mut h = harness_with_agent_policy(None, None, None, None, Arc::new(ReasoningProfile(true)));
    let key = h.session_key("reasoning-required");
    h.worker.open_session(key.clone()).unwrap();
    h.worker
        .state
        .services
        .runtime
        .ensure_runtime(&key.session, Default::default())
        .unwrap();
    h.run_jobs();
    h.worker.inner.pump();
    let generation = h
        .worker
        .state
        .services
        .runtime
        .generation(&key.session)
        .unwrap();
    let mut response = selection(h.issued("get_state"), &key.session.0);
    let ResponsePayload::Selection(Ok(snapshot)) = &mut response.payload else {
        unreachable!()
    };
    snapshot.thinking_level = None;
    deliver_neutral(
        &mut h,
        vec![envelope(
            &key,
            generation,
            AgentEvent::Response(Box::new(response)),
        )],
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .failure
            .is_some()
    );
    assert!(
        !h.worker.state.sessions.sessions[&key.session]
            .settings
            .runtime_confirmed
    );
    assert_eq!(h.command_count("get_available_thinking_levels"), 0);
}

#[test]
fn normalized_commandless_selection_adopts_once_and_preserves_missing_activity_flags() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let request = h
        .worker
        .state
        .services
        .runtime
        .send_command(&key.session, SessionIntent::ReadSelection)
        .unwrap();
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .set_runtime_state(RuntimeState::Starting);
    let response = selection(request.clone(), &key.session.0);
    let before = h.command_count("get_available_thinking_levels");
    deliver_neutral(
        &mut h,
        vec![envelope(
            &key,
            generation,
            AgentEvent::Response(Box::new(response.clone())),
        )],
    );
    let resource = &h.worker.state.sessions.sessions[&key.session];
    assert_eq!(
        resource
            .settings
            .confirmed
            .as_ref()
            .unwrap()
            .model
            .as_ref()
            .unwrap()
            .id,
        "chosen"
    );
    assert_eq!(
        resource.settings.confirmed.as_ref().unwrap().is_compacting,
        None
    );
    assert_eq!(
        resource.runtime_state(),
        &RuntimeState::Starting,
        "missing flag cannot prove idleness"
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .test_pending_command(&key.session, &request)
            .is_none()
    );
    assert_eq!(h.command_count("get_available_thinking_levels"), before + 1);
    deliver_neutral(
        &mut h,
        vec![envelope(
            &key,
            generation,
            AgentEvent::Response(Box::new(response)),
        )],
    );
    assert_eq!(
        h.command_count("get_available_thinking_levels"),
        before + 1,
        "duplicate cannot re-adopt or send another read"
    );
}

#[test]
fn normalized_foreign_identity_quarantines_stale_context_but_stale_generation_cannot_consume_receipt()
 {
    for malformed in [true, false] {
        let (mut h, key, generation) = started_for_projection();
        h.settle_attached_settings(&key);
        let request = h
            .worker
            .state
            .services
            .runtime
            .send_command(&key.session, SessionIntent::ReadSelection)
            .unwrap();
        let settings = &mut h
            .worker
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .unwrap()
            .settings;
        settings.context += 1;
        let mut response = selection(request.clone(), "foreign");
        if malformed {
            response.payload = ResponsePayload::Selection(Err("malformed effective model".into()));
        } else {
            // A typed adapter need not provide the supplemental malformed-data metadata.
            response.selection_metadata = None;
        }
        deliver_neutral(
            &mut h,
            vec![envelope(
                &key,
                generation + 1,
                AgentEvent::Response(Box::new(response.clone())),
            )],
        );
        assert!(
            h.worker
                .state
                .services
                .runtime
                .test_pending_command(&key.session, &request)
                .is_some()
        );
        assert!(!matches!(
            h.worker.state.sessions.sessions[&key.session].runtime_state(),
            RuntimeState::Crashed { .. }
        ));
        deliver_neutral(
            &mut h,
            vec![envelope(
                &key,
                generation,
                AgentEvent::Response(Box::new(response)),
            )],
        );
        assert!(matches!(
            h.worker.state.sessions.sessions[&key.session].runtime_state(),
            RuntimeState::Crashed { .. }
        ));
        assert!(
            !h.worker.state.sessions.sessions[&key.session]
                .settings
                .runtime_confirmed
        );
        assert!(
            h.worker
                .state
                .services
                .runtime
                .test_pending_command(&key.session, &request)
                .is_none()
        );
        assert!(
            h.worker
                .state
                .services
                .runtime
                .runtime_intent_guard(&key.session)
                .is_err()
        );
    }
}

#[test]
fn normalized_malformed_unknown_and_foreign_events_respect_original_generation_and_draft() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .drafts_mut()
        .prompt = "keep me".into();
    let before = h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .timeline
        .len();
    let retained_before = h.worker.state.sessions.sessions[&key.session].has_retained_work();
    deliver_neutral(
        &mut h,
        vec![
            envelope(
                &key,
                generation + 1,
                AgentEvent::MalformedRecord {
                    line: "stale line".into(),
                    error: "stale decode".into(),
                },
            ),
            envelope(&key, generation, AgentEvent::ForeignSession),
            envelope(
                &key,
                generation,
                AgentEvent::MalformedRecord {
                    line: "current line".into(),
                    error: "current decode".into(),
                },
            ),
            envelope(
                &key,
                generation,
                AgentEvent::Session(SessionEvent::Unknown {
                    event_type: Some("future".into()),
                    raw: json!({"type":"future","payload":"retained"}),
                }),
            ),
        ],
    );
    let resource = &h.worker.state.sessions.sessions[&key.session];
    assert_eq!(resource.drafts().prompt, "keep me");
    let added = format!("{:?}", &resource.conversation().timeline[before..]);
    assert!(added.contains("current line") && added.contains("retained"));
    assert!(!added.contains("stale line"));
    assert_eq!(resource.has_retained_work(), retained_before);
}

#[test]
fn typed_selection_without_supplemental_metadata_projects_summary_only_in_current_context() {
    let (mut h, key, generation) =
        super::started_for_projection_with_file(Some("/memory/typed-history"));
    h.settle_attached_settings(&key);
    let original = h.worker.state.sessions.sessions[&key.session]
        .summary()
        .clone();
    let request = h
        .worker
        .state
        .services
        .runtime
        .send_command(&key.session, SessionIntent::ReadSelection)
        .unwrap();
    let mut response = selection(request.clone(), &key.session.0);
    response.selection_metadata = None;
    let ResponsePayload::Selection(Ok(snapshot)) = &mut response.payload else {
        unreachable!()
    };
    snapshot.session_name = Some("Typed title".into());
    snapshot.session_file = Some("/memory/typed-history".into());
    deliver_neutral(
        &mut h,
        vec![envelope(
            &key,
            generation + 1,
            AgentEvent::Response(Box::new(response.clone())),
        )],
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .name,
        original.name
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .session_file,
        original.session_file
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .test_pending_command(&key.session, &request)
            .is_some()
    );
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .context += 1;
    deliver_neutral(
        &mut h,
        vec![envelope(
            &key,
            generation,
            AgentEvent::Response(Box::new(response.clone())),
        )],
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .name,
        original.name
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .session_file,
        original.session_file
    );
    let context = h.worker.state.sessions.sessions[&key.session]
        .settings
        .context;
    h.worker
        .state
        .services
        .runtime
        .set_settings_context(&key.session, context);
    let request = h
        .worker
        .state
        .services
        .runtime
        .send_command(&key.session, SessionIntent::ReadSelection)
        .unwrap();
    response.id = Some(request);
    deliver_neutral(
        &mut h,
        vec![envelope(
            &key,
            generation,
            AgentEvent::Response(Box::new(response.clone())),
        )],
    );
    let public = h.backend.snapshot_subscribe(vec![], None).unwrap().snapshot;
    let summary = &public
        .sessions
        .iter()
        .find(|session| session.key == key)
        .unwrap()
        .summary;
    assert_eq!(summary.name.as_deref(), Some("Typed title"));
    assert_eq!(
        summary.session_file.as_deref(),
        Some(std::path::Path::new("/memory/typed-history"))
    );
    // A confirmed unnamed session clears the title; absence of a new file
    // retains the already known file, matching existing get-state semantics.
    let request = h
        .worker
        .state
        .services
        .runtime
        .send_command(&key.session, SessionIntent::ReadSelection)
        .unwrap();
    response.id = Some(request);
    let ResponsePayload::Selection(Ok(snapshot)) = &mut response.payload else {
        unreachable!()
    };
    snapshot.session_name = None;
    snapshot.session_file = None;
    deliver_neutral(
        &mut h,
        vec![envelope(
            &key,
            generation,
            AgentEvent::Response(Box::new(response)),
        )],
    );
    let summary = h.worker.state.sessions.sessions[&key.session].summary();
    assert!(summary.name.is_none());
    assert_eq!(
        summary.session_file.as_deref(),
        Some(std::path::Path::new("/memory/typed-history"))
    );
}
