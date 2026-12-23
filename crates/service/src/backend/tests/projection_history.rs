//! Original controller projection cases driven by the composed Backend owner.
use octarium_agent_protocol::AgentObservation;
use octarium_api::SessionKey;
use octarium_domain::{ActivityState, TimelineItem};
use octarium_pi::{
    self as pi,
    process::RuntimeEventKind,
    protocol::{DecodedRecord, PiEvent},
};
use serde_json::{Value, json};

use super::*;

mod ended_history;
mod entry_appended;
mod incremental_order;
mod neutral_runtime;
mod response_lifecycle;
mod source_fence;

fn attached() -> (Harness, SessionKey, u64) {
    started_for_projection()
}

fn event(key: &SessionKey, generation: u64, event: PiEvent) -> RuntimeEvent {
    RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(event))),
    }
}

/// Let the Backend pump claim the poll result, correlate it, and project it.
fn deliver(h: &mut Harness, events: Vec<RuntimeEvent>) {
    // Saved opening can finish a preexisting empty poll. Claim it before
    // scheduling this transport batch, so a missed poll cannot hide the batch.
    h.worker.inner.pump();
    h.trace.lock().unwrap().events.extend(events);
    h.worker.state.services.runtime.request_poll();
    h.run_jobs();
    h.worker.inner.pump();
}

fn response(
    key: &SessionKey,
    generation: u64,
    request: &str,
    command: &str,
    success: bool,
    data: Option<Value>,
    error: Option<&str>,
) -> RuntimeEvent {
    let mut raw = json!({"type":"response","id":request,"command":command,"success":success});
    if let Some(data) = data {
        raw["data"] = data;
    }
    if let Some(error) = error {
        raw["error"] = error.into();
    }
    RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Record(pi::protocol::decode_record(raw)),
    }
}

fn history(entries: Value, leaf: &str) -> Value {
    json!({"leafId":leaf,"entries":entries})
}

/// Complete the real issued state read so canonical attachment issues history.
fn startup_history(h: &mut Harness, key: &SessionKey, generation: u64) -> String {
    let state = h.issued("get_state");
    deliver(
        h,
        vec![response(
            key,
            generation,
            &state,
            "get_state",
            true,
            Some(super::effective_state(key, "high")),
            None,
        )],
    );
    h.issued("get_entries")
}

/// No Prompt or synthetic attachment: execute the registered startup job and
/// claim its original completion before reading the real generation.
fn started_for_projection() -> (Harness, SessionKey, u64) {
    started_for_projection_with_file(None)
}
fn started_for_projection_with_file(file: Option<&str>) -> (Harness, SessionKey, u64) {
    let mut h = harness();
    h.trace.lock().unwrap().native_file = file.map(Into::into);
    let key = h.session_key("session-1");
    h.worker.open_session(key.clone()).unwrap();
    h.worker
        .state
        .services
        .runtime
        .ensure_runtime(&key.session, RecordedSelection::default())
        .expect("the start request is accepted");
    h.run_jobs();
    h.worker.inner.pump();
    assert!(
        h.worker.state.sessions.sessions[&key.session].has_runtime(),
        "the start worker attached a generation"
    );
    let generation = h
        .worker
        .state
        .services
        .runtime
        .generation(&key.session)
        .unwrap();
    (h, key, generation)
}

