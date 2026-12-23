//! Queued input owns a history-replacement fence, not the active turn's tail.
use octarium_api::{RequestHandle, commands::PromptMode, identity::SessionKey};
use octarium_domain::session::{
    conversation::HistoryApplyMode, event::SessionEvent, history::HistoryBatch,
};
use octarium_pi::protocol::DecodedRecord;

use super::*;

fn admit(
    h: &mut Harness,
    key: &SessionKey,
    mode: PromptMode,
    text: &str,
) -> RequestHandle<CommandResult> {
    let handle = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: text.into(),
            mode,
        })
        .unwrap();
    h.worker.inner.run_once();
    handle
}

fn appended() -> SessionEvent {
    let DecodedRecord::Event(event) = octarium_pi::protocol::decode_record(serde_json::json!({
        "type":"entry_appended", "entry":{"type":"message", "id":"active-tail", "parentId":null,
            "message":{"role":"user", "content":"previous accepted prompt"}}
    })) else {
        panic!("append fixture")
    };
    (*event).into()
}

fn batch() -> HistoryBatch {
    let SessionEvent::EntryAppended { entry } = appended() else {
        unreachable!()
    };
    HistoryBatch {
        entries: vec![entry],
        leaf_id: Some("active-tail".into()),
        usage: None,
        hooks: vec![],
        hook_retention: None,
    }
}

#[test]
fn live_append_does_not_supersede_queued_input_but_plain_prompt_keeps_its_strict_fence() {
    for mode in [PromptMode::Prompt, PromptMode::Steer, PromptMode::FollowUp] {
        for incremental in [false, true] {
            let mut h = harness();
            let key = open_and_attach(&mut h, "queue-append-source");
            h.settle_attached_settings(&key);
            let before = h.command_count("prompt");
            let runtime = h.worker.state.services.runtime.test_runtime();
            let held = runtime.lock().unwrap();
            let pending = admit(&mut h, &key, mode, "new exact input");
            assert!(matches!(pending.try_poll().unwrap(), RequestPoll::Pending));
            assert!(!h.worker.prompt_waits_for_reads(&key.session));
            let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
            let old_queue = resource.queue_source_revision();
            if incremental {
                resource.apply_labeled_history_batch(batch(), HistoryApplyMode::Incremental);
            } else {
                resource.apply_session_event(appended());
            }
            assert_eq!(resource.queue_source_revision(), old_queue);
            drop(held);
            h.worker.inner.pump();
            h.drain_runtime();
            let outcome = pending.try_poll().unwrap();
            if mode == PromptMode::Prompt {
                assert!(
                    matches!(outcome, RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
                );
            } else {
                assert!(
                    matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
                    "{mode:?} incremental={incremental}: {outcome:?}"
                );
            }
            assert_eq!(
                h.command_count("prompt"),
                before + usize::from(mode != PromptMode::Prompt)
            );
            h.worker.inner.pump();
            h.drain_runtime();
            assert_eq!(
                h.command_count("prompt"),
                before + usize::from(mode != PromptMode::Prompt)
            );
        }
    }
}

#[test]
fn queued_input_still_rejects_full_replacement_and_mode_replacement_cannot_rebase_it() {
    for mode in [PromptMode::Prompt, PromptMode::Steer, PromptMode::FollowUp] {
        for replacement in [None, Some(PromptMode::Prompt), Some(PromptMode::FollowUp)] {
            let mut h = harness();
            let key = open_and_attach(&mut h, "queue-replaced-source");
            h.settle_attached_settings(&key);
            let before = h.command_count("prompt");
            let runtime = h.worker.state.services.runtime.test_runtime();
            let held = runtime.lock().unwrap();
            let pending = admit(&mut h, &key, mode, "captured input");
            assert!(!h.worker.prompt_waits_for_reads(&key.session));
            h.worker
                .state
                .sessions
                .sessions
                .get_mut(&key.session)
                .unwrap()
                .apply_labeled_history_batch(batch(), HistoryApplyMode::Full);
            let latest = replacement.map(|next| admit(&mut h, &key, next, "replacement input"));
            drop(held);
            h.worker.inner.pump();
            h.drain_runtime();
            if let Some(latest) = latest {
                assert!(
                    matches!(pending.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Cancelled)
                );
                assert!(
                    matches!(latest.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
                );
            } else {
                assert!(
                    matches!(pending.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
                );
            }
            assert_eq!(h.command_count("prompt"), before);
        }
    }
}
