//! Complete authority cases from the former controller, driven by its real owner.
use octarium_agent_protocol::ThinkingLevel;
use octarium_api::{
    SessionKey,
    commands::{ModelChoice, SettingsIntent, ThinkingChoice},
};
use serde_json::{Value, json};

use super::{Backend, Command, Harness, RequestPoll, RuntimeEvent, SessionId, harness};
use crate::{
    pi::{
        process::RuntimeEventKind,
        protocol::{DecodedRecord, PiEvent, RpcResponse},
    },
    sessions::{SettingsFailureKind, SettingsStage},
    test_support::decode_agent_model as decode_model,
};

fn model(id: &str) -> Value {
    json!({"provider":"p","id":id,"name":id,"reasoning":true})
}

fn state(id: &SessionId, model_id: &str, level: &str) -> Value {
    json!({"sessionId":id.0,"model":model(model_id),"thinkingLevel":level})
}

fn started(id: &str) -> (Harness, SessionKey) {
    start_with_harness(harness(), id)
}

fn start_with_harness(mut h: Harness, id: &str) -> (Harness, SessionKey) {
    let key = h.session_key(id);
    h.worker.open_session(key.clone()).unwrap();
    h.worker
        .state
        .services
        .runtime
        .ensure_runtime(&key.session, Default::default())
        .expect("the start request is accepted");
    h.run_jobs();
    h.worker.pump();
    assert!(
        h.worker.state.sessions.sessions[&key.session].has_runtime(),
        "the start worker attached a generation"
    );
    (h, key)
}

fn generation(h: &Harness, key: &SessionKey) -> u64 {
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .running
        .get(&key.session)
        .copied()
        .expect("the original adapter start completed")
}

fn route(h: &mut Harness, event: RuntimeEvent) {
    h.trace.lock().unwrap().events.push(event);
    h.drain_runtime();
}

fn response_event(
    h: &Harness,
    key: &SessionKey,
    request: &str,
    command: &str,
    success: bool,
    data: Option<Value>,
    error: Option<&str>,
) -> RuntimeEvent {
    RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation: generation(h, key),
        kind: RuntimeEventKind::Record(DecodedRecord::Response(RpcResponse {
            id: Some(request.to_owned()),
            command: Some(command.to_owned()),
            success,
            data,
            error: error.map(str::to_owned),
            raw: json!({"type": "response"}),
        })),
    }
}

fn reply(h: &mut Harness, key: &SessionKey, kind: &str, data: Option<Value>) {
    let request = h.issued(kind);
    let event = response_event(h, key, &request, "untrusted-verb", true, data, None);
    route(h, event);
}

fn seed(h: &mut Harness, key: &SessionKey) {
    reply(h, key, "get_state", Some(state(&key.session, "a", "high")));
    reply(
        h,
        key,
        "get_available_thinking_levels",
        Some(json!({"levels":["off","high","max"]})),
    );
    reply(
        h,
        key,
        "get_entries",
        Some(json!({"entries":[],"leafId":null})),
    );
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .models = vec![
        decode_model(model("a")).unwrap(),
        decode_model(model("b")).unwrap(),
    ];
}

fn intent(h: &mut Harness, key: &SessionKey, intent: SettingsIntent) {
    let request = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent,
        })
        .unwrap();
    h.worker.run_once();
    match request.try_poll().unwrap() {
        RequestPoll::Ready(_) => {}
        RequestPoll::Pending => panic!("the originating settings request must settle"),
    }
}

fn thinking(level: ThinkingLevel) -> SettingsIntent {
    SettingsIntent::Thinking(ThinkingChoice(level.as_str().to_owned()))
}

#[test]
fn independent_history_keeps_custody_across_settings_completion_and_contention() {
    let (mut h, key) = started("independent-history-contention");
    seed(&mut h, &key);
    let before = h.command_count("get_entries");
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    h.worker.refresh_settings_history(&key.session);
    {
        let settings = &mut h
            .worker
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .unwrap()
            .settings;
        settings.begin(SettingsStage::Synchronizing, std::time::Instant::now());
        let operation = settings.operation.as_mut().unwrap();
        operation.state_done = true;
        operation.levels_done = true;
        settings.finish_if_ready();
        assert!(settings.operation.is_none());
        settings.begin(SettingsStage::Synchronizing, std::time::Instant::now());
        settings.fail(SettingsFailureKind::Read, "unrelated settings failure");
    }
    drop(held);
    h.worker.pump();
    assert_eq!(
        h.command_count("get_entries"),
        before + 1,
        "history must retain its own deferred admission"
    );
    h.worker.pump();
    assert_eq!(
        h.command_count("get_entries"),
        before + 1,
        "history admission must happen exactly once"
    );
}

