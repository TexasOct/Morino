//! Explicit real-provider control: ignored by normal/offline test runs.
use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

#[path = "support/installed_config.rs"]
mod installed_config;
use agent_client_protocol::AcpAgentConfig;
use agent_client_protocol::v1::schema as acp;
use installed_config::codex_config;

/// The registration control never opens a real agy session.
fn agy_config() -> AcpAgentConfig {
    AcpAgentConfig::new(
        std::env::var_os("OCTARIUM_AGY_PATH")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "agy".into()),
    )
    .arg("acp")
}
use octarium_acp::{AcpStream, Event, SessionOptions, StreamEvent};
use octarium_domain::{
    ConversationState,
    session::{activity::ActivityState, conversation::ConversationPhase, message::ContentBlock},
};

#[test]
#[ignore = "requires installed codex-acp and configured Codex credentials; makes a real model request"]
fn installed_codex_acp_updates_the_existing_domain_stream() {
    let workspace = tempfile::tempdir().unwrap();
    let config = codex_config().env("INITIAL_AGENT_MODE", "read-only");
    let mut stream = AcpStream::connect(
        config,
        SessionOptions::new(workspace.path()),
        "installed-acp-probe".into(),
    )
    .unwrap();
    let (wake_tx, wake_rx) = mpsc::channel();
    stream.set_event_ready_wake(Some(Arc::new(move || {
        let _ = wake_tx.send(());
    })));
    stream.prompt(vec![acp::ContentBlock::Text(acp::TextContent::new("Run exactly one shell command: printf octarium_acp_probe . Do not read or change any files. After it returns, reply done."))]).unwrap();
    let mut state = ConversationState::default();
    let mut finished = false;
    let mut started = false;
    let deadline = Instant::now() + Duration::from_secs(90);
    while !finished {
        for event in stream.poll() {
            match event {
                StreamEvent::Session(event) => {
                    started = true;
                    state.apply(event);
                }
                StreamEvent::ImportedHistoryEntry(entry) => state.apply(
                    octarium_domain::session::event::SessionEvent::EntryAppended { entry: *entry },
                ),
                StreamEvent::Source(Event::PromptFinished { result: Ok(_), .. }) => finished = true,
                StreamEvent::Source(Event::PromptFinished {
                    result: Err(error), ..
                }) => panic!("ACP prompt failed: {error}"),
                StreamEvent::Refused(error) => panic!("ACP projection refused: {error}"),
                StreamEvent::Source(Event::Closed(result)) => {
                    panic!("ACP closed before completion: {result:?}")
                }
                _ => {}
            }
        }
        assert!(Instant::now() < deadline, "real ACP prompt deadline");
        if !finished {
            let _ = wake_rx.recv_timeout(Duration::from_secs(1));
        }
    }
    assert!(started);
    assert_eq!(state.phase, ConversationPhase::Settled);
    assert!(
        !state.activities.is_empty(),
        "real command must enter the domain tool stream"
    );
    assert!(state.activities.values().any(|activity| activity.state == ActivityState::Succeeded && activity.output.as_ref().is_some_and(|blocks| blocks.iter().any(|block| matches!(block, ContentBlock::Text(text) if text.contains("octarium_acp_probe"))))));
    assert!(state.activities.values().all(|activity| !matches!(
        activity.state,
        ActivityState::Queued | ActivityState::Running
    )));
    eprintln!(
        "real ACP stream settled: {} tool activities, {} canonical rows",
        state.activities.len(),
        state.timeline.len()
    );
    stream.shutdown(Duration::from_secs(5)).unwrap();
}

