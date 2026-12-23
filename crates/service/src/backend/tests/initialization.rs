//! Cached client state enters the real dormant-opening authority before reads.
use octarium_api::{
    SessionKey,
    commands::{
        InitialModel, ModelChoice, PromptMode, SessionInitialState, SessionOpenSource,
        SettingsIntent, ThinkingChoice,
    },
};
use serde_json::json;

use super::*;

#[test]
fn late_catalog_cannot_replace_attached_runtime_state() {
    let mut h = harness();
    h.set_offline_reader(Arc::new(|_| Ok(local_catalog("b"))));
    let key = h.session_key("late-catalog-attached");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    h.held_saved_open(&key);
    assert_eq!(h.jobs.lock().unwrap().len(), 3);
    let history = h.jobs.lock().unwrap().remove(1).unwrap();
    let old_catalog = h.jobs.lock().unwrap().remove(1).unwrap();
    history();
    h.worker.inner.pump();
    assert!(h.settings_snapshot(&key).catalog_loading);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    // Owner-level guard: bypass the public readiness gate through the genuine
    // service start, retaining the original catalog closure until attached.
    h.worker
        .state
        .services
        .runtime
        .ensure_runtime(&key.session, RecordedSelection::default())
        .unwrap();
    h.worker.inner.pump();
    h.settle_start(&key.session);
    let generation = h.worker.attached_generation(&key).unwrap();
    let state = h.issued("get_state");
    h.reply(
        &key,
        generation,
        &state,
        true,
        Some(json!({
            "sessionId":key.session.0,
            "model":{"provider":"p","id":"a","name":"A","reasoning":true},
            "thinkingLevel":"max"
        })),
    );
    let levels = h.issued("get_available_thinking_levels");
    h.reply(
        &key,
        generation,
        &levels,
        true,
        Some(json!({"levels":["low","high","max"]})),
    );
    let entries = h.issued("get_entries");
    h.reply(
        &key,
        generation,
        &entries,
        true,
        Some(json!({"entries":[],"leafId":null})),
    );
    let before = h.settings_snapshot(&key);
    assert_eq!(
        before.confirmed_lease.as_ref().unwrap().generation,
        generation
    );
    assert!(before.models.is_empty());
    assert!(!before.pending);
    old_catalog();
    h.worker.inner.pump();
    let after = h.settings_snapshot(&key);
    assert_eq!(h.worker.attached_generation(&key), Some(generation));
    assert_eq!(after.confirmed_lease, before.confirmed_lease);
    assert_eq!(
        format!("{:?}", after.confirmed),
        format!("{:?}", before.confirmed)
    );
    assert!(
        after.models.is_empty(),
        "the stale offline model catalog was rejected"
    );
    let displayed = after.displayed().unwrap();
    assert_eq!(displayed.model.as_ref().unwrap().id, "a");
    assert_eq!(displayed.thinking.as_ref().unwrap().0, "max");
    assert_eq!(h.command_count("set_model"), 0);
    assert_eq!(h.command_count("set_thinking_level"), 0);
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

fn initial(model: &str, thinking: &str) -> SessionInitialState {
    SessionInitialState {
        agent: None,
        name: Some("  Cached title  ".into()),
        model: Some(InitialModel {
            identity: ModelChoice {
                provider: "p".into(),
                id: model.into(),
            },
            name: format!("Cached {model}"),
            reasoning: true,
        }),
        thinking: Some(ThinkingChoice(thinking.into())),
        options: Vec::new(),
    }
}

fn open_initialized(
    h: &mut Harness,
    key: &SessionKey,
    source: SessionOpenSource,
    initial: SessionInitialState,
) {
    let open = h
        .backend
        .command(Command::OpenSessionInitialized {
            session: key.clone(),
            source,
            workspace_root: h.project_root.clone(),
            initial,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(open.try_poll().unwrap(), RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionOpened(ref opened))) if opened == key)
    );
}