#[test]
fn history_refusal_releases_recovery_and_expired_old_read_admits_new_refresh() {
    let (mut h, key) = started("independent-history-terminal");
    seed(&mut h, &key);
    let runtime = h.worker.state.services.runtime.test_runtime();
    h.worker
        .state
        .history
        .history_recovery
        .insert(key.session.clone());
    runtime.lock().unwrap().send_error = Some(crate::runtime::RuntimeCommandError::Backpressure {
        session_id: key.session.clone(),
        capacity: 1,
    });
    h.worker.refresh_settings_history(&key.session);
    assert!(
        !h.worker
            .state
            .history
            .history_recovery
            .contains(&key.session)
    );
    assert!(
        !h.worker
            .state
            .history
            .deferred_history_reads
            .contains_key(&key.session)
    );
    runtime.lock().unwrap().send_error = None;

    let before = h.command_count("get_entries");
    let held = runtime.lock().unwrap();
    h.worker.refresh_settings_history(&key.session);
    {
        let settings = &mut h
            .worker
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .unwrap()
            .settings;
        settings.context += 1;
        settings.begin(SettingsStage::Synchronizing, std::time::Instant::now());
        settings.operation.as_mut().unwrap().history_done = false;
    }
    h.worker.refresh_settings_history(&key.session);
    drop(held);
    h.worker.advance_history_reads(
        std::time::Instant::now() + std::time::Duration::from_secs(31),
        &mut vec![],
    );
    assert_eq!(h.command_count("get_entries"), before + 1);
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .operation
            .is_some(),
        "old history timeout must not fail a newer attachment"
    );
    assert!(
        !h.worker
            .state
            .history
            .history_refresh
            .contains(&key.session)
    );
}

#[test]
fn replacement_runtime_does_not_inherit_deferred_history_or_recovery() {
    let (mut h, key) = started("replacement-history");
    seed(&mut h, &key);
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    h.worker.refresh_settings_history(&key.session);
    h.worker.refresh_settings_history(&key.session);
    h.worker
        .state
        .history
        .history_recovery
        .insert(key.session.clone());
    drop(held);
    assert!(
        h.worker
            .state
            .history
            .deferred_history_reads
            .contains_key(&key.session)
    );
    let next = generation(&h, &key) + 1;
    runtime
        .lock()
        .unwrap()
        .running
        .insert(key.session.clone(), next);
    h.worker
        .state
        .services
        .runtime
        .attach_started_runtime(&key.session, next)
        .unwrap();
    h.worker.sync_session_runtimes();
    assert!(
        !h.worker
            .state
            .history
            .deferred_history_reads
            .contains_key(&key.session)
    );
    assert!(
        !h.worker
            .state
            .history
            .history_refresh
            .contains(&key.session)
    );
    assert!(
        !h.worker
            .state
            .history
            .history_recovery
            .contains(&key.session)
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session].runtime_generation(),
        Some(next)
    );
}

#[test]
fn ordinary_model_and_thinking_confirmation_do_not_request_or_wait_for_history() {
    let h = harness();
    let id = "independent-settings";
    let registry = h.worker.state.services.registry.clone();
    registry
        .bind_session_agent(&h.workspace.workspace, SessionId::new(id), None, "pi")
        .unwrap();
    let (mut h, key) = start_with_harness(h, id);
    let stored = || registry.session_composer(&key.session).unwrap().unwrap().1;
    seed(&mut h, &key);
    assert!(stored().is_none(), "bootstrap is not an explicit choice");
    let history_reads = h.command_count("get_entries");
    let conversation = octarium_domain::ConversationSnapshot::from(
        h.worker.state.sessions.sessions[&key.session].conversation(),
    );
    for (choice, ack, selected_model, level) in [
        (
            SettingsIntent::Model(ModelChoice {
                provider: "p".into(),
                id: "b".into(),
            }),
            "set_model",
            "b",
            "high",
        ),
        (
            thinking(ThinkingLevel::Max),
            "set_thinking_level",
            "b",
            "max",
        ),
    ] {
        let previous = stored();
        intent(&mut h, &key, choice);
        reply(
            &mut h,
            &key,
            ack,
            (ack == "set_model").then(|| model(selected_model)),
        );
        reply(
            &mut h,
            &key,
            "get_state",
            Some(state(&key.session, selected_model, level)),
        );
        assert_eq!(stored(), previous, "still waiting for the model's levels");
        reply(
            &mut h,
            &key,
            "get_available_thinking_levels",
            Some(json!({"levels":["off","high","max"]})),
        );
        assert_eq!(
            h.command_count("get_entries"),
            history_reads,
            "settings must not initiate history IO"
        );
        let resource = &h.worker.state.sessions.sessions[&key.session];
        assert!(
            resource.settings.operation.is_none(),
            "settings must complete without a history reply"
        );
        assert!(resource.settings.synchronized);
        let saved = stored().unwrap();
        assert_eq!(saved, resource.settings.composer_settings());
        assert_eq!(saved.model.unwrap().id, selected_model);
        assert_eq!(saved.thinking.unwrap().as_str(), level);
        assert_eq!(
            octarium_domain::ConversationSnapshot::from(resource.conversation()),
            conversation
        );
    }
}