fn resource_diagnostics(h: &Harness, key: &SessionKey) -> Vec<String> {
    h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Diagnostic { message, .. } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn correlated_state_names_clear_explicit_title_and_keep_first_prompt() {
    let (mut h, key, runtime_generation) = started_for_projection();
    let id = key.session.clone();
    deliver(
        &mut h,
        vec![event(
            &key,
            runtime_generation,
            PiEvent::MessageEnd {
                message: pi::protocol::normalize_message(
                    json!({"role":"user","content":"first prompt"}),
                ),
            },
        )],
    );
    for value in [
        Some(json!("Saved")),
        Some(json!(null)),
        Some(json!("\u{feff}")),
        None,
        Some(json!(12)),
    ] {
        h.worker
            .state
            .sessions
            .sessions
            .get_mut(&id)
            .unwrap()
            .set_observed_name(Some("Previous".into()));
        let request = h
            .worker
            .state
            .services
            .runtime
            .send_command(
                &id,
                pi::agent::commands::intent_from_command(json!({"type":"get_state"})).unwrap(),
            )
            .unwrap();
        let mut data = json!({"sessionId":id.0});
        if let Some(value) = value.clone() {
            data["sessionName"] = value;
        }
        deliver(
            &mut h,
            vec![response(
                &key,
                runtime_generation,
                &request,
                "get_state",
                true,
                Some(data),
                None,
            )],
        );
        let expected = match value {
            Some(Value::String(ref s)) if s == "Saved" => "Saved",
            Some(Value::Number(_)) => "Previous",
            _ => "first prompt",
        };
        assert_eq!(
            h.worker.state.sessions.sessions[&id]
                .summary()
                .display_name_or("Untitled session")
                .to_owned(),
            expected
        );
    }
}

#[test]
fn a_response_id_is_correlated_with_the_command_that_was_actually_sent() {
    let (mut h, key, runtime_generation) = started_for_projection();
    // Canonical initialization serializes state before history; complete the
    // actual initial state request to retain the original one-history precondition.
    startup_history(&mut h, &key, runtime_generation);
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .last_entry_id = Some("e1".into());
    let request = h
        .worker
        .state
        .services
        .runtime
        .send_command(
            &key.session,
            pi::agent::commands::intent_from_command(json!({"type":"get_state"})).unwrap(),
        )
        .expect("sent");
    // The payload claims `get_entries`, but this id belongs to `get_state`.
    deliver(
        &mut h,
        vec![response(
            &key,
            runtime_generation,
            &request,
            "get_entries",
            false,
            None,
            Some("nope"),
        )],
    );
    assert!(
        resource_diagnostics(&h, &key)
            .iter()
            .any(|message| message.contains("Agent command get_state failed: nope"))
    );
    let command_types = h
        .trace
        .lock()
        .expect("fake runtime")
        .commands
        .iter()
        .map(|(_, _, command)| command["type"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        command_types
            .iter()
            .filter(|kind| kind.as_str() == "get_entries")
            .count(),
        1,
        "a mismatched verb must not trigger history recovery"
    );
}

#[test]
fn get_state_updates_the_session_name_and_file() {
    let (mut h, key, runtime_generation) =
        started_for_projection_with_file(Some("/sessions/session-1.jsonl"));
    let request = h.issued("get_state");
    deliver(
        &mut h,
        vec![response(
            &key,
            runtime_generation,
            &request,
            "get_state",
            true,
            Some(json!({
                "sessionId":"session-1",
                "sessionName":"Renamed from Pi",
                "sessionFile":"/sessions/session-1.jsonl"
            })),
            None,
        )],
    );
    let resource = &h.worker.state.sessions.sessions[&key.session];
    assert_eq!(
        resource.summary().name.clone(),
        Some("Renamed from Pi".to_owned())
    );
    assert_eq!(
        resource.summary().session_file.clone(),
        Some(PathBuf::from("/sessions/session-1.jsonl"))
    );
    assert_eq!(
        resource.runtime_state().clone(),
        octarium_domain::RuntimeState::Starting
    );
}

#[test]
fn a_direct_bash_result_updates_its_activity() {
    let (mut h, key, runtime_generation) = started_for_projection();
    let request = h
        .worker
        .state
        .services
        .runtime
        .send_command(
            &key.session,
            pi::agent::commands::intent_from_command(json!({"type":"bash","command":"ls"}))
                .unwrap(),
        )
        .expect("sent");
    // Pi announces the direct command before the response.
    deliver(
        &mut h,
        vec![event(
            &key,
            runtime_generation,
            PiEvent::BashUpdate {
                raw: json!({"id": request.clone()}),
            },
        )],
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .activities[&request]
            .state,
        ActivityState::Running
    );
    deliver(
        &mut h,
        vec![response(
            &key,
            runtime_generation,
            &request,
            "bash",
            true,
            Some(json!({"output":"done"})),
            None,
        )],
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .activities[&request]
            .state,
        ActivityState::Succeeded
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .activities[&request]
            .latest
            .clone(),
        Some(json!({"output":"done"}))
    );
}

#[test]
fn a_failed_command_produces_a_resource_diagnostic() {
    let (mut h, key, runtime_generation) = started_for_projection();
    let request = h.issued("get_state");
    deliver(
        &mut h,
        vec![response(
            &key,
            runtime_generation,
            &request,
            "get_state",
            false,
            None,
            Some("boom"),
        )],
    );
    assert!(
        resource_diagnostics(&h, &key)
            .iter()
            .any(|message| message.contains("Agent command get_state failed: boom"))
    );
}

#[test]
fn duplicate_bash_response_cannot_rewrite_the_completed_activity() {
    let (mut h, key, generation) = started_for_projection();
    let request = h
        .worker
        .state
        .services
        .runtime
        .send_command(
            &key.session,
            pi::agent::commands::intent_from_command(json!({"type":"bash","command":"ls"}))
                .unwrap(),
        )
        .unwrap();
    deliver(
        &mut h,
        vec![event(
            &key,
            generation,
            PiEvent::BashUpdate {
                raw: json!({"id": request.clone()}),
            },
        )],
    );
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "bash",
            true,
            Some(json!({"output":"done"})),
            None,
        )],
    );
    let before = h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .timeline
        .len();
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "get_state",
            false,
            Some(json!({"output":"wrong"})),
            Some("duplicate failure"),
        )],
    );
    let resource = &h.worker.state.sessions.sessions[&key.session];
    assert_eq!(
        resource.conversation().activities[&request].state,
        ActivityState::Succeeded
    );
    assert_eq!(
        resource.conversation().activities[&request].latest.clone(),
        Some(json!({"output":"done"}))
    );
    assert_eq!(resource.conversation().timeline.len(), before);
}

