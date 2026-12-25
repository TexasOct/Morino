use std::{
    num::NonZeroUsize,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use morino_api::{
    BackendId, ServiceId,
    events::{BackendEvent, EventHub},
};
use morino_protocol::{FrameKind, Limits};
use morino_transport::TransportError;
use morino_wire::{
    ids::WireWorkspaceKey,
    lifecycle::{WireResync, WireSubscriptionResource},
};

use super::{
    super::writer::{CloseReason, Writer, close_lane_for_test},
    decoded,
};
use crate::ipc::streams::{ResyncDelivery, poll_subscription, retry_resync, wait_for_resync};

#[test]
fn cancelled_resync_is_not_a_subscription_delivery_failure() {
    let (sender, _receiver) = mpsc::sync_channel(1);
    sender.send(vec![0]).unwrap();
    let writer = Writer::for_test_with_queued_bytes(sender, Limits::default(), 1);
    let stop = AtomicBool::new(true);
    let delivery = wait_for_resync(&writer, 9, 2, "test overflow", &stop);
    if delivery == ResyncDelivery::Failed {
        writer.close(CloseReason::SubscriptionLoss);
    }
    assert_eq!(delivery, ResyncDelivery::Cancelled);
    let mut expired = Some(Instant::now());
    assert!(!retry_resync(&writer, 9, 2, &mut expired, &stop));
    assert!(
        !writer.is_closed(),
        "unsubscribe must not close unrelated operations"
    );
}

#[test]
fn a_lane_terminal_transition_can_only_be_owned_once() {
    let closed = AtomicBool::new(false);
    let shutdown = Mutex::new(None);
    assert!(close_lane_for_test(
        &closed,
        &shutdown,
        CloseReason::WriteTransport,
        Some(&TransportError::Timeout)
    ));
    assert!(!close_lane_for_test(
        &closed,
        &shutdown,
        CloseReason::EndOfStream,
        None
    ));
    assert!(!close_lane_for_test(
        &closed,
        &shutdown,
        CloseReason::Protocol,
        None
    ));
}

#[test]
fn sticky_hub_overflow_sends_one_barrier_and_releases_the_listener() {
    let hub = EventHub::<(), BackendEvent>::new(
        ServiceId {
            backend: BackendId::parse("test").expect("backend"),
            epoch: 1,
        },
        (),
    );
    let bootstrap = hub
        .snapshot_subscribe(NonZeroUsize::new(1).expect("capacity"), None)
        .expect("subscription");
    for _ in 0..2 {
        hub.publish(|_| BackendEvent::QueueRecoveriesChanged)
            .expect("publication");
    }

    let (sender, receiver) = mpsc::sync_channel(16);
    let writer = Writer::for_test(sender, Limits::default());
    let stop = Arc::new(AtomicBool::new(false));
    let (finished, completion) = mpsc::channel();
    let poller = {
        let writer = writer.clone();
        let stop = stop.clone();
        thread::spawn(move || {
            poll_subscription(
                bootstrap.subscription,
                9,
                WireWorkspaceKey {
                    backend: "test".into(),
                    workspace: "test".into(),
                },
                stop,
                writer,
                Limits::default(),
                vec![WireSubscriptionResource::QueueRecoveries],
            );
            finished.send(()).expect("completion observer");
        })
    };

    let completed = completion.recv_timeout(Duration::from_secs(1)).is_ok();
    // Also clean up the old busy-loop implementation when this regression
    // fails, rather than abandoning a live worker thread in the test process.
    stop.store(true, Ordering::Release);
    poller.join().expect("poller");
    assert!(completed, "sticky overflow must end the obsolete poller");

    let frame = receiver.try_recv().expect("resync barrier");
    let (kind, bytes) = decoded(&frame);
    assert_eq!(kind, FrameKind::Resync);
    let barrier: WireResync = serde_json::from_slice(&bytes).expect("resync");
    assert_eq!(barrier.subscription, 9);
    assert_eq!(barrier.revision, 2);
    assert!(receiver.try_recv().is_err(), "exactly one barrier is sent");
    assert!(
        !writer.is_closed(),
        "the replacement uses this same connection"
    );
}