#[test]
fn independent_history_failure_does_not_cancel_settings_but_bootstrap_still_requires_it() {
    for bootstrap in [false, true] {
        for omitted in [false, true] {
            let (mut h, key) = started("history-error-isolation");
            if !bootstrap {
                seed(&mut h, &key);
                intent(&mut h, &key, SettingsIntent::Refresh);
            }
            reply(
                &mut h,
                &key,
                "get_state",
                Some(state(&key.session, "a", "high")),
            );
            if !bootstrap {
                h.worker.refresh_settings_history(&key.session);
            }
            let history = h.issued("get_entries");
            let failure = response_event(
                &h,
                &key,
                &history,
                "get_entries",
                omitted,
                None,
                Some("history unavailable"),
            );
            route(&mut h, failure);
            let settings = &h.worker.state.sessions.sessions[&key.session].settings;
            if bootstrap {
                assert!(
                    settings.failure.is_some(),
                    "attachment still requires history"
                );
            } else {
                assert!(
                    settings.failure.is_none(),
                    "independent history cannot fail settings"
                );
                assert!(
                    settings.operation.is_some(),
                    "settings retains its own confirmation"
                );
                reply(
                    &mut h,
                    &key,
                    "get_available_thinking_levels",
                    Some(json!({"levels":["off","high"]})),
                );
                let settings = &h.worker.state.sessions.sessions[&key.session].settings;
                assert!(settings.operation.is_none() && settings.synchronized);
            }
        }
    }
}

#[test]
fn unsent_settings_read_keeps_original_deadline_and_accepts_exactly_once_after_contention() {
    let (mut h, key) = started("deferred-settings");
    seed(&mut h, &key);
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    h.worker.bootstrap_attached_settings(&key).unwrap();
    let read = h.worker.state.sessions.sessions[&key.session]
        .settings
        .unsent_reads[0]
        .clone();
    assert!(read.bootstrap);
    let before = h.command_count("get_state");
    let now = read.deadline - std::time::Duration::from_secs(1);
    h.worker.advance_settings_reads(now, &mut Vec::new());
    let settings = &h.worker.state.sessions.sessions[&key.session].settings;
    assert_eq!(settings.unsent_reads[0].context, read.context);
    assert_eq!(settings.unsent_reads[0].deadline, read.deadline);
    assert_eq!(settings.operation.as_ref().unwrap().deadline, read.deadline);
    assert!(
        settings.bootstrap_read.is_none(),
        "unsent work owns no transport receipt"
    );
    assert!(settings.failure.is_none());
    drop(held);
    h.worker.advance_settings_reads(now, &mut Vec::new());
    h.worker.advance_settings_reads(now, &mut Vec::new());
    assert_eq!(h.command_count("get_state"), before + 1);
    let settings = &h.worker.state.sessions.sessions[&key.session].settings;
    assert!(settings.unsent_reads.is_empty());
    assert_eq!(
        settings
            .bootstrap_read
            .as_ref()
            .map(|(generation, context, _)| (*generation, *context)),
        Some((read.lease.generation, read.context))
    );
    assert!(h.worker.state.services.runtime.has_settings_read(
        &key.session,
        &h.issued("get_state"),
        read.context
    ));
}

#[test]
fn unsent_settings_reads_do_not_cross_timeout_context_or_retired_lease() {
    for boundary in ["timeout", "context", "lease"] {
        let (mut h, key) = started(boundary);
        seed(&mut h, &key);
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        h.worker.refresh_attached_settings(&key).unwrap();
        let read = h.worker.state.sessions.sessions[&key.session]
            .settings
            .unsent_reads[0]
            .clone();
        let before = h.command_count("get_state");
        if boundary == "context" {
            h.worker
                .state
                .sessions
                .sessions
                .get_mut(&key.session)
                .unwrap()
                .settings
                .context += 1;
        } else if boundary == "lease" {
            h.worker
                .state
                .services
                .runtime
                .close_session(&key.session, Some(read.lease.generation));
        }
        drop(held);
        let now = if boundary == "timeout" {
            read.deadline
        } else {
            read.deadline - std::time::Duration::from_secs(1)
        };
        h.worker.advance_settings_reads(now, &mut Vec::new());
        h.worker.advance_settings_reads(now, &mut Vec::new());
        assert_eq!(h.command_count("get_state"), before, "{boundary}");
        let settings = &h.worker.state.sessions.sessions[&key.session].settings;
        assert!(settings.unsent_reads.is_empty(), "{boundary}");
        if boundary == "timeout" {
            assert!(settings.operation.is_none());
            assert!(matches!(
                settings.failure.as_ref().map(|failure| &failure.kind),
                Some(SettingsFailureKind::Sync)
            ));
        }
    }
}

#[test]
fn actual_settings_transport_refusal_is_not_retried_as_lock_contention() {
    let (mut h, key) = started("settings-refused");
    seed(&mut h, &key);
    let runtime = h.worker.state.services.runtime.test_runtime();
    runtime.lock().unwrap().send_error =
        Some(octarium_agent_protocol::AgentCommandError::Backpressure {
            session_id: key.session.clone(),
            capacity: 1,
        });
    let before = h.command_count("get_state");
    assert!(h.worker.refresh_attached_settings(&key).is_err());
    runtime.lock().unwrap().send_error = None;
    h.worker
        .advance_settings_reads(std::time::Instant::now(), &mut Vec::new());
    assert_eq!(h.command_count("get_state"), before);
    let settings = &h.worker.state.sessions.sessions[&key.session].settings;
    assert!(settings.unsent_reads.is_empty());
    assert!(settings.operation.is_none());
    assert!(settings.failure.is_some());
}