#[test]
fn metadata_titles_update_inactive_owner_and_reject_quarantined_generation() {
    let (mut h, key, generation) = attached();
    let other = h.session_key("session-2");
    h.worker.open_session(other).unwrap();
    // Explicit canonical presentation precondition, independent of UI painting.
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .set_active(false);
    let r = &h.worker.state.sessions.sessions[&key.session];
    let initial = (
        r.transcript_revision().sources,
        r.transcript_revision().stream,
        r.conversation().timeline.len(),
    );
    deliver(
        &mut h,
        vec![event(
            &key,
            generation,
            PiEvent::SessionInfoChanged {
                name: Some("Saved".into()),
            },
        )],
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .display_name_or("Untitled session")
            .to_owned(),
        "Saved"
    );
    deliver(
        &mut h,
        vec![event(
            &key,
            generation,
            PiEvent::SessionInfoChanged { name: None },
        )],
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .name
            .is_none()
    );
    h.worker
        .state
        .services
        .runtime
        .quarantine(&key.session, generation);
    deliver(
        &mut h,
        vec![event(
            &key,
            generation,
            PiEvent::SessionInfoChanged {
                name: Some("Rejected".into()),
            },
        )],
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .name
            .is_none()
    );
    let r = &h.worker.state.sessions.sessions[&key.session];
    assert_eq!(
        (
            r.transcript_revision().sources,
            r.transcript_revision().stream,
            r.conversation().timeline.len()
        ),
        initial
    );
}

