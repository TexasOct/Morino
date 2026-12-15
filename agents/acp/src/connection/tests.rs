use std::time::Instant;

use octarium_domain::session::permission::PermissionConsumer;

use super::*;

#[test]
fn immediate_cancel_follows_each_exact_prompt_without_a_peer_started_barrier() {
    use agent_client_protocol::v1::schema::{StopReason, TextContent};
    let config = AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        "cancel".into(),
    ]);
    let mut connection = AcpConnection::connect(
        config,
        SessionOptions::new(std::env::current_dir().unwrap()),
    )
    .unwrap();
    connection.poll();
    for turn in 0..16 {
        let id = connection
            .prompt(vec![ContentBlock::Text(TextContent::new(format!(
                "turn {turn}"
            )))])
            .unwrap();
        connection.cancel().unwrap();
        connection.cancel().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut events = Vec::new();
        loop {
            events.extend(connection.poll());
            if events.iter().any(|event| matches!(event, Event::PromptFinished { id: current, .. } if *current == id)) { break; }
            assert!(
                Instant::now() < deadline,
                "immediate cancellation did not settle turn {turn}: {events:?}"
            );
            std::thread::yield_now();
        }
        assert_eq!(events.iter().filter(|event| matches!(event, Event::PromptFinished { id: current, result: Ok(response) } if *current == id && response.stop_reason == StopReason::Cancelled)).count(), 1);
        assert!(!events.iter().any(|event| matches!(event, Event::Closed(_))));
        connection.cancel().unwrap(); // An idle Stop must not cancel the next turn.
    }
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn cancellation_retains_permission_settlement_while_the_ordinary_event_channel_is_full() {
    let consumer = PermissionConsumer::default();
    let _guard = consumer.acquire();
    let config = AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        "permission-pressure".into(),
    ]);
    let mut connection = AcpConnection::connect(
        config,
        SessionOptions::new(std::env::current_dir().unwrap()).with_permission_consumer(consumer),
    )
    .unwrap();
    connection.poll(); // Discard the startup baseline, not permission evidence.
    let id = connection
        .prompt(vec![ContentBlock::Text(
            agent_client_protocol::v1::schema::TextContent::new("pressure"),
        )])
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while connection.events.len() != EVENT_CAPACITY {
        assert!(Instant::now() < deadline, "ordinary channel never filled");
        assert!(!connection.is_closed());
        std::thread::sleep(Duration::from_millis(2));
    }
    connection.cancel().unwrap();
    // The cancel task queues terminal permission evidence independently. Do not
    // drain the ordinary channel until this is known to be present.
    while connection.permission_terminal.lock().unwrap().is_empty() {
        assert!(
            Instant::now() < deadline,
            "cancellation blocked by output pressure"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut events = connection.poll();
    loop {
        if events.iter().any(
            |event| matches!(event, Event::PromptFinished { id: current, .. } if *current == id),
        ) {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
        events.extend(connection.poll());
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::PermissionRequested(_)))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::PermissionSettled { .. }))
            .count(),
        1
    );
    let requested = events
        .iter()
        .position(|event| matches!(event, Event::PermissionRequested(_)))
        .unwrap();
    let settled = events
        .iter()
        .position(|event| matches!(event, Event::PermissionSettled { .. }))
        .unwrap();
    assert!(requested < settled);
    assert!(events.iter().any(|event| matches!(event, Event::PromptFinished { id: current, result: Ok(response) } if *current == id && response.stop_reason == agent_client_protocol::v1::schema::StopReason::Cancelled)));
    assert_eq!(connection.permission_slots.load(Ordering::Acquire), 0);
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn explicit_message_id_text_chunks_coalesce_within_budget_without_crossing_turns_or_anonymous_chunks()
 {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };

    let sid = SessionId::new("s-1");
    let make_chunk = |msg_id: Option<&str>, text: &str, thought: bool| {
        let mut chunk = ContentChunk::new(ContentBlock::Text(TextContent::new(text)));
        chunk.message_id = msg_id.map(|id| id.to_owned().into());
        SessionNotification::new(
            sid.clone(),
            if thought {
                SessionUpdate::AgentThoughtChunk(chunk)
            } else {
                SessionUpdate::AgentMessageChunk(chunk)
            },
        )
    };

    let mut prev = make_chunk(Some("m-1"), "hello ", false);
    let mut prev_bytes = 6usize;
    let next = make_chunk(Some("m-1"), "world", false);
    assert!(try_coalesce_update(&mut prev, &mut prev_bytes, &next, 5));
    assert_eq!(prev_bytes, 11);
    match &prev.update {
        SessionUpdate::AgentMessageChunk(c) => match &c.content {
            ContentBlock::Text(t) => assert_eq!(t.text, "hello world"),
            other => panic!("unexpected content: {other:?}"),
        },
        other => panic!("unexpected update: {other:?}"),
    }

    // Anonymous chunks (message_id: None) never coalesce so backpressure tests remain exact.
    let mut anon = make_chunk(None, "a", false);
    let mut anon_bytes = 1usize;
    let anon_next = make_chunk(None, "b", false);
    assert!(!try_coalesce_update(
        &mut anon,
        &mut anon_bytes,
        &anon_next,
        1
    ));

    // Different message_id or message/thought kind or over MAX_UPDATE_BYTES never coalesce.
    assert!(!try_coalesce_update(
        &mut prev,
        &mut prev_bytes,
        &make_chunk(Some("m-2"), "other", false),
        5
    ));
    assert!(!try_coalesce_update(
        &mut prev,
        &mut prev_bytes,
        &make_chunk(Some("m-1"), "thought", true),
        7
    ));
    assert!(!try_coalesce_update(
        &mut prev,
        &mut prev_bytes,
        &make_chunk(Some("m-1"), "too big", false),
        MAX_UPDATE_BYTES
    ));
}