#[test]
fn unopened_settings_requests_complete_not_open_without_disturbing_bootstrap() {
    let (mut h, opened) = started("opened");
    let request = h.issued("get_state");
    let context = h.worker.state.sessions.sessions[&opened.session]
        .settings
        .context;
    let receipt = h
        .worker
        .state
        .services
        .runtime
        .test_pending_command(&opened.session, &request)
        .unwrap()
        .clone();
    let marker = h.worker.state.sessions.sessions[&opened.session]
        .settings
        .bootstrap_read
        .clone();
    let commands = h.trace.lock().unwrap().commands.clone();
    let sessions = h.worker.state.sessions.sessions.len();
    let missing = h.session_key("not-open");
    for intent in [
        SettingsIntent::Refresh,
        SettingsIntent::Retry,
        SettingsIntent::Model(ModelChoice {
            provider: "p".into(),
            id: "b".into(),
        }),
        thinking(ThinkingLevel::Max),
    ] {
        let handle = h
            .backend
            .command(Command::Settings {
                session: missing.clone(),
                intent,
            })
            .unwrap();
        h.worker.run_once();
        let RequestPoll::Ready(Err(error)) = handle.try_poll().unwrap() else {
            panic!("unopened settings request must complete with its structured error");
        };
        assert_eq!(error.code, octarium_api::ErrorCode::NotOpen);
        assert_eq!(error.detail, "session is not open");
        assert!(!h.worker.state.sessions.contains(&missing.session));
        assert_eq!(h.worker.state.sessions.sessions.len(), sessions);
        assert_eq!(h.trace.lock().unwrap().commands, commands);
        assert_eq!(
            h.worker.state.sessions.sessions[&opened.session]
                .settings
                .context,
            context
        );
        assert_eq!(
            h.worker.state.sessions.sessions[&opened.session]
                .settings
                .bootstrap_read,
            marker
        );
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .test_pending_command(&opened.session, &request),
            Some(&receipt)
        );
        let adapter = h.worker.state.services.runtime.test_runtime();
        let runtime = adapter.lock().unwrap();
        assert_eq!(runtime.start_calls, 1);
        assert!(!runtime.running.contains_key(&missing.session));
        assert!(
            !h.worker
                .state
                .services
                .runtime
                .is_starting(&missing.session)
        );
        assert!(runtime.stop_calls.is_empty());
    }
    let mut foreign = missing;
    foreign.workspace = h.session_key("scope").workspace;
    foreign.workspace.workspace =
        crate::domain::workspace::WorkspaceId::parse("other-workspace").unwrap();
    let handle = h
        .backend
        .command(Command::Settings {
            session: foreign,
            intent: SettingsIntent::Refresh,
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::WrongBackend)
    );
    assert_eq!(h.trace.lock().unwrap().commands, commands);
}

#[test]
fn replaced_bootstrap_context_and_retired_generation_refuse_stale_reads() {
    let (mut h, key) = started("stale-bootstrap");
    let old = h.worker.state.sessions.sessions[&key.session]
        .settings
        .bootstrap_read
        .clone()
        .unwrap();
    h.worker.refresh_attached_settings(&key).unwrap();
    let context = h.worker.state.sessions.sessions[&key.session]
        .settings
        .context;
    let request = h.issued("get_state");
    assert_ne!(context, old.1);
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .bootstrap_read
            .is_none()
    );
    let command = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Model(ModelChoice {
                provider: "p".into(),
                id: "b".into(),
            }),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(command.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Busy)
    );
    assert_eq!(h.command_count("set_model"), 0);
    assert!(
        h.worker
            .state
            .services
            .runtime
            .has_settings_read(&key.session, &request, context)
    );
    let exit = RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation: old.0,
        kind: RuntimeEventKind::Exited { code: Some(1) },
    };
    route(&mut h, exit);
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .bootstrap_read
            .is_none()
    );
    let event = RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation: old.0,
        kind: RuntimeEventKind::Record(DecodedRecord::Response(RpcResponse {
            id: Some(old.2),
            command: Some("get_state".into()),
            success: true,
            data: Some(state(&key.session, "b", "max")),
            error: None,
            raw: json!({"type":"response"}),
        })),
    };
    route(&mut h, event);
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .confirmed
            .is_none()
    );
    assert_eq!(h.command_count("set_model"), 0);
}

#[test]
fn explicit_refresh_and_accepted_setter_remain_single_flight() {
    let (mut h, key) = started("single-flight");
    seed(&mut h, &key);
    intent(&mut h, &key, SettingsIntent::Refresh);
    let request = h.issued("get_state");
    let context = h.worker.state.sessions.sessions[&key.session]
        .settings
        .context;
    let before = h.command_count("set_model");
    let command = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Model(ModelChoice {
                provider: "p".into(),
                id: "b".into(),
            }),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(command.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Busy)
    );
    assert_eq!(h.command_count("set_model"), before);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .context,
        context
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .has_settings_read(&key.session, &request, context)
    );
    reply(
        &mut h,
        &key,
        "get_state",
        Some(state(&key.session, "a", "high")),
    );
    reply(
        &mut h,
        &key,
        "get_available_thinking_levels",
        Some(json!({"levels":["off","high"]})),
    );
    reply(
        &mut h,
        &key,
        "get_entries",
        Some(json!({"entries":[],"leafId":null})),
    );
    intent(&mut h, &key, thinking(ThinkingLevel::Max));
    let setter = h.issued("set_thinking_level");
    let context = h.worker.state.sessions.sessions[&key.session]
        .settings
        .context;
    let count = h.trace.lock().unwrap().commands.len();
    let command = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Model(ModelChoice {
                provider: "p".into(),
                id: "b".into(),
            }),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(command.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Busy)
    );
    assert_eq!(h.trace.lock().unwrap().commands.len(), count);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .context,
        context
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .test_pending_command(&key.session, &setter)
            .is_some()
    );
}