#[test]
#[ignore = "requires installed agy with a populated ACP session in the workspace"]
fn installed_antigravity_reopens_saved_history() {
    use octarium_acp::agent::{AcpHost, Catalog, Product};
    use octarium_agent_protocol::{
        AgentCatalog, AgentEvent, AgentLaunchRequest, AgentRuntimeHost, HistoryAnchor,
        ResponsePayload, SessionIntent,
    };
    use octarium_domain::{SessionId, session::history::SessionEntryKind};

    let workspace = std::env::var_os("OCTARIUM_AGY_HISTORY_WORKSPACE")
        .map(std::path::PathBuf::from)
        .expect("set OCTARIUM_AGY_HISTORY_WORKSPACE to a workspace with saved ACP history")
        .canonicalize()
        .unwrap();
    let config = agy_config();
    let product = Product::new("agy", ".gemini/antigravity-cli", None, &["PATH", "HOME"]);
    let catalog = Catalog::new(product, config.clone());
    let mut saved = catalog.saved_sessions(&workspace, &workspace).unwrap();
    saved.sort_by_key(|row| std::cmp::Reverse(row.summary.last_activity));
    let index = std::env::var("OCTARIUM_AGY_HISTORY_INDEX")
        .map(|value| value.parse::<usize>().unwrap())
        .unwrap_or(0);
    let saved = saved
        .get(index)
        .expect("agy must list a session at the requested index");
    let mut host = AcpHost::with_catalog(config, catalog);
    let session = SessionId::new("installed-agy-history");
    let start = host
        .start(AgentLaunchRequest::new(session.clone(), workspace).resuming(saved.native.clone()))
        .unwrap();
    assert_eq!(start.native.locator, saved.native);
    let request = host
        .send(
            &session,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        for event in host.poll() {
            match event.kind {
                AgentEvent::Response(response)
                    if response.id.as_deref() == Some(request.as_str()) =>
                {
                    let ResponsePayload::History(Some(batch)) = response.payload else {
                        panic!("expected loaded ACP history");
                    };
                    for role in [
                        octarium_domain::session::message::MessageRole::User,
                        octarium_domain::session::message::MessageRole::Assistant,
                    ] {
                        assert!(batch.entries.iter().any(|entry| matches!(&entry.kind, SessionEntryKind::Message(message) if message.role == role)));
                    }
                    return;
                }
                AgentEvent::Exited { .. } => panic!("agy exited during history load"),
                _ => {}
            }
        }
        assert!(Instant::now() < deadline, "no history response");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "requires installed agy with cached sign-in; opens a real ACP session but sends no prompt"]
fn installed_antigravity_keeps_its_own_namespace_and_model_provenance() {
    use octarium_acp::agent::{AcpHost, Catalog, Product};
    use octarium_agent_protocol::{
        AgentEvent, AgentLaunchRequest, AgentRuntimeHost, NativeSessionRef, ResponsePayload,
        SessionIntent,
    };
    use octarium_domain::SessionId;

    let workspace = tempfile::tempdir().unwrap();
    let config = agy_config();
    let product = Product::new("agy", ".gemini/antigravity-cli", None, &["PATH", "HOME"]);
    let catalog = Catalog::new(product, config.clone());
    let mut host = AcpHost::with_catalog(config, catalog);
    let session = SessionId::new("installed-agy-probe");
    let started = host
        .start(AgentLaunchRequest::new(session.clone(), workspace.path()))
        .unwrap();
    assert!(
        matches!(&started.native.locator, NativeSessionRef::Opaque { namespace, .. } if namespace == "agy")
    );

    let request = host.send(&session, SessionIntent::ReadModels).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut models = None;
    while Instant::now() < deadline && models.is_none() {
        for envelope in host.poll() {
            if let AgentEvent::Response(response) = envelope.kind
                && response.id.as_deref() == Some(request.as_str())
                && let ResponsePayload::Models(Ok(available)) = response.payload
            {
                models = Some(available);
            }
        }
        if models.is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let models = models.expect("agy must report its session model options");
    assert!(!models.is_empty(), "agy advertised no models");
    assert!(
        models.iter().all(|model| model.provider == "agy"),
        "model provenance must stay inside the Antigravity product"
    );
    eprintln!("installed agy advertised {} models", models.len());
    let _ = host.stop(&session, Duration::from_secs(5));
}