#[test]
fn get_entries_projects_full_then_incremental_history_and_applies_the_session_name() {
    let (mut h, key, runtime_generation) = attached();
    let full = startup_history(&mut h, &key, runtime_generation);
    deliver(
        &mut h,
        vec![response(
            &key,
            runtime_generation,
            &full,
            "get_entries",
            true,
            Some(history(
                json!([
                    {"type":"session_info","id":"e1","name":"Named by Pi"},
                    {"type":"model_change","id":"model-1","provider":"openai","modelId":"gpt-4o"},
                    {"type":"thinking_level_change","id":"thinking-1","thinkingLevel":"high"},
                    {"type":"message","id":"e2","message":{"role":"assistant","content":"hello"}}
                ]),
                "e2",
            )),
            None,
        )],
    );
    let resource = &h.worker.state.sessions.sessions[&key.session];
    assert_eq!(
        resource.summary().name.clone(),
        Some("Named by Pi".to_owned())
    );
    assert_eq!(
        resource.conversation().last_entry_id.clone(),
        Some("e2".to_owned())
    );
    assert_eq!(
        resource.conversation().current_model.clone(),
        Some("gpt-4o".into())
    );
    assert_eq!(
        resource.conversation().current_thinking_level.clone(),
        Some("high".into())
    );
    let before = resource.conversation().timeline.len();
    assert!(before > 0);
    let incremental = h
        .worker
        .send_history_read(
            &key.session,
            pi::agent::commands::intent_from_command(json!({"type":"get_entries","since":"e2"}))
                .unwrap(),
        )
        .unwrap()
        .expect("accepted history read");
    deliver(
        &mut h,
        vec![response(
            &key,
            runtime_generation,
            &incremental,
            "get_entries",
            true,
            Some(history(
                json!([{"type":"message","id":"e3","message":{"role":"user","content":"next"}}]),
                "e3",
            )),
            None,
        )],
    );
    let resource = &h.worker.state.sessions.sessions[&key.session];
    assert_eq!(
        resource.conversation().last_entry_id.clone(),
        Some("e3".to_owned())
    );
    assert!(resource.conversation().timeline.len() > before);
}

#[test]
fn non_cursor_get_entries_failure_keeps_history_without_replay() {
    let (mut h, key, generation) = attached();
    let receipt = startup_history(&mut h, &key, generation);
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &receipt,
            "get_entries",
            true,
            Some(json!({"entries":[],"leafId":null})),
            None,
        )],
    );
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .last_entry_id = Some("e1".into());
    let request = h
        .worker
        .send_history_read(
            &key.session,
            pi::agent::commands::intent_from_command(json!({"type":"get_entries"})).unwrap(),
        )
        .unwrap()
        .expect("accepted history read");
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "get_entries",
            false,
            None,
            Some("temporary failure"),
        )],
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .last_entry_id
            .clone(),
        Some("e1".into())
    );
    assert_eq!(
        h.command_count("get_entries"),
        2,
        "startup plus the failing full request, without a recovery send"
    );
}

#[test]
fn information_stream_and_activity_events_reach_the_domain_reducer() {
    let (mut h, key, runtime_generation) = attached();
    deliver(
        &mut h,
        vec![
            event(
                &key,
                runtime_generation,
                PiEvent::ToolStart {
                    tool_call_id: "call-1".into(),
                    tool_name: "bash".into(),
                    args: json!({"command":"ls"}),
                },
            ),
            event(
                &key,
                runtime_generation,
                PiEvent::ExtensionStatus {
                    key: "mode".into(),
                    text: Some("plan".into()),
                    raw: json!({}),
                },
            ),
            event(
                &key,
                runtime_generation,
                PiEvent::ExtensionWidget {
                    key: "todo".into(),
                    lines: Some(vec!["one".into()]),
                    placement: None,
                    raw: json!({}),
                },
            ),
        ],
    );
    let resource = &h.worker.state.sessions.sessions[&key.session];
    assert_eq!(
        resource.conversation().activities["call-1"].state,
        ActivityState::Running
    );
    assert_eq!(
        resource
            .conversation()
            .extension_statuses
            .get("mode")
            .cloned(),
        Some("plan".to_owned())
    );
    assert_eq!(
        resource
            .conversation()
            .extension_widgets
            .get("todo")
            .map(|widget| widget.lines.clone()),
        Some(vec!["one".to_owned()])
    );
}