#[test]
fn settings_timeout_preserves_history_receipt_for_late_reply_and_retry() {
    let (mut h, key) = started("s");
    h.worker
        .send_history_read(
            &key.session,
            crate::pi::agent::commands::intent_from_command(json!({"type":"get_entries"})).unwrap(),
        )
        .unwrap()
        .expect("accepted history read");
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .confirmed
            .is_none()
    );
    let history_request = h.issued("get_entries");
    let now = std::time::Instant::now();
    let context = h
        .worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .begin(SettingsStage::Synchronizing, now);
    h.worker
        .state
        .services
        .runtime
        .set_settings_context(&key.session, context);
    h.worker
        .tick_settings(now + std::time::Duration::from_secs(31), &mut Vec::new());
    assert!(
        h.worker
            .state
            .services
            .runtime
            .test_pending_command(&key.session, &history_request)
            .is_some()
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .failure
            .as_ref()
            .unwrap()
            .kind,
        SettingsFailureKind::Sync
    );
    intent(&mut h, &key, SettingsIntent::Refresh);
    reply(
        &mut h,
        &key,
        "get_state",
        Some(state(&key.session, "a", "high")),
    );
    // Independent explicit refresh coalesces behind the retained history read.
    h.worker.refresh_settings_history(&key.session);
    assert!(
        h.worker
            .state
            .history
            .history_refresh
            .contains(&key.session)
    );
    assert_eq!(h.issued("get_entries"), history_request);
    reply(
        &mut h,
        &key,
        "get_entries",
        Some(json!({"entries":[],"leafId":null})),
    );
    assert_ne!(h.issued("get_entries"), history_request);
    reply(
        &mut h,
        &key,
        "get_available_thinking_levels",
        Some(json!({"levels":["off","high"]})),
    );
    reply(
        &mut h,
        &key,
        "get_entries",
        Some(json!({"entries":[],"leafId":null})),
    );
    let settings = &h.worker.state.sessions.sessions[&key.session].settings;
    assert!(settings.operation.is_none() && settings.failure.is_none());
}

#[test]
fn dormant_model_choice_does_not_mutate_a_detached_runtime_confirmation() {
    let mut h = harness();
    let key = h.session_key("s");
    h.worker.open_session(key.clone()).unwrap();
    {
        let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
        resource.settings.confirmed = Some(
            crate::test_support::decode_agent_selection(state(&key.session, "a", "high")).unwrap(),
        );
        resource.settings.models = vec![decode_model(model("a")).unwrap()];
        resource.settings.local_capabilities = vec![octarium_agent_protocol::ModelCapabilities {
            model: decode_model(model("a")).unwrap().identity(),
            levels: vec![ThinkingLevel::Off, ThinkingLevel::High],
            default_thinking: ThinkingLevel::High,
            continuation_thinking: ThinkingLevel::Low,
            virtual_model: false,
        }];
    }
    intent(
        &mut h,
        &key,
        SettingsIntent::Model(ModelChoice {
            provider: "p".into(),
            id: "a".into(),
        }),
    );
    let settings = &h.worker.state.sessions.sessions[&key.session].settings;
    assert!(settings.operation.is_none() && settings.local_explicit && !settings.runtime_confirmed);
    h.run_jobs();
    h.worker.pump();
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .start_calls,
        0
    );
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn late_startup_state_and_old_levels_cannot_replace_model_default() {
    let mut h = harness();
    let a = h.session_key("a");
    let b = h.session_key("b");
    h.worker.open_session(a.clone()).unwrap();
    h.worker.open_session(b.clone()).unwrap();
    h.worker
        .state
        .services
        .runtime
        .ensure_runtime(&a.session, Default::default())
        .expect("the start request is accepted");
    h.run_jobs();
    h.worker.pump();
    assert!(
        h.worker.state.sessions.sessions[&a.session].has_runtime(),
        "the start worker attached a generation"
    );
    let old_state = h.issued("get_state");
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&a.session)
        .unwrap()
        .settings
        .models = vec![decode_model(model("b")).unwrap()];
    intent(
        &mut h,
        &a,
        SettingsIntent::Model(ModelChoice {
            provider: "p".into(),
            id: "b".into(),
        }),
    );
    reply(&mut h, &a, "set_model", Some(model("b")));
    reply(
        &mut h,
        &a,
        "get_state",
        Some(state(&a.session, "b", "minimal")),
    );
    let old_levels = h.issued("get_available_thinking_levels");
    let event = RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: a.session.clone(),
        generation: generation(&h, &a),
        kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(
            PiEvent::ThinkingLevelChanged {
                level: ThinkingLevel::Low.into(),
            },
        ))),
    };
    let history_before = crate::domain::ConversationSnapshot::from(
        h.worker.state.sessions.sessions[&a.session].conversation(),
    );
    route(&mut h, event);
    assert_eq!(
        crate::domain::ConversationSnapshot::from(
            h.worker.state.sessions.sessions[&a.session].conversation(),
        ),
        history_before,
        "live thinking notification must not change the history facet"
    );
    reply(&mut h, &a, "get_state", Some(state(&a.session, "b", "low")));
    let event = response_event(
        &h,
        &a,
        &old_state,
        "get_state",
        true,
        Some(state(&a.session, "a", "high")),
        None,
    );
    route(&mut h, event);
    let event = response_event(
        &h,
        &a,
        &old_levels,
        "get_available_thinking_levels",
        true,
        Some(json!({"levels":["max"]})),
        None,
    );
    route(&mut h, event);
    assert!(
        h.worker.state.sessions.sessions[&a.session]
            .settings
            .levels
            .is_empty()
    );
    reply(
        &mut h,
        &a,
        "get_available_thinking_levels",
        Some(json!({"levels":["off","low"]})),
    );
    h.worker.refresh_settings_history(&a.session);
    reply(
        &mut h,
        &a,
        "get_entries",
        Some(
            json!({"entries":[{"id":"history","type":"model_change","provider":"p","modelId":"a"}],"leafId":"history"}),
        ),
    );
    h.worker.refresh_settings_history(&a.session);
    reply(
        &mut h,
        &a,
        "get_entries",
        Some(json!({"entries":[],"leafId":"history"})),
    );
    let confirmed = h.worker.state.sessions.sessions[&a.session]
        .settings
        .confirmed
        .as_ref()
        .unwrap();
    assert_eq!(confirmed.model.as_ref().unwrap().id.clone(), "b");
    assert_eq!(confirmed.thinking_level.clone(), Some(ThinkingLevel::Low));
    assert!(
        h.worker.state.sessions.sessions[&b.session]
            .settings
            .confirmed
            .is_none()
    );
    assert!(
        h.trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .all(|(owner, _, _)| owner == &a.session)
    );
}

