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
