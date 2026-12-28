//! Actual reader → remote subscription → bridge failure, not a publication mock.
use std::{num::NonZeroUsize, sync::mpsc};

use morino_api::events::SubscriptionPoll;
use morino_protocol::{ChannelId, FrameKind, encode};
use morino_transport::Transport;
use morino_ui_core::ipc::lease::LeaseScope;
use morino_ui_terminal::daemon::test_support::OutputFixture;
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::{OPERATION_BOOTSTRAP, WireBootstrap, WireCapabilities, WireRegistrySnapshot},
    error::{WireBackendError, WireErrorCode},
    ids::{WireBackendId, WireServiceId},
    lifecycle::{
        OPERATION_SUBSCRIBE, OPERATION_UNSUBSCRIBE, WireResync, WireSubscribeReply,
        WireSubscribeResult, WireSubscriptionSnapshot, WireUnsubscribed,
    },
};

use super::{
    permission_tests::{pair, reply, request, workspace},
    *,
};

pub(super) fn bootstrap() -> WireBootstrap {
    WireBootstrap {
        schema: WIRE_SCHEMA_VERSION,
        service: WireServiceId {
            backend: WireBackendId {
                value: "local".into(),
            },
            epoch: 7,
        },
        capabilities: WireCapabilities::catalog(),
        can_manage_host: true,
        can_manage_pairing: true,
        route_revision: 0,
        host_info: Default::default(),
    }
}