#[test]
fn ack_then_confirm_noop_clamp_and_read_only_retry() {
    let (mut h, key) = started("s");
    seed(&mut h, &key);
    intent(&mut h, &key, thinking(ThinkingLevel::Max));
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .apply_session_event(
            (PiEvent::ThinkingLevelChanged {
                level: ThinkingLevel::Minimal.into(),
            })
            .into(),
        );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .confirmed
            .as_ref()
            .unwrap()
            .thinking_level
            .clone(),
        Some(ThinkingLevel::High)
    );
    let before = h.trace.lock().unwrap().commands.len();
    intent(&mut h, &key, thinking(ThinkingLevel::High));
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .operation
            .as_ref()
            .unwrap()
            .stage,
        SettingsStage::Setting
    );
    assert_eq!(before, h.trace.lock().unwrap().commands.len());
    assert_eq!(
        h.trace.lock().unwrap().commands.last().unwrap().2["type"],
        "set_thinking_level"
    );
    reply(&mut h, &key, "set_thinking_level", None);
    assert_eq!(
        h.trace.lock().unwrap().commands.last().unwrap().2["type"],
        "get_state"
    );
    reply(
        &mut h,
        &key,
        "get_state",
        Some(state(&key.session, "a", "high")),
    ); // clamped/no-op effective result
    let levels = h.issued("get_available_thinking_levels");
    let event = response_event(
        &h,
        &key,
        &levels,
        "levels",
        false,
        None,
        Some("read failed"),
    );
    route(&mut h, event);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .failure
            .as_ref()
            .unwrap()
            .kind
            .clone(),
        SettingsFailureKind::Sync
    );
    let setters = h.command_count("set_thinking_level");
    intent(&mut h, &key, SettingsIntent::Retry);
    reply(
        &mut h,
        &key,
        "get_state",
        Some(state(&key.session, "a", "high")),
    );
    reply(
        &mut h,
        &key,
        "get_available_thinking_levels",
        Some(json!({"levels":["off","high","max"]})),
    );
    reply(
        &mut h,
        &key,
        "get_entries",
        Some(json!({"entries":[],"leafId":null})),
    );
    // Coalesced retry must wait for the second incremental history read.
    if h.worker.state.sessions.sessions[&key.session]
        .settings
        .operation
        .is_some()
    {
        reply(
            &mut h,
            &key,
            "get_entries",
            Some(json!({"entries":[],"leafId":null})),
        );
    }
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .operation
            .is_none()
    );
    assert_eq!(setters, h.command_count("set_thinking_level"));
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .confirmed
            .as_ref()
            .unwrap()
            .thinking_level
            .clone(),
        Some(ThinkingLevel::High)
    );
}

