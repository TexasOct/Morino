//! Native App Server with an isolated local Responses peer, not model-quality acceptance.
use std::{fs::Permissions, panic::AssertUnwindSafe, path::Path};

use octarium_codex::CodexCatalog;
use octarium_domain::{
    ConversationState, TimelineItem,
    session::message::{ContentBlock, MessageDelta},
};
use serde_json::Value;

use super::*;

pub(super) fn native_wait(
    host: &mut CodexHost,
    wake: &mpsc::Receiver<()>,
    done: impl Fn(&[AgentEnvelope]) -> bool,
) -> Vec<AgentEnvelope> {
    let deadline = Instant::now() + Duration::from_secs(25);
    let mut events = vec![];
    loop {
        events.extend(host.poll());
        if done(&events) {
            return events;
        }
        assert!(
            Instant::now() < deadline,
            "native event deadline: {events:?}"
        );
        let _ = wake.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    }
}

#[test]
#[ignore = "explicit installed Codex with local scripted provider; no credentials or external model"]
fn installed_codex_translates_native_turn_and_resumes_the_same_thread() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("codex-home");
    let evidence = root.path().join("requests.jsonl");
    let launcher = root.path().join("codex-local-provider");
    let provider = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/local-provider.py");
    let native = std::env::var("MORINO_CODEX_PATH").unwrap_or_else(|_| "codex".into());
    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\nexec python3 {} {} {} {} \"$@\"\n",
            quote(provider.to_str().unwrap()),
            quote(&native),
            quote(home.to_str().unwrap()),
            quote(evidence.to_str().unwrap())
        ),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, Permissions::from_mode(0o700)).unwrap();
    let config = CodexConfig::new(launcher)
        .with_read_only()
        .with_startup_timeout(Duration::from_secs(20));
    let mut host = CodexHost::new(config.clone());
    let (tx, wake) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let session = SessionId::new("codex-native-provider");
    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let started = host
            .start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap();
        let receipt = host.send(&session, prompt()).unwrap();
        let events = native_wait(&mut host, &wake, settled);
        assert!(
            events
                .iter()
                .any(|event| matches!(&event.kind, AgentEvent::Response(response)
            if response.id.as_deref()==Some(receipt.as_str()) && response.success)),
            "{events:?}"
        );
        assert!(events.iter().any(|event| matches!(&event.kind,
            AgentEvent::Session(SessionEvent::MessageUpdate { delta: MessageDelta::Text { delta, .. } })
            if delta=="Native Codex fixture reply 1")), "native text was not streamed: {events:?}");
        assert!(events.iter().any(|event| matches!(&event.kind,
            AgentEvent::Session(SessionEvent::MessageEnd { message }) if message.blocks.iter().any(|block|
                matches!(block,ContentBlock::Thinking(text) if text=="Check the fixture.")))),
            "native reasoning was not normalized: {events:?}");
        assert!(
            !events.iter().any(|event| matches!(
                &event.kind,
                AgentEvent::Unknown { .. } | AgentEvent::Session(SessionEvent::Unknown { .. })
            )),
            "known native lifecycle must not become unknown transcript activity: {events:?}"
        );
        let mut conversation = ConversationState::default();
        for event in &events {
            if let AgentEvent::Session(event) = &event.kind {
                conversation.apply(event.clone());
            }
        }
        let usage = conversation
            .usage
            .as_ref()
            .expect("native tokenUsage must reach neutral state");
        assert_eq!(usage.last.input, 20);
        assert_eq!(usage.last.cached_input, 5);
        assert_eq!(usage.last.output, 8);
        assert_eq!(usage.last.reasoning_output, 3);
        assert_eq!(usage.context_tokens, Some(28));
        assert_eq!(usage.total.total, 28);
        assert_eq!(usage.model.as_deref(), Some("gpt-5.4"));
        assert!(usage.observation.is_some());
        assert_eq!(conversation.timeline.iter().filter(|row| matches!(row,
            TimelineItem::HistoryMessage(message) if message.plain_text()=="Native Codex fixture reply 1")).count(),1,
            "native live and canonical messages must reconcile: {:?}",conversation.timeline);
        let selection = host.send(&session, SessionIntent::ReadSelection).unwrap();
        let events = native_wait(&mut host, &wake, |events| {
            events.iter().any(|event|
            matches!(&event.kind, AgentEvent::Response(response) if response.id.as_deref()==Some(selection.as_str())))
        });
        assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(response) if matches!(&response.payload, ResponsePayload::Selection(Ok(selection)) if selection.session_id == started.native.session_id.0))));
        let native = started.native.locator.clone();
        assert!(host.stop(&session, Duration::from_secs(3)).is_terminal());
        let catalog = CodexCatalog::new(config);
        let mut source = catalog
            .open_history_pages(root.path(), &started.native, HistoryOpenLimits::default())
            .unwrap();
        let limit = HistoryPageLimits::new(1).unwrap();
        let tail = source.read(None, limit).unwrap();
        let end = &tail.entries[0];
        assert!(matches!(&end.kind, SessionEntryKind::Message(message)
            if message.plain_text() == "Native Codex fixture reply 1"));
        let older = source.read(tail.next_older.as_ref(), limit).unwrap();
        assert_eq!(older.entries.len(), 1);
        assert_eq!(end.meta.parent_id, older.entries[0].meta.id);
        let anchored = source
            .read_tail_before(end.meta.id.as_deref().unwrap(), limit)
            .unwrap();
        assert_eq!(anchored.entries[0].meta.id, older.entries[0].meta.id);
        drop(source);
        assert_eq!(
            host.start(AgentLaunchRequest::new(session.clone(), root.path()).resuming(native))
                .unwrap()
                .generation,
            2
        );
        let read = host
            .send(
                &session,
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::Head,
                },
            )
            .unwrap();
        let events = native_wait(&mut host, &wake, |events| {
            events.iter().any(|event|
            matches!(&event.kind, AgentEvent::Response(response) if response.id.as_deref()==Some(read.as_str())))
        });
        let batch = events
            .iter()
            .find_map(|event| match &event.kind {
                AgentEvent::Response(response) => match &response.payload {
                    ResponsePayload::History(Some(batch)) => Some(batch),
                    _ => None,
                },
                _ => None,
            })
            .unwrap();
        assert!(batch.entries.iter().any(|entry| matches!(&entry.kind,
            SessionEntryKind::Message(message) if message.plain_text()=="Native Codex fixture reply 1")),
            "public native history must retain the prior answer: {batch:?}");
        // Public native item history does not contain live usage notifications.
        assert!(batch.usage.is_none());
        let receipt = host.send(&session, prompt()).unwrap();
        let events = native_wait(&mut host, &wake, settled);
        assert!(
            events
                .iter()
                .any(|event| matches!(&event.kind, AgentEvent::Response(response)
            if response.id.as_deref()==Some(receipt.as_str()) && response.success))
        );
        let next_usage = events
            .iter()
            .filter_map(|event| match &event.kind {
                AgentEvent::Session(SessionEvent::UsageUpdated(usage)) => Some(usage),
                _ => None,
            })
            .next_back()
            .expect("resumed native turn must report usage");
        assert_eq!(next_usage.last.total, 28);
        assert_eq!(next_usage.total.total, 56);
        assert!(next_usage.observation.is_some());
        assert!(events.iter().any(|event| matches!(&event.kind,
            AgentEvent::Session(SessionEvent::EntryAppended { entry }) if matches!(&entry.kind,
                SessionEntryKind::Message(message) if message.plain_text()=="Native Codex fixture reply 2"))));
        assert!(
            !events.iter().any(|event| matches!(
                &event.kind,
                AgentEvent::Unknown { .. } | AgentEvent::Session(SessionEvent::Unknown { .. })
            )),
            "{events:?}"
        );
        let requests = std::fs::read_to_string(&evidence).unwrap();
        assert_eq!(
            requests.lines().count(),
            2,
            "resumed turn must reach the native provider"
        );
        let request: Value = serde_json::from_str(requests.lines().next().unwrap()).unwrap();
        assert_eq!(request["path"], "/v1/responses");
        assert_eq!(request["request"]["model"], "gpt-5.4");
    }));
    assert!(host.stop(&session, Duration::from_secs(3)).is_terminal());
    if let Err(error) = outcome {
        std::panic::resume_unwind(error);
    }
}