#[test]
fn driver_cleanup_drop_populates_physical_exit_and_signals_wake_on_panic() {
    let (events_tx, _events_rx) = async_channel::bounded(4);
    let (fatal_tx, _fatal_rx) = async_channel::bounded(1);
    let (finished_tx, finished_rx) = mpsc::sync_channel(1);
    let physical_exit = Arc::new(Mutex::new(None));
    let backpressure_exceeded = Arc::new(AtomicBool::new(false));
    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_counter = wake_count.clone();
    let shared = Shared {
        events: events_tx,
        bytes: Arc::new(AtomicUsize::new(0)),
        pending: Arc::new(AtomicU64::new(3)),
        configuration: Arc::new(AtomicU64::new(5)),
        wake: Arc::new(Mutex::new(Some(Arc::new(move || {
            wake_counter.fetch_add(1, Ordering::AcqRel);
        })))),
        fatal: fatal_tx,
        failed: Arc::new(AtomicBool::new(false)),
        backpressure_exceeded: backpressure_exceeded.clone(),
        auto_approve: Arc::new(AtomicBool::new(false)),
        physical_exit: physical_exit.clone(),
        permission_terminal: Arc::new(Mutex::new(Vec::new())),
        permission_slots: Arc::new(AtomicUsize::new(0)),
        order: Arc::new(AtomicU64::new(1)),
        event_lock: Arc::new(Mutex::new(())),
        cancel_requested: Arc::new(AtomicU64::new(0)),
        space_notify: Arc::new(tokio::sync::Notify::new()),
    };
    let _ = shared.fail("ACP event bytes exceed capacity");
    assert!(backpressure_exceeded.load(Ordering::Acquire));

    let terminal = Arc::new(Mutex::new(None));
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let cleanup = DriverCleanup {
        terminal: terminal.clone(),
        exiting: shared,
        finished_tx: Some(finished_tx),
        done: done.clone(),
        result: None,
    };
    drop(cleanup);

    assert_eq!(*physical_exit.lock().unwrap(), Some(None));
    let recorded = terminal.lock().unwrap().take().expect("terminal recorded");
    assert!(recorded.result.unwrap_err().contains("panicked"));
    assert_eq!(recorded.pending, 3);
    assert_eq!(recorded.configuration, 5);
    assert!(finished_rx.try_recv().is_ok());
    assert!(wake_count.load(Ordering::Acquire) >= 1);
    assert!(*done.0.lock().unwrap());
}