#[test]
fn settings_history_is_serialized_recovers_once_and_preserves_leaf() {
    let (mut h, key) = started("s");
    seed(&mut h, &key);
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .last_entry_id = Some("invalid".into());
    intent(&mut h, &key, thinking(ThinkingLevel::Max));
    reply(&mut h, &key, "set_thinking_level", None);
    reply(
        &mut h,
        &key,
        "get_state",
        Some(state(&key.session, "a", "max")),
    );
    reply(
        &mut h,
        &key,
        "get_available_thinking_levels",
        Some(json!({"levels":["off","max"]})),
    );
    h.worker.refresh_settings_history(&key.session);
    let incremental = h.issued("get_entries");
    let event = response_event(
        &h,
        &key,
        &incremental,
        "get_entries",
        false,
        None,
        Some("Entry not found"),
    );
    route(&mut h, event);
    assert!(
        h.trace
            .lock()
            .unwrap()
            .commands
            .last()
            .unwrap()
            .2
            .get("since")
            .is_none()
    );
    let full = h.issued("get_entries");
    let batch = json!({"entries":[{"id":"m","type":"model_change","provider":"p","modelId":"a"},{"id":"t","parentId":"m","type":"thinking_level_change","thinkingLevel":"max"}],"leafId":"t"});
    reply(&mut h, &key, "get_entries", Some(batch.clone()));
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .operation
            .is_none()
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .last_entry_id
            .clone(),
        Some("t".into())
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .leaf_id
            .clone(),
        Some("t".into())
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .timeline
            .len(),
        2
    );
    let event = response_event(
        &h,
        &key,
        &full,
        "get_entries",
        true,
        Some(json!({"entries":[],"leafId":"m"})),
        None,
    );
    route(&mut h, event);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .leaf_id
            .clone(),
        Some("t".into())
    );
    h.worker
        .send_history_read(
            &key.session,
            crate::pi::agent::commands::intent_from_command(
                json!({"type":"get_entries","since":"t"}),
            )
            .unwrap(),
        )
        .unwrap()
        .expect("accepted history read");
    reply(&mut h, &key, "get_entries", Some(batch));
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .timeline
            .len(),
        2
    );
}

#[test]
fn model_and_thinking_changes_during_active_work_remain_single_flight_and_confirmed() {
    use crate::domain::{ConversationPhase, RuntimeState};
    for phase in [
        ConversationPhase::Streaming,
        ConversationPhase::Retrying,
        ConversationPhase::Compacting,
    ] {
        let (mut h, key) = started("s");
        seed(&mut h, &key);
        let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
        resource.set_runtime_state(RuntimeState::Running);
        resource.conversation_mut().phase = phase.clone();
        let assert_active = |h: &Harness| {
            let resource = &h.worker.state.sessions.sessions[&key.session];
            assert_eq!(resource.conversation().phase, phase);
            assert_eq!(resource.summary().runtime_state, RuntimeState::Running);
        };
        let reads = h.command_count("get_state");
        intent(
            &mut h,
            &key,
            SettingsIntent::Model(ModelChoice {
                provider: "p".into(),
                id: "b".into(),
            }),
        );
        assert_eq!(h.command_count("set_model"), 1, "{phase:?}");
        assert_active(&h);
        assert_eq!(h.command_count("get_state"), reads, "wait for setter ack");
        assert_eq!(
            h.worker.state.sessions.sessions[&key.session]
                .settings
                .displayed()
                .unwrap()
                .model
                .as_ref()
                .unwrap()
                .id,
            "a",
            "transport acceptance must not confirm the choice"
        );
        intent(&mut h, &key, thinking(ThinkingLevel::Max));
        assert_eq!(h.command_count("set_thinking_level"), 0, "single flight");
        reply(&mut h, &key, "set_model", Some(model("b")));
        assert_active(&h);
        assert_eq!(
            h.worker.state.sessions.sessions[&key.session]
                .settings
                .displayed()
                .unwrap()
                .model
                .as_ref()
                .unwrap()
                .id,
            "a",
            "acknowledgement alone must not confirm the model"
        );
        assert_eq!(h.command_count("get_state"), reads + 1);
        reply(
            &mut h,
            &key,
            "get_state",
            Some(state(&key.session, "b", "high")),
        );
        assert_active(&h);
        reply(
            &mut h,
            &key,
            "get_available_thinking_levels",
            Some(json!({"levels":["off","high","max"]})),
        );
        assert_active(&h);
        h.worker.refresh_settings_history(&key.session);
        reply(
            &mut h,
            &key,
            "get_entries",
            Some(
                json!({"entries":[{"id":"model-b","type":"model_change","provider":"p","modelId":"b"}],"leafId":"model-b"}),
            ),
        );
        assert_active(&h);
        assert!(
            h.worker.state.sessions.sessions[&key.session]
                .settings
                .operation
                .is_none()
        );
        assert_eq!(
            h.worker.state.sessions.sessions[&key.session]
                .settings
                .confirmed
                .as_ref()
                .unwrap()
                .model
                .as_ref()
                .unwrap()
                .id,
            "b"
        );

        intent(&mut h, &key, thinking(ThinkingLevel::Max));
        assert_eq!(h.command_count("set_thinking_level"), 1, "{phase:?}");
        assert_eq!(
            h.trace.lock().unwrap().commands.last().unwrap().2["level"],
            "max"
        );
        assert_eq!(
            h.command_count("get_state"),
            reads + 1,
            "wait for thinking ack"
        );
        reply(&mut h, &key, "set_thinking_level", None);
        assert_active(&h);
        reply(
            &mut h,
            &key,
            "get_state",
            Some(state(&key.session, "b", "max")),
        );
        assert_active(&h);
        reply(
            &mut h,
            &key,
            "get_available_thinking_levels",
            Some(json!({"levels":["off","high","max"]})),
        );
        assert_active(&h);
        h.worker.refresh_settings_history(&key.session);
        reply(
            &mut h,
            &key,
            "get_entries",
            Some(
                json!({"entries":[{"id":"thinking-max","parentId":"model-b","type":"thinking_level_change","thinkingLevel":"max"}],"leafId":"thinking-max"}),
            ),
        );
        assert_active(&h);
        let resource = &h.worker.state.sessions.sessions[&key.session];
        assert!(resource.settings.operation.is_none());
        assert_eq!(
            resource.settings.confirmed.as_ref().unwrap().thinking_level,
            Some(ThinkingLevel::Max)
        );
        assert_eq!(
            resource.conversation().last_entry_id.as_deref(),
            Some("thinking-max")
        );
        assert_eq!(
            resource.conversation().leaf_id.as_deref(),
            Some("thinking-max")
        );
        let adapter = h.worker.state.services.runtime.test_runtime();
        let runtime = adapter.lock().unwrap();
        assert_eq!(runtime.start_calls, 1);
        assert!(runtime.stop_calls.is_empty());
        assert_eq!(h.command_count("abort"), 0);
        assert_eq!(h.command_count("prompt"), 0);
    }
}