fn exercise_failure(close_link: bool, oversized: bool) {
    let (start, started) = mpsc::channel();
    let (finish, finished) = mpsc::channel();
    let (client, server) = pair(move |mut lane, session| {
        let subscribe = request(&mut lane, &session);
        assert_eq!(subscribe.name.as_str(), OPERATION_SUBSCRIBE);
        let id = subscribe.arguments["subscription"].as_u64().unwrap();
        reply(
            &mut lane,
            &session,
            subscribe,
            serde_json::to_value(WireSubscribeReply {
                subscription: id,
                result: WireSubscribeResult::Snapshot {
                    snapshot: Box::new(WireSubscriptionSnapshot {
                        subscription: id,
                        workspace: workspace(),
                        service: bootstrap().service,
                        revision: 1,
                        registry: WireRegistrySnapshot {
                            version: None,
                            archived_projects: vec![],
                            host_name: None,
                            projects: vec![],
                            workspaces: vec![],
                            workspace_naming: Default::default(),
                        },
                        terminal_agents: vec![],
                        queue_recoveries: vec![],
                        sessions: vec![],
                    }),
                },
            })
            .unwrap(),
        );
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        if close_link {
            return;
        }
        lane.send(
            &encode(
                FrameKind::Resync,
                ChannelId::CONTROL,
                &WireResync {
                    subscription: id,
                    revision: 2,
                    reason: "fixture barrier".into(),
                },
                &session.limits,
            )
            .unwrap(),
        )
        .unwrap();
        let refresh = request(&mut lane, &session);
        assert_eq!(refresh.name.as_str(), OPERATION_SUBSCRIBE);
        assert_eq!(
            refresh.arguments["mode"], "workspace_control",
            "resync must not request full history"
        );
        let replacement = refresh.arguments["subscription"].as_u64().unwrap();
        reply(
            &mut lane,
            &session,
            refresh,
            serde_json::to_value(WireSubscribeReply {
                subscription: replacement,
                result: WireSubscribeResult::Failed {
                    error: WireBackendError::new(
                        if oversized {
                            WireErrorCode::Oversized
                        } else {
                            WireErrorCode::SynchronizationFailed
                        },
                        "fixture refused refresh",
                    ),
                },
            })
            .unwrap(),
        );
        // A failed provisional subscription is dropped on the original lane.
        let independent = loop {
            let next = request(&mut lane, &session);
            if next.name.as_str() != OPERATION_UNSUBSCRIBE {
                break next;
            }
            let subscription = next.arguments["subscription"].as_u64().unwrap();
            reply(
                &mut lane,
                &session,
                next,
                serde_json::to_value(WireUnsubscribed {
                    subscription,
                    removed: true,
                })
                .unwrap(),
            );
        };
        assert_eq!(independent.name.as_str(), OPERATION_BOOTSTRAP);
        reply(
            &mut lane,
            &session,
            independent,
            serde_json::to_value(bootstrap()).unwrap(),
        );
        finished.recv_timeout(Duration::from_secs(5)).unwrap();
    });
    let key = workspace().to_api().unwrap();
    // Isolate bridge-owned output withdrawal from reader-owned lane scopes.
    let output_scope = Arc::new(LeaseScope::default());
    let output = OutputFixture::new(&output_scope);
    let (initial, remote) = client
        .subscribe(&workspace(), all_subscription_resources(&workspace()))
        .unwrap();
    let WireSubscribeResult::Snapshot { snapshot: initial } = initial.result else {
        panic!("initial snapshot")
    };
    let snapshot = Arc::new(Mutex::new(initial.to_api().unwrap()));
    let service = snapshot.lock().unwrap().cursor.service.clone();
    let events = Arc::new(SubscriptionSource::<BackendEvent>::new(
        snapshot.lock().unwrap().cursor.clone(),
    ));
    let subscription = Arc::new(tokio::sync::Mutex::new(Some(remote)));
    let invalidation = Arc::new(Mutex::new(None::<Invalidation>));
    let (woke, wake_seen) = mpsc::channel();
    let observer = events
        .subscribe(
            NonZeroUsize::new(8).unwrap(),
            Some(Arc::new({
                let invalidation = invalidation.clone();
                move || {
                    woke.send(invalidation.lock().unwrap().clone()).unwrap();
                }
            })),
        )
        .unwrap();
    let (output_woke, output_seen) = mpsc::channel();
    output.wake(Arc::new({
        let subscription = subscription.clone();
        let invalidation = invalidation.clone();
        move || {
            let unlocked = subscription.try_lock().is_ok();
            let recorded = invalidation.lock().unwrap().is_some();
            output_woke.send((unlocked, recorded)).unwrap();
        }
    }));
    let bridge = crate::async_runtime::spawn({
        let client = client.clone();
        let events = events.clone();
        let snapshot = snapshot.clone();
        let subscription = subscription.clone();
        let invalidation = invalidation.clone();
        async move {
            event_loop_async(
                client,
                workspace(),
                key,
                service,
                events,
                snapshot,
                subscription,
                Arc::new(AtomicBool::new(false)),
                invalidation,
                output_scope,
            )
            .await
        }
    });
    start.send(()).unwrap();
    let (unlocked, recorded) = output_seen.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        unlocked,
        "output wake must not hold the subscription revision barrier"
    );
    assert!(
        recorded,
        "observation failure must be visible before output wake"
    );
    let failure = wake_seen
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .expect("failure before subscriber wake");
    let expected = if close_link {
        InvalidationReason::EndOfStream
    } else {
        InvalidationReason::ObservationFailed
    };
    assert_eq!(failure.reason, expected);
    if !close_link {
        assert_eq!(
            failure.error_code,
            Some(if oversized {
                ErrorCode::Oversized
            } else {
                ErrorCode::SynchronizationFailed
            })
        );
    }
    crate::async_runtime::runtime().block_on(bridge).unwrap();
    // A diagnostic can precede Closed on an actual link failure.
    loop {
        match observer.try_poll().unwrap() {
            SubscriptionPoll::Closed => break,
            SubscriptionPoll::Event(_) | SubscriptionPoll::ResyncRequired { .. } => {}
            SubscriptionPoll::Empty => panic!("bridge must be closed"),
        }
    }
    output.assert_revoked();
    if !close_link {
        assert!(client.invalidation().is_none());
        assert!(client.closed_reason().is_none());
        let independent: WireBootstrap = client
            .call(
                OPERATION_BOOTSTRAP,
                serde_json::json!({ "schema": WIRE_SCHEMA_VERSION }),
            )
            .unwrap();
        assert_eq!(independent.service, bootstrap().service);
        finish.send(()).unwrap();
    }
    client.disconnect("fixture finished");
    server.join().unwrap();
}

#[test]
fn resubscribe_failure_withdraws_only_the_observation_and_keeps_other_rpc_live() {
    exercise_failure(false, false);
}

/// Locks down the reported failure path separately from a socket disconnect.
#[test]
fn oversized_resnapshot_withdraws_workspace_observation_but_not_rpc_transport() {
    exercise_failure(false, true);
}

#[test]
fn closed_observation_records_cause_before_output_wake_and_releases_revision_barrier() {
    exercise_failure(true, false);
}
