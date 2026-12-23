//! A first input may adopt only its own one-shot attachment history.
use octarium_agent_protocol::{
    HistoryAnchor, SessionIntent, SessionOperation, SessionSettingsFacts,
};
use octarium_api::{CommandResult, RequestHandle, SessionKey, commands::PromptMode};
use octarium_domain::session::{
    conversation::HistoryApplyMode,
    history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageRole, NormalizedMessage},
    prompt::PromptInputPolicy,
};

use super::*;

type Input = RequestHandle<CommandResult>;

fn entry(text: &str) -> SessionEntry {
    let mut message = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text(text.into())],
        serde_json::json!({"role":"user", "content":text}),
    );
    message.source_entry_id = Some("loaded-user".into());
    message.producer_message_id = Some("source-user".into());
    SessionEntry {
        meta: EntryMeta::new(Some("loaded-user".into()), None, None, message.raw.clone()),
        kind: SessionEntryKind::Message(message),
    }
}

fn batch(text: &str) -> HistoryBatch {
    HistoryBatch {
        entries: vec![entry(text)],
        leaf_id: Some("loaded-user".into()),
        usage: None,
        hooks: vec![],
        hook_retention: None,
    }
}

fn submit(h: &mut Harness, key: &SessionKey, text: &str) -> Input {
    let input = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: text.into(),
            mode: PromptMode::Prompt,
        })
        .unwrap();
    h.worker.run_once();
    input
}

/// Keep a real first-input operation pending at its accepted history read.
fn begin(seed: bool) -> (Harness, SessionKey, u64, Input, String) {
    let mut h =
        harness_with_agent_policy(None, None, None, None, Arc::new(SessionDiscoveredProfile));
    let key = h.session_key("first-input-source-authority");
    h.worker.open_session(key.clone()).unwrap();
    if seed {
        h.worker
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .unwrap()
            .apply_labeled_history_batch(batch("original"), HistoryApplyMode::Full);
    }
    let input = submit(&mut h, &key, "first exact 文\t ");
    assert!(matches!(input.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.command_count("prompt"), 0);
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
    let history = h.issued("get_entries");
    assert!(matches!(input.try_poll().unwrap(), RequestPoll::Pending));
    (h, key, generation, input, history)
}

fn finish(
    h: &mut Harness,
    key: &SessionKey,
    generation: u64,
    request: String,
    history: HistoryBatch,
) {
    deliver_neutral(
        h,
        vec![envelope(
            key,
            generation,
            AgentEvent::Response(Box::new(AgentResponse {
                id: Some(request),
                command: Some(SessionOperation::ReadHistory),
                success: true,
                error: None,
                payload: ResponsePayload::History(Some(history)),
                selection_metadata: None,
                output: None,
            })),
        )],
    );
}

#[test]
fn owned_bootstrap_consumes_exact_history_authority_once() {
    let (mut h, key, generation, input, history) = begin(false);
    let context = h.worker.state.sessions.sessions[&key.session]
        .settings
        .context;
    assert!(
        h.worker
            .prompt_bootstrap_history_source(&key.session, generation, context, &history, false)
            .is_some()
    );
    for (g, c, r, cursor) in [
        (generation + 1, context, history.as_str(), false),
        (generation, context + 1, history.as_str(), false),
        (generation, context, "foreign-receipt", false),
        (generation, context, history.as_str(), true),
    ] {
        assert!(
            h.worker
                .prompt_bootstrap_history_source(&key.session, g, c, r, cursor)
                .is_none()
        );
    }
    finish(
        &mut h,
        &key,
        generation,
        history.clone(),
        batch("loaded source"),
    );
    let outcome = input.try_poll().unwrap();
    assert!(
        matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
        "{outcome:?}"
    );
    assert_eq!(h.command_count("prompt"), 1);
    assert!(
        h.worker
            .prompt_bootstrap_history_source(&key.session, generation, context, &history, false)
            .is_none()
    );
    h.drain_runtime();
    h.worker.inner.pump();
    assert_eq!(h.command_count("prompt"), 1);
}

#[test]
fn ordinary_source_changes_and_unsent_replacements_cannot_borrow_bootstrap_authority() {
    for replacement in [false, true] {
        for full in [false, true] {
            let (mut h, key, generation, input, history) = begin(true);
            if full {
                h.worker
                    .state
                    .sessions
                    .sessions
                    .get_mut(&key.session)
                    .unwrap()
                    .apply_labeled_history_batch(
                        batch("unrelated full replacement"),
                        HistoryApplyMode::Full,
                    );
            } else {
                let routed = h
                    .worker
                    .state
                    .sessions
                    .sessions
                    .get_mut(&key.session)
                    .unwrap()
                    .route_runtime_event(envelope(
                        &key,
                        generation,
                        AgentEvent::HistoryEntryUpdated(Box::new(entry("unrelated edit"))),
                    ));
                assert!(matches!(
                    routed,
                    octarium_sessions::resource::RoutedEvent::Applied
                ));
            }
            let latest =
                replacement.then(|| submit(&mut h, &key, "replacement must inherit old fences"));
            finish(
                &mut h,
                &key,
                generation,
                history,
                batch("bootstrap cannot rescue source"),
            );
            let outcome = latest.as_ref().unwrap_or(&input).try_poll().unwrap();
            assert!(
                matches!(&outcome, RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision),
                "replacement={replacement} full={full}: {outcome:?}"
            );
            if latest.is_some() {
                assert!(
                    matches!(input.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Cancelled)
                );
            }
            assert_eq!(h.command_count("prompt"), 0);
        }
    }
}

#[test]
fn only_loaded_continuation_in_the_original_generation_can_handoff_before_history() {
    let (mut h, key, generation, input, history) = begin(true);
    let source = h.worker.state.sessions.sessions[&key.session].prompt_history_revision();
    deliver_neutral(
        &mut h,
        vec![envelope(
            &key,
            generation + 1,
            AgentEvent::HistoryBootstrapEntryUpdated(Box::new(entry("foreign generation"))),
        )],
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session].prompt_history_revision(),
        source
    );
    assert!(matches!(input.try_poll().unwrap(), RequestPoll::Pending));
    deliver_neutral(
        &mut h,
        vec![envelope(
            &key,
            generation,
            AgentEvent::HistoryBootstrapEntryUpdated(Box::new(entry("loaded continuation"))),
        )],
    );
    assert!(matches!(input.try_poll().unwrap(), RequestPoll::Pending));
    // The captured read may precede the continuation; domain reconciliation must
    // retain the new evidence, not roll it back to this stale snapshot.
    finish(&mut h, &key, generation, history, batch("original"));
    let outcome = input.try_poll().unwrap();
    assert!(
        matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
        "{outcome:?}"
    );
    assert_eq!(h.command_count("prompt"), 1);
}

#[test]
fn an_unrelated_history_receipt_cannot_rebase_first_input() {
    let (mut h, key, generation, input, _) = begin(false);
    let unrelated = h
        .worker
        .send_history_read(
            &key.session,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap()
        .expect("accepted history read");
    finish(
        &mut h,
        &key,
        generation,
        unrelated,
        batch("other accepted read"),
    );
    let outcome = input.try_poll().unwrap();
    assert!(
        matches!(&outcome, RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision),
        "{outcome:?}"
    );
    assert_eq!(h.command_count("prompt"), 0);
}