/// Supplemental owned-runtime control, not a replacement for the retained
/// controller provider-error original or its final UI read-borrow obligation.
#[test]
fn registered_provider_failure_allows_model_change_before_agent_settled() {
    let (mut h, key) = started("failed-settings");
    seed(&mut h, &key);
    let live = generation(&h, &key);
    route(
        &mut h,
        RuntimeEvent {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation: live,
            kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(PiEvent::AgentStart))),
        },
    );
    route(
        &mut h,
        RuntimeEvent {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation: live,
            kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(PiEvent::MessageEnd {
                message: crate::pi::protocol::normalize_message(
                    json!({"role":"assistant","content":[],
                    "stopReason":"error","errorMessage":"stream failed"}),
                ),
            }))),
        },
    );
    let choice = SettingsIntent::Model(ModelChoice {
        provider: "p".into(),
        id: "b".into(),
    });
    let count = h.trace.lock().unwrap().commands.len();
    intent(&mut h, &key, choice);
    assert_eq!(h.trace.lock().unwrap().commands.len(), count + 1);
    assert_eq!(h.command_count("set_model"), 1);
    route(
        &mut h,
        RuntimeEvent {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation: live,
            kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(PiEvent::AgentSettled))),
        },
    );
    assert_eq!(
        h.command_count("set_model"),
        1,
        "settlement must not replay the setter"
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .phase,
        crate::domain::ConversationPhase::Failed
    );
    let trace = h.trace.lock().unwrap();
    let command = &trace
        .commands
        .iter()
        .find(|(_, _, command)| command["type"] == "set_model")
        .expect("model choice after failure must reach Pi")
        .2;
    assert_eq!(command["modelId"], "b");
    let adapter = h.worker.state.services.runtime.test_runtime();
    let runtime = adapter.lock().unwrap();
    assert_eq!(runtime.start_calls, 1);
    assert!(runtime.stop_calls.is_empty());
}

#[test]
fn an_offline_model_is_selectable_whatever_levels_its_catalog_entry_names() {
    let mut h = harness();
    let key = h.session_key("s");
    h.worker.open_session(key.clone()).unwrap();
    let sonnet = decode_model(model("sonnet")).unwrap();
    let opus = decode_model(model("opus")).unwrap();
    {
        let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
        resource.settings.catalog_loaded = true;
        resource.settings.models = vec![sonnet.clone(), opus.clone()];
        resource.settings.local_capabilities = vec![
            // An ACP agent that advertises no thinking list for this model.
            octarium_agent_protocol::ModelCapabilities {
                model: sonnet.identity(),
                levels: Vec::new(),
                default_thinking: ThinkingLevel::Off,
                continuation_thinking: ThinkingLevel::Off,
                virtual_model: false,
            },
            // An ACP agent that names its levels opaquely.
            octarium_agent_protocol::ModelCapabilities {
                model: opus.identity(),
                levels: vec![ThinkingLevel::Off, ThinkingLevel::from("none")],
                default_thinking: ThinkingLevel::from("none"),
                continuation_thinking: ThinkingLevel::from("none"),
                virtual_model: false,
            },
        ];
    }
    intent(
        &mut h,
        &key,
        SettingsIntent::Model(ModelChoice {
            provider: "p".into(),
            id: "sonnet".into(),
        }),
    );
    {
        let settings = &h.worker.state.sessions.sessions[&key.session].settings;
        assert!(settings.failure.is_none(), "{:?}", settings.failure);
        let local = settings.local.as_ref().expect("offline selection");
        assert_eq!(local.model.as_ref().map(|m| m.id.as_str()), Some("sonnet"));
        assert!(local.thinking_level.is_none());
        assert!(settings.levels.is_empty());
    }
    intent(
        &mut h,
        &key,
        SettingsIntent::Model(ModelChoice {
            provider: "p".into(),
            id: "opus".into(),
        }),
    );
    {
        let settings = &h.worker.state.sessions.sessions[&key.session].settings;
        assert!(settings.failure.is_none(), "{:?}", settings.failure);
        assert_eq!(
            settings
                .local
                .as_ref()
                .and_then(|selection| selection.thinking_level.as_ref())
                .map(ThinkingLevel::as_str),
            Some("none"),
            "the catalog's own default level is applied"
        );
        assert_eq!(settings.levels.len(), 2);
    }
    // A level the catalog never listed for this model stays refused.
    intent(&mut h, &key, thinking(ThinkingLevel::High));
    let settings = &h.worker.state.sessions.sessions[&key.session].settings;
    assert!(settings.failure.is_some(), "an unlisted level is refused");
}
