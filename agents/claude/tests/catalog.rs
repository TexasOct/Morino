#![cfg(unix)]
//! Read-only discovery and history over a real native transcript shape.
use std::{
    fs::OpenOptions,
    time::{Duration, Instant},
};

use morino_agent_protocol::{
    AgentCatalog, AgentEvent, AgentLaunchRequest, AgentRuntimeHost, HistoryAnchor,
    HistoryOpenLimits, HistoryPageError, HistoryPageLimits, NativeSessionRef, SessionIntent,
    catalog::ExecutionSource, intent::PromptDelivery,
};
use morino_claude::{ClaudeCatalog, ClaudeHost};
use morino_domain::{
    SessionId,
    session::{history::SessionEntryKind, message::MessageRole},
};
#[path = "support/fixture.rs"]
mod fixture;

use fixture::{Fixture, SESSION};

/// Run one turn through the real host so a native transcript exists.
fn transcript(mode: &str, prompt: &str) -> Fixture {
    let fixture = Fixture::new(mode);
    let mut host = ClaudeHost::new(fixture.config.clone());
    host.start(fixture.request()).expect("started");
    host.send(
        &SessionId::new(SESSION),
        SessionIntent::Prompt {
            text: prompt.into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .expect("prompt accepted");
    fixture::drain_until(
        &mut host,
        |event| {
            matches!(
                event,
                AgentEvent::Session(morino_domain::session::event::SessionEvent::AgentSettled)
            )
        },
        "settled turn",
    );
    fixture
}

#[test]
fn saved_sessions_are_scoped_to_the_recorded_workspace() {
    let fixture = transcript("rich", "hello there");
    let catalog = ClaudeCatalog::new(fixture.config.clone());
    assert_eq!(
        catalog.storage_root(&fixture.workspace).expect("root"),
        fixture.workspace
    );
    let saved = catalog
        .saved_sessions(&fixture.workspace, &fixture.workspace)
        .expect("saved sessions");
    assert_eq!(saved.len(), 1);
    let session = &saved[0];
    assert_ne!(session.summary.id.0, SESSION);
    assert!(session.summary.id.0.len() >= 36);
    assert_eq!(
        session.summary.first_message.as_deref(),
        Some("hello there")
    );
    assert_eq!(
        session.summary.runtime_state,
        morino_domain::RuntimeState::Dormant
    );
    assert!(session.summary.session_file.is_some());
    assert!(session.summary.last_activity > 0);
    assert!(session.binding.is_some());
    assert_eq!(
        catalog
            .saved_identity(session)
            .expect("identity")
            .session_id
            .0,
        session.summary.id.0
    );
}

#[test]
fn opening_a_saved_session_hydrates_the_native_transcript() {
    let fixture = transcript("rich", "use a tool");
    let catalog = ClaudeCatalog::new(fixture.config.clone());
    let saved = catalog
        .saved_sessions(&fixture.workspace, &fixture.workspace)
        .expect("saved sessions")
        .remove(0);
    let opening = catalog
        .open_saved(&fixture.workspace, &saved.summary.id, &saved.native)
        .expect("opening");
    assert!(opening.history.batch.entries.len() >= 3);
    assert!(opening.history.batch.leaf_id.is_some());
    assert_eq!(
        opening.history.selection.model.map(|model| model.id),
        Some("claude-sonnet-4-5".to_owned())
    );
    assert!(!catalog.requires_runtime_history(&saved.summary.id));
    assert!(!catalog.supports_history_index());

    // A different local identity may not borrow this transcript.
    assert!(
        catalog
            .open_saved(
                &fixture.workspace,
                &SessionId::new("another-session"),
                &saved.native
            )
            .is_err()
    );
    assert!(
        catalog
            .open_saved(
                &fixture.workspace,
                &saved.summary.id,
                &NativeSessionRef::opaque("codex-app-server", "[]")
            )
            .is_err()
    );
}

#[test]
fn history_pages_walk_backwards_with_stable_continuations() {
    let fixture = transcript("rich", "use a tool");
    let catalog = ClaudeCatalog::new(fixture.config.clone());
    let saved = catalog
        .saved_sessions(&fixture.workspace, &fixture.workspace)
        .expect("saved sessions")
        .remove(0);
    let identity = catalog.saved_identity(&saved).expect("identity");
    let mut pages = catalog
        .open_history_pages(
            &fixture.workspace,
            &identity,
            HistoryOpenLimits::new(64 * 1024).expect("open limits"),
        )
        .expect("page source");
    let limits = HistoryPageLimits::new(2)
        .expect("limits")
        .with_byte_budget(256 * 1024, 512 * 1024)
        .expect("budget");
    let first = pages.read(None, limits).expect("first page");
    assert_eq!(first.entries.len(), 2);
    assert!(first.source_bytes > 0);
    assert!(first.scanned_bytes > 0);
    let cursor = first.next_older.expect("older page");
    let second = pages.read(Some(&cursor), limits).expect("second page");
    assert!(!second.entries.is_empty());
    // Continuations belong to this opened view only.
    let other = catalog
        .open_history_pages(
            &fixture.workspace,
            &identity,
            HistoryOpenLimits::new(64 * 1024).expect("open limits"),
        )
        .expect("other source");
    assert!(
        catalog
            .open_history_pages(
                &fixture.workspace,
                &identity,
                HistoryOpenLimits::new(64 * 1024).expect("open limits")
            )
            .expect("third source")
            .read(Some(&cursor), limits)
            .is_err()
    );
    drop(other);
    let exact = pages.read_exact_history(None).expect("exact history");
    assert!(exact.entries.len() >= 3);

    // Anchored tail paging returns entries strictly older than the anchor,
    // and resolves tool_name across page boundaries.
    let anchor = exact
        .entries
        .last()
        .and_then(|entry| entry.meta.id.as_deref())
        .expect("latest entry id");
    let before = pages
        .read_tail_before(anchor, HistoryPageLimits::default())
        .expect("anchored tail");
    assert!(
        before
            .entries
            .iter()
            .all(|e| e.meta.id.as_deref() != Some(anchor))
    );
    assert_eq!(
        before.entries.len() + 1,
        exact.entries.len(),
        "tail strictly before the leaf must omit only the leaf"
    );
    assert!(matches!(
        pages.read_tail_before("missing-anchor", HistoryPageLimits::default()),
        Err(HistoryPageError::AnchorNotFound)
    ));

    // When a page starts on a tool_result whose tool_use lives in an older page,
    // the page still carries the tool name for UI call/result pairing.
    let mut single_entry_pages = catalog
        .open_history_pages(
            &fixture.workspace,
            &identity,
            HistoryOpenLimits::new(64 * 1024).expect("open limits"),
        )
        .expect("single-entry page source");
    let mut all_paged = Vec::new();
    let mut cursor = None;
    let one = HistoryPageLimits::new(1).expect("single limit");
    loop {
        let page = single_entry_pages
            .read(cursor.as_ref(), one)
            .expect("one-entry page");
        all_paged.splice(0..0, page.entries);
        match page.next_older {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    let tool_result = all_paged
        .iter()
        .find_map(|entry| match &entry.kind {
            SessionEntryKind::Message(message) if message.role == MessageRole::ToolResult => {
                Some(message)
            }
            _ => None,
        })
        .expect("tool_result entry in fixture transcript");
    assert!(
        tool_result
            .tool_name
            .as_deref()
            .is_some_and(|name| !name.is_empty()),
        "tool_result must retain tool_name across page boundaries"
    );
    assert!(tool_result.result_presentation.is_some());

    // Appending to the pinned transcript invalidates anchored reads and exact reads.
    let path = saved.summary.session_file.expect("session file");
    let mut file = OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open transcript for append");
    use std::io::Write as _;
    writeln!(
        file,
        "{{\"type\":\"queue-operation\",\"operation\":\"enqueue\"}}"
    )
    .expect("append");
    drop(file);
    assert!(matches!(
        pages.read_tail_before(anchor, HistoryPageLimits::default()),
        Err(HistoryPageError::ResetRequired)
    ));
    assert!(matches!(
        pages.read_exact_history(None),
        Err(HistoryPageError::ResetRequired)
    ));
}

#[test]
fn captured_bytes_are_validated_by_their_own_identity() {
    let fixture = transcript("rich", "hello");
    let catalog = ClaudeCatalog::new(fixture.config.clone());
    let saved = catalog
        .saved_sessions(&fixture.workspace, &fixture.workspace)
        .expect("saved sessions")
        .remove(0);
    let path = saved.summary.session_file.clone().expect("session file");
    let bytes = std::fs::read(&path).expect("transcript");
    let source = catalog.source_identity(&bytes).expect("source identity");
    assert_eq!(source.session.0, saved.summary.id.0);
    assert_eq!(source.format_version, Some(1));
    let captured = catalog
        .read_captured(&fixture.workspace, &saved.summary.id, &saved.native, &bytes)
        .expect("captured history");
    assert_eq!(captured.format_version, 1);
    assert!(captured.history.batch.entries.len() >= 2);
    assert!(
        captured
            .recorded_workspace
            .ends_with(fixture.workspace.file_name().expect("workspace name"))
    );
    assert!(
        catalog
            .native_ref(&fixture.workspace, &path)
            .is_some_and(|native| native == saved.native)
    );
}

#[test]
fn resume_locators_are_interpreted_without_launching() {
    let fixture = Fixture::new("rich");
    let catalog = ClaudeCatalog::new(fixture.config.clone());
    let locator = NativeSessionRef::opaque(
        "claude-code",
        serde_json::to_string(&(fixture.home.path().to_path_buf(), SESSION.to_owned()))
            .expect("locator"),
    );
    let request =
        AgentLaunchRequest::new(SessionId::new(SESSION), &fixture.workspace).resuming(locator);
    let source = catalog
        .execution_source(&request)
        .expect("execution source")
        .expect("resume source");
    assert!(matches!(
        source,
        ExecutionSource::Opaque { ref namespace, .. }
            if namespace == "claude-code"
    ));
    let mismatch = AgentLaunchRequest::new(SessionId::new("other"), &fixture.workspace).resuming(
        NativeSessionRef::opaque(
            "claude-code",
            serde_json::to_string(&(fixture.home.path().to_path_buf(), SESSION.to_owned()))
                .expect("locator"),
        ),
    );
    assert!(catalog.execution_source(&mismatch).is_err());
    assert!(
        catalog
            .execution_source(&AgentLaunchRequest::new(
                SessionId::new(SESSION),
                &fixture.workspace
            ))
            .expect("fresh")
            .is_none()
    );
}

#[test]
fn the_offline_catalog_reads_models_and_confirmed_effort_without_a_turn() {
    let fixture = Fixture::new("rich");
    let catalog = ClaudeCatalog::new(fixture.config.clone());
    let models = catalog
        .model_catalog(&fixture.workspace)
        .expect("model catalog");
    use morino_agent_protocol::ThinkingLevel;
    assert_eq!(models.models.len(), 2);
    assert_eq!(models.default.thinking, Some(ThinkingLevel::Medium));
    let [capability] = models.capabilities.as_slice() else {
        panic!("only the default model advertised levels and confirmed effort");
    };
    assert_eq!(capability.model.id, "default");
    assert_eq!(
        capability.levels,
        [
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High
        ]
    );
    assert_eq!(
        models.default.model.map(|model| model.id),
        Some("default".to_owned())
    );
    assert!(
        models
            .models
            .iter()
            .any(|model| model.id == "sonnet" && model.name == "Sonnet")
    );
}

#[test]
fn read_history_intent_is_available_through_the_live_host() {
    let fixture = transcript("rich", "hello");
    let mut host = ClaudeHost::new(fixture.config.clone());
    host.start(fixture.request()).expect("started");
    let receipt = host
        .send(
            &SessionId::new(SESSION),
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::After("missing".into()),
            },
        )
        .expect("history intent accepted");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut failed = false;
    while Instant::now() < deadline {
        for envelope in host.poll() {
            if let AgentEvent::Response(response) = envelope.kind
                && response.id.as_deref() == Some(receipt.as_str())
            {
                failed = !response.success;
            }
        }
        if failed {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        failed,
        "an absent anchor must not be reported as empty history"
    );
}

#[test]
fn claude_pages_certify_native_uuid_links_and_exclude_split_and_unknown_records() {
    let fixture = transcript("rich", "hello");
    let catalog = ClaudeCatalog::new(fixture.config.clone());
    let saved = catalog
        .saved_sessions(&fixture.workspace, &fixture.workspace)
        .expect("saved sessions")
        .remove(0);
    let path = saved.summary.session_file.clone().expect("session file");
    let session_id = &saved.summary.id.0;
    let lines = [
        serde_json::json!({
            "type": "user",
            "uuid": "u0",
            "parentUuid": null,
            "cwd": fixture.workspace,
            "sessionId": session_id,
            "message": {"role": "user", "content": "start"}
        }),
        serde_json::json!({
            "type": "assistant",
            "uuid": "a1",
            "parentUuid": "u0",
            "cwd": fixture.workspace,
            "sessionId": session_id,
            "message": {
                "id": "msg-a1",
                "role": "assistant",
                "model": "sonnet",
                "content": [
                    {"type": "tool_use", "id": "c1", "name": "Read", "input": {"path": "a.rs"}},
                    {"type": "tool_use", "id": "c2", "name": "Read", "input": {"path": "b.rs"}}
                ]
            }
        }),
        serde_json::json!({
            "type": "user",
            "uuid": "u2",
            "parentUuid": "a1",
            "cwd": fixture.workspace,
            "sessionId": session_id,
            "message": {
                "role": "user",
                "content": [
                    {"type": "tool_result", "tool_use_id": "c1", "content": "alpha"},
                    {"type": "tool_result", "tool_use_id": "c2", "content": "beta"}
                ]
            }
        }),
        serde_json::json!({
            "type": "future_record",
            "uuid": "x1",
            "parentUuid": "u0",
            "cwd": fixture.workspace,
            "sessionId": session_id
        }),
        serde_json::json!({
            "type": "assistant",
            "uuid": "a2",
            "parentUuid": "u2",
            "cwd": fixture.workspace,
            "sessionId": session_id,
            "message": {
                "id": "msg-a2",
                "role": "assistant",
                "model": "sonnet",
                "content": "done"
            }
        }),
    ];
    let body = lines
        .iter()
        .map(|value| format!("{value}\n"))
        .collect::<String>();
    std::fs::write(&path, body).expect("rewrite fixture transcript");

    let identity = catalog.saved_identity(&saved).expect("identity");
    let mut pages = catalog
        .open_history_pages(
            &fixture.workspace,
            &identity,
            HistoryOpenLimits::new(64 * 1024).expect("open limits"),
        )
        .expect("page source");
    let full = pages
        .read(None, HistoryPageLimits::default())
        .expect("full page");
    let continuity = full
        .continuity
        .as_ref()
        .expect("Claude page carries continuity proof");
    let certified_ids: Vec<_> = full
        .entries
        .iter()
        .enumerate()
        .filter(|(idx, _)| continuity.is_certified(*idx))
        .map(|(_, entry)| entry.meta.id.as_deref().unwrap())
        .collect();
    assert_eq!(certified_ids, ["u0", "a1", "a2"]);

    // Even when a one-entry page splits the multi-tool_result record so only
    // part 0 or part 1 is visible, neither fragment may be certified.
    let mut one_entry_pages = catalog
        .open_history_pages(
            &fixture.workspace,
            &identity,
            HistoryOpenLimits::new(64 * 1024).expect("open limits"),
        )
        .expect("single-entry page source");
    let mut cursor = None;
    let mut single_certified = Vec::new();
    let one = HistoryPageLimits::new(1).expect("single limit");
    loop {
        let page = one_entry_pages.read(cursor.as_ref(), one).expect("page");
        let continuity = page.continuity.as_ref().expect("continuity");
        for (idx, entry) in page.entries.iter().enumerate() {
            if continuity.is_certified(idx) {
                single_certified.push(entry.meta.id.clone().unwrap());
            }
        }
        match page.next_older {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    single_certified.reverse();
    assert_eq!(single_certified, ["u0", "a1", "a2"]);
}

#[test]
fn native_ref_and_read_child_history_support_claude_subagent_transcripts() {
    let fixture = transcript("rich", "hello");
    let catalog = ClaudeCatalog::new(fixture.config.clone());
    let saved = catalog
        .saved_sessions(&fixture.workspace, &fixture.workspace)
        .expect("saved sessions")
        .remove(0);
    let parent_file = saved.summary.session_file.clone().expect("parent file");
    let child_dir = parent_file.with_extension("").join("subagents");
    std::fs::create_dir_all(&child_dir).expect("child dir");
    let child_path = child_dir.join("agent-child-abc.jsonl");
    let lines = [
        serde_json::json!({
            "type": "user",
            "uuid": "cu1",
            "parentUuid": null,
            "isSidechain": true,
            "cwd": fixture.workspace,
            "sessionId": saved.summary.id.0,
            "message": { "role": "user", "content": "Inspect architecture" }
        }),
        serde_json::json!({
            "type": "assistant",
            "uuid": "ct1",
            "parentUuid": "cu1",
            "isSidechain": true,
            "cwd": fixture.workspace,
            "sessionId": saved.summary.id.0,
            "message": {
                "id": "cm1",
                "role": "assistant",
                "content": [{ "type": "tool_use", "id": "tc1", "name": "Bash", "input": { "command": "ls" } }]
            }
        }),
        serde_json::json!({
            "type": "assistant",
            "uuid": "ct2",
            "parentUuid": "ct1",
            "isSidechain": true,
            "cwd": fixture.workspace,
            "sessionId": saved.summary.id.0,
            "message": {
                "id": "cm1",
                "role": "assistant",
                "content": [{ "type": "tool_use", "id": "tc2", "name": "Read", "input": { "file_path": "lib.rs" } }]
            }
        }),
        serde_json::json!({
            "type": "user",
            "uuid": "cr1",
            "parentUuid": "ct1",
            "isSidechain": true,
            "cwd": fixture.workspace,
            "sessionId": saved.summary.id.0,
            "message": {
                "role": "user",
                "content": [{ "type": "tool_result", "tool_use_id": "tc1", "content": "lib.rs" }]
            }
        }),
        serde_json::json!({
            "type": "user",
            "uuid": "cr2",
            "parentUuid": "ct2",
            "isSidechain": true,
            "cwd": fixture.workspace,
            "sessionId": saved.summary.id.0,
            "message": {
                "role": "user",
                "content": [{ "type": "tool_result", "tool_use_id": "tc2", "content": "pub fn ok() {}" }]
            }
        }),
    ];
    let bytes: Vec<u8> = lines
        .iter()
        .map(|entry| format!("{entry}\n"))
        .collect::<String>()
        .into_bytes();
    std::fs::write(&child_path, &bytes).expect("write child transcript");

    // Canonicalized path (e.g. /private/var on macOS) resolves to parent session locator.
    let canon_child = std::fs::canonicalize(&child_path).expect("canonical child");
    let native = catalog
        .native_ref(&child_dir, &canon_child)
        .expect("subagent transcript locator");
    assert_eq!(native, saved.native);

    // Non-agent files under subagents/ stay rejected.
    assert!(
        catalog
            .native_ref(&child_dir, &child_dir.join("agent-child-abc.meta.json"))
            .is_none()
    );

    let batch = catalog
        .read_child_history(&saved.summary.id, &native, &bytes, None)
        .expect("decoded child history");
    let ancestry = batch.child_ancestry().expect("linear ancestry");
    assert_eq!(ancestry.entries.len(), 5);
    assert_eq!(batch.leaf_id.as_deref(), Some("cr2"));

    // Pinning an execution_leaf restricts ancestry to that point.
    let pinned = catalog
        .read_child_history(&saved.summary.id, &native, &bytes, Some("cr1"))
        .expect("pinned child history");
    assert_eq!(pinned.leaf_id.as_deref(), Some("cr1"));
    assert_eq!(pinned.child_ancestry().unwrap().entries.len(), 4);

    // Wrong parent session id fails closed.
    assert!(
        catalog
            .read_child_history(&SessionId::new("foreign-session"), &native, &bytes, None)
            .is_err()
    );
}
