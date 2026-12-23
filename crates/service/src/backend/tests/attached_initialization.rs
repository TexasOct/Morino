use std::{sync::Arc, time::Instant};

use octarium_agent_protocol::ModelCatalog;
use octarium_api::{
    CommandResult, ErrorCode, Query, QueryResult,
    commands::{PromptMode, SettingsIntent, ThinkingChoice},
    requests::RetainedOutcome,
    snapshots::SettingsStage,
};

use super::{Backend, Command, Harness, RequestPoll, effective_state, harness};

fn install_reasoning_catalog(h: &mut Harness) {
    let catalog = serde_json::from_value::<ModelCatalog>(serde_json::json!({
        "models":[{"provider":"p","id":"m","name":"Model","reasoning":true}],
        "capabilities":[{"model":{"provider":"p","modelId":"m"},"levels":["low","high"],"defaultThinking":"high","continuationThinking":"low","isVirtual":false}],
        "default":{"model":{"provider":"p","modelId":"m"},"thinking":"high"}
    })).unwrap();
    h.set_offline_reader(Arc::new(move |_| Ok(catalog.clone())));
}

#[test]
fn first_prompt_automatically_confirms_attached_model_bound_thinking() {
    let mut h = harness();
    install_reasoning_catalog(&mut h);
    let key = h.session_key("automatic-thinking");
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let dormant = h.settings_snapshot(&key);
    assert_eq!(
        dormant.levels,
        vec![ThinkingChoice("low".into()), ThinkingChoice("high".into())]
    );
    assert_eq!(dormant.levels_model.as_ref().unwrap().id, "m");
    assert!(!dormant.pending && dormant.confirmed_lease.is_none());
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    let prompt = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "first exact\n\tprompt".into(),
            mode: PromptMode::Prompt,
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.command_count("prompt"), 0);
    h.settle_start(&key.session);
    let generation = h.worker.attached_generation(&key).unwrap();
    let RequestPoll::Ready(Ok(CommandResult::Delivered(receipt))) = prompt.try_poll().unwrap()
    else {
        panic!("original first prompt must deliver");
    };
    assert_eq!(receipt.request, prompt.id().clone());
    assert_eq!(receipt.lease.session, key);
    assert_eq!(receipt.lease.generation, generation);
    assert!(receipt.prompt_version.is_some_and(|v| v > 0));
    assert_eq!(h.command_count("prompt"), 1);
    assert_eq!(
        h.trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .find(|(_, _, command)| command["type"] == "prompt")
            .unwrap()
            .2["message"],
        "first exact\n\tprompt"
    );
    let starts = h.trace.lock().unwrap().starts.clone();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].4.model.as_ref().unwrap().id, "m");
    assert_eq!(starts[0].4.thinking.as_ref().unwrap().as_str(), "high");
    let attaching = h.settings_snapshot(&key);
    assert!(
        attaching.levels.is_empty() && attaching.levels_model.is_none(),
        "offline levels cannot confirm an attached runtime"
    );
    assert!(
        attaching.pending,
        "attachment must start correlated synchronization without popup Refresh"
    );
    assert_eq!(
        attaching.operation.unwrap().stage,
        SettingsStage::Synchronizing
    );
    assert_eq!(h.command_count("get_state"), 1);
    let state = h.issued("get_state");
    h.drain_runtime();
    assert_eq!(
        h.command_count("get_state"),
        1,
        "repeated synchronization of the same generation must not restart reads"
    );
    h.reply(
        &key,
        generation + 1,
        &state,
        true,
        Some(effective_state(&key, "high")),
    );
    assert!(h.settings_snapshot(&key).confirmed_lease.is_none());
    assert_eq!(h.command_count("get_available_thinking_levels"), 0);
    h.reply(
        &key,
        generation,
        &state,
        true,
        Some(effective_state(&key, "low")),
    );
    h.reply(
        &key,
        generation,
        &state,
        true,
        Some(effective_state(&key, "high")),
    );
    assert_eq!(
        h.command_count("get_available_thinking_levels"),
        1,
        "duplicate state reply must not repeat synchronization"
    );
    let levels = h.issued("get_available_thinking_levels");
    let history = h.issued("get_entries");
    h.reply(
        &key,
        generation,
        &levels,
        true,
        Some(serde_json::json!({"levels":["off","low"]})),
    );
    assert!(
        h.settings_snapshot(&key).pending,
        "history remains part of automatic synchronization"
    );
    h.reply(
        &key,
        generation,
        &history,
        true,
        Some(serde_json::json!({"entries":[],"leafId":null})),
    );
    let confirmed = h.settings_snapshot(&key);
    assert!(!confirmed.pending && confirmed.failure.is_none());
    assert_eq!(
        confirmed.levels,
        vec![ThinkingChoice("off".into()), ThinkingChoice("low".into())]
    );
    assert_eq!(
        confirmed.levels_model,
        confirmed.confirmed.as_ref().unwrap().model.clone()
    );
    assert_eq!(confirmed.confirmed_lease.unwrap().generation, generation);
    let setter = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Thinking(ThinkingChoice("low".into())),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        setter.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert_eq!(h.command_count("set_thinking_level"), 1);
    h.drain_runtime();
    assert_eq!(h.command_count("prompt"), 1);
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    let outcome = h
        .backend
        .query(Query::RequestOutcome {
            request: prompt.id().clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(QueryResult::RequestOutcome(RetainedOutcome::Command(Ok(result))))) =
        outcome.try_poll().unwrap()
    else {
        panic!("original prompt outcome must remain delivered");
    };
    let CommandResult::Delivered(retained) = &*result else {
        panic!("retained delivery receipt");
    };
    assert_eq!(retained.request, receipt.request);
    assert_eq!(retained.lease, receipt.lease);
    assert_eq!(retained.prompt_version, receipt.prompt_version);
}

