//! Exercise the production Backend entry point, command writer and observation
//! bridge on the same socket. The peer releases A only after local assertions.
use std::{sync::mpsc, time::Instant};

use octarium_api::{RequestPoll, SessionKey};
use octarium_domain::{
    SessionId, TimelineItem,
    session::message::{ContentBlock, MessageRole, NormalizedMessage},
};
use octarium_protocol::{ChannelId, FrameKind, encode};
use octarium_transport::Transport;
use octarium_wire::{
    catalog::WireRegistrySnapshot,
    lifecycle::{WireSubscribeReply, WireSubscriptionEvent, WireSubscriptionSnapshot},
    session::WireSessionSnapshot,
};
use serde_json::json;

use super::{observation::bootstrap, session_updates::snapshot, *};
use crate::ipc::backend::permission_tests::{pair, reply, request, workspace};

#[test]
fn a_slow_session_preserves_its_fifo_without_blocking_events_or_another_session() {
    let mut a = snapshot();
    a.key.workspace = workspace().to_api().unwrap();
    let a_key = a.key.clone();
    let b_key = SessionKey {
        session: SessionId::new("other"),
        ..a_key.clone()
    };
    let mut b = a.clone();
    b.key = b_key.clone();
    b.summary.id = b_key.session.clone();
    let mut after = a.clone();
    after.revision += 1;
    after
        .conversation
        .timeline
        .push(TimelineItem::Message(NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text("arrived before receipt".into())],
            serde_json::Value::Null,
        )));
    after.conversation.timeline_sequences.push(Some(1));
    let expected = after.conversation.timeline.clone();
    let wait = Duration::from_secs(5);
    let (release, gate) = mpsc::channel();
    let (client, peer) = pair(move |mut lane, link| {
        let open = request(&mut lane, &link);
        let id = open.arguments["subscription"].as_u64().unwrap();
        reply(
            &mut lane,
            &link,
            open,
            serde_json::to_value(WireSubscribeReply {
                subscription: id,
                result: WireSubscribeResult::Snapshot {
                    snapshot: Box::new(WireSubscriptionSnapshot {
                        subscription: id,
                        workspace: workspace(),
                        service: bootstrap().service,
                        revision: 1,
                        registry: WireRegistrySnapshot::from(&Default::default()),
                        terminal_agents: vec![],
                        queue_recoveries: vec![],
                        sessions: vec![
                            WireSessionSnapshot::try_from(&a).unwrap(),
                            WireSessionSnapshot::try_from(&b).unwrap(),
                        ],
                    }),
                },
            })
            .unwrap(),
        );
        let first = request(&mut lane, &link);
        assert_eq!(first.arguments["command"]["name"], "a1");
        let other = request(&mut lane, &link);
        assert_eq!(
            other.arguments["command"]["name"], "b1",
            "later A must not overtake its receipt"
        );
        lane.send(
            &encode(
                FrameKind::Event,
                ChannelId::CONTROL,
                &WireSubscriptionEvent {
                    subscription: id,
                    revision: 2,
                    event: WireSubscriptionEventBody::SessionChanged {
                        session: Box::new(WireSessionSnapshot::try_from(&after).unwrap()),
                    },
                },
                &link.limits,
            )
            .unwrap(),
        )
        .unwrap();
        reply(
            &mut lane,
            &link,
            other,
            json!({"kind":"applied","revision":3}),
        );
        gate.recv_timeout(wait).unwrap();
        reply(
            &mut lane,
            &link,
            first,
            json!({"kind":"applied","revision":1}),
        );
        let second = request(&mut lane, &link);
        assert_eq!(second.arguments["command"]["name"], "a2");
        reply(
            &mut lane,
            &link,
            second,
            json!({"kind":"applied","revision":2}),
        );
    });
    let (initial, subscription) = client
        .subscribe_workspace_control(&workspace(), all_subscription_resources(&workspace()))
        .unwrap();
    let WireSubscribeResult::Snapshot { snapshot } = initial.result else {
        panic!("missing snapshot");
    };
    let snapshot = snapshot.to_api().unwrap();
    let mut config = bootstrap();
    config.capabilities.request_capacity = 4;
    let backend = RemoteBackend::start(
        client,
        snapshot.cursor.service.clone(),
        a_key.workspace.clone(),
        snapshot,
        subscription,
        &config,
    )
    .unwrap();
    let submit = |session: &SessionKey, name: &str| {
        backend.command(Command::SetSessionTitle {
            session: session.clone(),
            name: Some(name.into()),
        })
    };
    let a1 = submit(&a_key, "a1").unwrap();
    let a2 = submit(&a_key, "a2").unwrap();
    assert!(matches!(submit(&a_key,"refused"), Err(e) if e.code == ErrorCode::QueueFull));
    let b1 = submit(&b_key, "b1").unwrap();
    assert!(matches!(
        b1.wait_timeout(wait).unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { revision: 3 }))
    ));
    let deadline = Instant::now() + wait;
    while backend.snapshot.lock_or_recover().sessions[0]
        .conversation
        .timeline
        != expected
    {
        assert!(
            Instant::now() < deadline,
            "A's output did not apply while its command was held"
        );
        thread::sleep(Duration::from_millis(10));
    }
    for handle in [&a1, &a2] {
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    }
    release.send(()).unwrap();
    for (handle, n) in [(a1, 1), (a2, 2)] {
        assert!(
            matches!(handle.wait_timeout(wait).unwrap(), RequestPoll::Ready(Ok(CommandResult::Applied { revision })) if revision == n)
        );
    }
    peer.join().unwrap();
}