#[test]
fn initialization_is_observed_before_catalog_and_preserves_missing_model_metadata() {
    let mut h = harness();
    h.set_offline_reader(Arc::new(|_| Ok(local_catalog("b"))));
    let key = h.session_key("initial-missing-model");
    open_initialized(
        &mut h,
        &key,
        SessionOpenSource::Pathless,
        initial("missing", "future-level"),
    );
    let before = public_snapshot(&mut h, &key);
    assert_eq!(before.summary.name.as_deref(), Some("Cached title"));
    assert!(before.settings.catalog_loading);
    assert!(before.settings.local_explicit);
    let local = before.settings.displayed().unwrap();
    assert_eq!(local.model.as_ref().unwrap().id, "missing");
    assert_eq!(local.thinking.as_ref().unwrap().0, "future-level");
    let model = local.selected_model.as_ref().unwrap();
    assert_eq!(model.name, "Cached missing");
    assert!(model.reasoning);
    assert_eq!(model.context_window, None);
    assert!(before.settings.confirmed.is_none());
    assert!(before.settings.confirmed_lease.is_none());
    assert_eq!(before.generation, None);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
    h.worker.settle_opening();
    let after = public_snapshot(&mut h, &key);
    assert!(after.settings.catalog_loaded);
    assert!(!after.settings.catalog_loading);
    assert_eq!(
        format!("{:?}", after.settings.local),
        format!("{:?}", before.settings.local)
    );
    assert!(after.settings.confirmed.is_none());
    assert_eq!(after.generation, None);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn saved_history_name_wins_while_explicit_dormant_choice_survives_both_read_orders() {
    for history_first in [false, true] {
        let mut h = harness();
        h.set_offline_reader(Arc::new(|_| Ok(local_catalog("b"))));
        let key = h.session_key("initial-history-choice");
        let (path, bytes) = h.saved_fixture(&key.session.0);
        open_initialized(
            &mut h,
            &key,
            SessionOpenSource::SavedFile(path.clone()),
            initial("missing", "future-level"),
        );
        assert_eq!(h.jobs.lock().unwrap().len(), 2);
        h.run_held_job(usize::from(!history_first));
        h.worker.pump();
        let midway = public_snapshot(&mut h, &key);
        assert_eq!(
            midway
                .settings
                .local
                .as_ref()
                .unwrap()
                .model
                .as_ref()
                .unwrap()
                .id,
            "missing"
        );
        h.worker.settle_opening();
        let after = public_snapshot(&mut h, &key);
        assert_eq!(after.summary.name.as_deref(), Some("Exact saved title"));
        assert_eq!(after.summary.session_file.as_ref(), Some(&path));
        assert_eq!(
            after
                .settings
                .local
                .as_ref()
                .unwrap()
                .model
                .as_ref()
                .unwrap()
                .id,
            "missing"
        );
        assert_eq!(
            after
                .settings
                .local
                .as_ref()
                .unwrap()
                .thinking
                .as_ref()
                .unwrap()
                .0,
            "future-level"
        );
        assert_eq!(after.settings.recorded_model.as_ref().unwrap().id, "a");
        assert_eq!(
            after
                .settings
                .recorded
                .as_ref()
                .unwrap()
                .thinking
                .as_ref()
                .unwrap()
                .0,
            "high"
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(after.generation, None);
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
        assert!(h.trace.lock().unwrap().commands.is_empty());
    }
}

#[test]
fn repeated_initialization_cannot_replace_a_retained_current_choice_or_opening() {
    let mut h = harness();
    h.set_offline_reader(Arc::new(|_| Ok(local_catalog("a"))));
    let key = h.session_key("initial-current-choice");
    open_initialized(
        &mut h,
        &key,
        SessionOpenSource::Pathless,
        initial("a", "low"),
    );
    h.worker.settle_opening();
    let choose = h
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
    assert!(matches!(
        choose.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let before = public_snapshot(&mut h, &key);
    assert_eq!(
        before
            .settings
            .local
            .as_ref()
            .unwrap()
            .model
            .as_ref()
            .unwrap()
            .id,
        "b"
    );
    let mut replacement = initial("a", "high");
    replacement.name = Some("Must not replace current title".into());
    open_initialized(&mut h, &key, SessionOpenSource::Pathless, replacement);
    let after = public_snapshot(&mut h, &key);
    assert_eq!(format!("{after:?}"), format!("{before:?}"));
    assert!(!h.worker.has_opening_work());
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn name_only_initialization_keeps_recorded_and_sdk_default_selection_precedence() {
    for saved in [false, true] {
        let mut h = harness();
        h.set_offline_reader(Arc::new(|_| Ok(local_catalog("b"))));
        let key = h.session_key("initial-name-only");
        let source = if saved {
            SessionOpenSource::SavedFile(h.saved_fixture(&key.session.0).0)
        } else {
            SessionOpenSource::Pathless
        };
        open_initialized(
            &mut h,
            &key,
            source,
            SessionInitialState {
                name: Some("Cached name only".into()),
                ..Default::default()
            },
        );
        let before = public_snapshot(&mut h, &key);
        assert_eq!(before.summary.name.as_deref(), Some("Cached name only"));
        assert!(before.settings.local.is_none());
        assert!(!before.settings.local_explicit);
        h.worker.settle_opening();
        let after = public_snapshot(&mut h, &key);
        let local = after.settings.local.as_ref().unwrap();
        assert_eq!(
            local.model.as_ref().unwrap().id,
            if saved { "a" } else { "b" }
        );
        assert_eq!(
            local.thinking.as_ref().unwrap().0,
            if saved { "high" } else { "off" }
        );
        assert_eq!(
            after.summary.name.as_deref(),
            Some(if saved {
                "Exact saved title"
            } else {
                "Cached name only"
            })
        );
        assert!(!after.settings.local_explicit);
        assert!(after.settings.confirmed.is_none());
        assert_eq!(after.generation, None);
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
        assert!(h.trace.lock().unwrap().commands.is_empty());
    }
}

#[test]
fn initialized_opening_validates_scope_and_source_before_retaining_state() {
    let mut h = harness();
    let key = h.session_key("initial-invalid-source");
    let mut foreign = key.clone();
    foreign.workspace.backend = BackendId::parse("other-backend").unwrap();
    for (session, workspace_root, source, expected) in [
        (
            foreign,
            h.project_root.clone(),
            SessionOpenSource::Pathless,
            ErrorCode::WrongBackend,
        ),
        (
            key.clone(),
            PathBuf::from("relative-root"),
            SessionOpenSource::Pathless,
            ErrorCode::InvalidInput,
        ),
        (
            key.clone(),
            h.project_root.clone(),
            SessionOpenSource::SavedFile(PathBuf::from("relative.jsonl")),
            ErrorCode::InvalidInput,
        ),
    ] {
        let open = h
            .backend
            .command(Command::OpenSessionInitialized {
                session,
                workspace_root,
                source,
                initial: initial("a", "low"),
            })
            .unwrap();
        h.worker.run_once();
        assert!(
            matches!(open.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == expected)
        );
        assert!(!h.worker.state.sessions.contains(&key.session));
    }
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn first_prompt_captures_initialized_selection_without_an_opening_rpc() {
    let mut h = harness();
    h.set_offline_reader(Arc::new(|_| Ok(local_catalog("b"))));
    let key = h.session_key("initial-first-prompt");
    open_initialized(
        &mut h,
        &key,
        SessionOpenSource::Pathless,
        initial("a", "low"),
    );
    h.worker.settle_opening();
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
    let _prompt = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "First real prompt".into(),
            mode: PromptMode::Prompt,
        })
        .unwrap();
    h.worker.run_once();
    h.drain_runtime();
    let trace = h.trace.lock().unwrap();
    assert_eq!(trace.start_calls, 1);
    assert_eq!(trace.starts[0].0, key.session);
    assert_eq!(trace.starts[0].4.model.as_ref().unwrap().id, "a");
    assert_eq!(trace.starts[0].4.thinking.as_ref().unwrap().as_str(), "low");
    assert_eq!(
        trace
            .commands
            .iter()
            .filter(|(_, _, command)| command["type"] == "get_state")
            .count(),
        1
    );
}

#[test]
fn initialized_opening_obeys_actual_workspace_preparation_and_cancellation() {
    let mut h = harness();
    let key = h.session_key("initial-prepared-workspace");
    let prepare = h
        .backend
        .command(Command::PrepareWorkspaceRelease {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::Prepared(preparation))) =
        prepare.try_poll().unwrap()
    else {
        panic!("actual workspace preparation");
    };
    let blocked = h
        .backend
        .command(Command::OpenSessionInitialized {
            session: key.clone(),
            source: SessionOpenSource::Pathless,
            workspace_root: h.project_root.clone(),
            initial: initial("missing", "future-level"),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(blocked.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    assert!(!h.worker.state.sessions.contains(&key.session));
    assert!(!h.worker.has_opening_work());
    let cancel = h
        .backend
        .command(Command::CancelWorkspaceRelease {
            token: preparation.token,
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        cancel.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    open_initialized(
        &mut h,
        &key,
        SessionOpenSource::Pathless,
        initial("missing", "future-level"),
    );
    h.worker.settle_opening();
    let after = public_snapshot(&mut h, &key);
    assert_eq!(after.summary.name.as_deref(), Some("Cached title"));
    assert_eq!(
        after
            .settings
            .local
            .as_ref()
            .unwrap()
            .model
            .as_ref()
            .unwrap()
            .id,
        "missing"
    );
    assert_eq!(after.generation, None);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}