#[test]
fn automatic_initialization_timeout_rejects_stale_levels_and_coalesces_retry_history() {
    let mut h = harness();
    install_reasoning_catalog(&mut h);
    let key = h.session_key("automatic-recovery");
    h.worker.open_session(key.clone()).unwrap();
    let prompt = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "only once".into(),
            mode: PromptMode::Prompt,
        })
        .unwrap();
    h.worker.run_once();
    h.settle_start(&key.session);
    assert!(matches!(
        prompt.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));
    let generation = h.worker.attached_generation(&key).unwrap();
    let context = h.worker.state.sessions.sessions[&key.session]
        .settings
        .context;
    let duplicate = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Refresh,
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(duplicate.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    assert_eq!(h.command_count("get_state"), 1);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .context,
        context
    );
    let state = h.issued("get_state");
    h.reply(
        &key,
        generation,
        &state,
        true,
        Some(effective_state(&key, "low")),
    );
    let old_levels = h.issued("get_available_thinking_levels");
    let old_history = h.issued("get_entries");
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .operation
        .as_mut()
        .unwrap()
        .deadline = Instant::now();
    h.worker.pump();
    assert_eq!(
        h.settings_snapshot(&key).failure.unwrap().code,
        ErrorCode::SynchronizationFailed
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .history_pending(&key.session)
    );
    h.worker
        .settings(key.clone(), SettingsIntent::Retry)
        .unwrap();
    // This race retains the attachment history fence across explicit retry.
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .operation
        .as_mut()
        .unwrap()
        .history_done = false;
    let retry_state = h.issued("get_state");
    h.reply(
        &key,
        generation,
        &old_levels,
        true,
        Some(serde_json::json!({"levels":["high"]})),
    );
    assert!(h.settings_snapshot(&key).levels.is_empty());
    h.reply(
        &key,
        generation,
        &retry_state,
        true,
        Some(effective_state(&key, "low")),
    );
    assert_eq!(
        h.command_count("get_entries"),
        1,
        "retry must coalesce behind the accepted automatic history read"
    );
    h.reply(
        &key,
        generation,
        &old_history,
        true,
        Some(serde_json::json!({"entries":[],"leafId":null})),
    );
    assert_eq!(h.command_count("get_entries"), 2);
    let history = h.issued("get_entries");
    let levels = h.issued("get_available_thinking_levels");
    h.reply(
        &key,
        generation,
        &history,
        true,
        Some(serde_json::json!({"entries":[],"leafId":null})),
    );
    assert!(
        h.settings_snapshot(&key).pending,
        "current model-bound levels are still required after history"
    );
    h.reply(
        &key,
        generation,
        &levels,
        true,
        Some(serde_json::json!({"levels":["off","low"]})),
    );
    let confirmed = h.settings_snapshot(&key);
    assert!(!confirmed.pending && confirmed.failure.is_none());
    assert_eq!(confirmed.levels_model, confirmed.confirmed.unwrap().model);
    h.reply(
        &key,
        generation,
        &old_levels,
        true,
        Some(serde_json::json!({"levels":["high"]})),
    );
    assert_eq!(
        h.settings_snapshot(&key).levels,
        vec![ThinkingChoice("off".into()), ThinkingChoice("low".into())]
    );
    assert_eq!(
        h.command_count("set_thinking_level"),
        0,
        "recovery reads never invent or replay a setter"
    );
    assert_eq!(h.command_count("prompt"), 1);
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
}
