use std::{
    sync::{Arc, atomic::AtomicUsize, mpsc},
    thread,
    time::Duration,
};

use octarium_protocol::{
    ChannelId, Epoch, FrameKind, HEADER_BYTES, HistoryData, Limits, OperationResult, Outcome,
    RequestId, deserialize, encode, encode_payload,
};
use octarium_transport::{Transport, TransportError};
use octarium_wire::lifecycle::{WireResync, WireSubscriptionEvent, WireSubscriptionEventBody};
use serde_json::Value;

use super::{
    super::writer::{TestPongQueue, WRITER_QUEUE, WRITER_QUEUE_BYTES, WriteClass, Writer},
    decoded,
};

struct GateTransport {
    seen: mpsc::Sender<Vec<u8>>,
    proceed: mpsc::Receiver<()>,
}

impl Transport for GateTransport {
    fn send(&mut self, frame: &[u8]) -> std::result::Result<(), TransportError> {
        self.seen
            .send(frame.to_vec())
            .map_err(|_| TransportError::Closed)?;
        self.proceed
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| TransportError::Timeout)?;
        Ok(())
    }
    fn receive(&mut self) -> std::result::Result<Vec<u8>, TransportError> {
        Err(TransportError::Closed)
    }
}

struct Lane {
    writer: Writer,
    seen: mpsc::Receiver<Vec<u8>>,
    proceed: mpsc::Sender<()>,
    done: mpsc::Receiver<()>,
    join: Option<thread::JoinHandle<()>>,
}

impl Lane {
    fn new() -> Self {
        let (seen_send, seen) = mpsc::channel();
        let (proceed, proceed_receive) = mpsc::channel();
        let lane = Box::new(GateTransport {
            seen: seen_send,
            proceed: proceed_receive,
        });
        let (done_send, done) = mpsc::channel();
        let (writer, join) = Writer::spawn_test_lane(lane, Limits::default(), done_send);
        Self {
            writer,
            seen,
            proceed,
            done,
            join: Some(join),
        }
    }

    fn next(&self) -> (FrameKind, Vec<u8>) {
        decoded(
            &self
                .seen
                .recv_timeout(Duration::from_secs(1))
                .expect("next physical frame"),
        )
    }
    fn release(&self) {
        self.proceed.send(()).unwrap();
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        self.writer.force_close();
        let _ = self.proceed.send(());
        // Wake even an old writer blocked in receiver.recv().
        self.writer.wake_test_sender();
        if let Some(join) = self.join.take() {
            let _ = self.done.recv_timeout(Duration::from_secs(3));
            join.join().unwrap();
        }
    }
}

fn frame(kind: FrameKind, tag: u8) -> Vec<u8> {
    encode_payload(kind, ChannelId::CONTROL, &[tag], &Limits::default()).unwrap()
}

#[test]
fn pongs_overtake_queued_business_but_do_not_reorder_or_starve_it() {
    let lane = Lane::new();
    assert!(
        lane.writer
            .enqueue_for_test(frame(FrameKind::Result, 0), Duration::ZERO)
    );
    assert_eq!(lane.next(), (FrameKind::Result, vec![0])); // in-flight, cannot preempt
    for tag in 1..=2 {
        assert!(
            lane.writer
                .enqueue_for_test(frame(FrameKind::Result, tag), Duration::ZERO)
        );
    }
    for tag in 10..=15 {
        assert!(lane.writer.enqueue_pong(frame(FrameKind::Pong, tag)));
    }
    lane.release();
    let mut observed = Vec::new();
    for _ in 0..8 {
        observed.push(lane.next());
        lane.release();
    }
    assert_eq!(
        observed[0],
        (FrameKind::Pong, vec![10]),
        "a queued response must not block Pong admission"
    );
    assert_eq!(
        observed[4],
        (FrameKind::Result, vec![1]),
        "four Pongs must yield a turn to business"
    );
    let business: Vec<_> = observed
        .iter()
        .filter(|(kind, _)| *kind == FrameKind::Result)
        .map(|(_, tag)| tag.clone())
        .collect();
    assert_eq!(business, vec![vec![1], vec![2]]);
    let pongs: Vec<_> = observed
        .iter()
        .filter(|(kind, _)| *kind == FrameKind::Pong)
        .map(|(_, tag)| tag.clone())
        .collect();
    assert_eq!(pongs, (10..=15).map(|tag| vec![tag]).collect::<Vec<_>>());
}

#[tokio::test]
async fn async_writer_services_both_reserves_when_the_normal_fifo_is_empty() {
    use std::os::unix::net::UnixStream;

    use octarium_transport::{DuplexTransport, UnixTransport};

    use crate::ipc::{control::writer::CloseReason, unix::UnixHalf};

    let (server, peer) = UnixStream::pair().unwrap();
    let server = UnixTransport::from_stream(server)
        .into_lane(Duration::from_secs(1))
        .unwrap();
    let peer = UnixTransport::from_stream(peer)
        .into_lane(Duration::from_secs(1))
        .unwrap();
    let mut peer = UnixHalf::new(peer.reader).unwrap();
    let (writer, driver) = Writer::start(
        UnixHalf::new(server.writer).unwrap(),
        server.cancel,
        Limits::default(),
    );
    // Current-thread runtime: prefill both reserves before the driver runs.
    for tag in 0..8 {
        assert!(writer.enqueue_pong(frame(FrameKind::Pong, tag)));
    }
    for tag in 10..16 {
        // These are valid small Result frames on the receipt reserve. The
        // test cares about scheduling, not receipt serialization.
        assert!(writer.queue_test_receipt(frame(FrameKind::Result, tag)));
    }
    for (kind, tag) in (0..4)
        .map(|n| (FrameKind::Pong, n))
        .chain((10..14).map(|n| (FrameKind::Result, n)))
        .chain((4..8).map(|n| (FrameKind::Pong, n)))
        .chain((14..16).map(|n| (FrameKind::Result, n)))
    {
        let data = tokio::time::timeout(Duration::from_secs(1), peer.receive())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(decoded(&data), (kind, vec![tag]));
    }
    // Idle writer exits even as producer handles are still alive.
    writer.close(CloseReason::EndOfStream);
    tokio::time::timeout(Duration::from_secs(1), driver)
        .await
        .unwrap()
        .unwrap();
}

#[test]
fn pong_reserve_is_bounded_by_slots_and_bytes_and_releases_both() {
    let queue = TestPongQueue::default();
    for tag in 0..8 {
        assert!(queue.push(frame(FrameKind::Pong, tag)).is_ok());
    }
    assert!(queue.push(frame(FrameKind::Pong, 8)).is_err());
    for tag in 0..8 {
        assert_eq!(decoded(&queue.pop().unwrap()), (FrameKind::Pong, vec![tag]));
    }
    assert!(queue.pop().is_none());
    let ceiling = Limits::CEILING.max_control_frame as usize + HEADER_BYTES;
    assert!(queue.push(vec![0; ceiling + 1]).is_err());
    assert!(queue.push(vec![0; ceiling]).is_ok());
    assert!(queue.push(vec![0]).is_err());
    assert_eq!(queue.pop().unwrap().len(), ceiling);
    assert!(queue.push(frame(FrameKind::Pong, 9)).is_ok());
}

#[test]
fn small_receipts_pass_queued_bulk_frames_and_yield_after_a_burst() {
    let lane = Lane::new();
    assert!(
        lane.writer
            .enqueue_for_test(frame(FrameKind::Chunk, 0), Duration::ZERO)
    );
    assert_eq!(lane.next(), (FrameKind::Chunk, vec![0]));
    for tag in 1..=2 {
        assert!(
            lane.writer
                .enqueue_for_test(frame(FrameKind::Chunk, tag), Duration::ZERO)
        );
    }
    for sequence in 10..=15 {
        lane.writer.send_receipt(OperationResult::new(
            RequestId::new("test", Epoch(1), sequence),
            Outcome::completed(Value::Null),
        ));
    }
    lane.release();

    for expected in [10, 11, 12, 13, 1, 14, 15, 2] {
        let (kind, payload) = lane.next();
        let actual = match kind {
            FrameKind::Chunk => u64::from(payload[0]),
            FrameKind::Result => {
                deserialize::<OperationResult>(&payload)
                    .unwrap()
                    .id
                    .sequence
            }
            other => panic!("unexpected frame {other:?}"),
        };
        assert_eq!(actual, expected);
        lane.release();
    }
}

#[test]
fn large_receipts_stay_on_the_bulk_fifo() {
    let lane = Lane::new();
    assert!(
        lane.writer
            .enqueue_for_test(frame(FrameKind::Chunk, 0), Duration::ZERO)
    );
    assert_eq!(lane.next(), (FrameKind::Chunk, vec![0]));
    assert!(
        lane.writer
            .enqueue_for_test(frame(FrameKind::Chunk, 1), Duration::ZERO)
    );
    lane.writer.send_receipt(OperationResult::new(
        RequestId::new("test", Epoch(1), 2),
        Outcome::completed(Value::String("x".repeat(32 * 1024))),
    ));
    lane.release();
    assert_eq!(lane.next(), (FrameKind::Chunk, vec![1]));
    lane.release();
    assert_eq!(lane.next().0, FrameKind::Result);
    lane.release();
}

#[test]
fn writer_failure_fences_queued_control_and_business_frames() {
    struct Failing(mpsc::Sender<()>);
    impl Transport for Failing {
        fn send(&mut self, _: &[u8]) -> std::result::Result<(), TransportError> {
            self.0.send(()).unwrap();
            Err(TransportError::Timeout)
        }
        fn receive(&mut self) -> std::result::Result<Vec<u8>, TransportError> {
            unreachable!()
        }
    }
    let (sender, receiver) = mpsc::sync_channel(2);
    let business = frame(FrameKind::Result, 1);
    let queued_bytes = Arc::new(AtomicUsize::new(business.len()));
    sender.send(business).unwrap();
    let (attempts, observed) = mpsc::channel();
    let closed = Writer::run_test_loop_with_pong(
        Box::new(Failing(attempts)),
        receiver,
        queued_bytes,
        frame(FrameKind::Pong, 2),
    );
    assert!(closed);
    assert_eq!(
        observed.try_iter().count(),
        1,
        "nothing may follow a partial write"
    );
    drop(sender);
}

#[test]
fn stalled_writer_backpressure_stays_on_its_own_lane() {
    let slow = Lane::new();
    let live = Lane::new();
    assert!(slow.writer.try_enqueue_guarded(frame(FrameKind::Event, 0)));
    assert_eq!(slow.next(), (FrameKind::Event, vec![0]));
    // Hold A in a physical send; neither it nor its bounded FIFO can drain.
    for _ in 0..WRITER_QUEUE {
        assert!(slow.writer.try_enqueue_guarded(frame(FrameKind::Event, 1)));
    }
    let unsent = frame(FrameKind::Event, 2);
    assert_eq!(
        slow.writer.try_enqueue_guarded_or_return(unsent.clone()),
        Err(unsent)
    );
    assert!(live.writer.try_enqueue_guarded(frame(FrameKind::Event, 3)));
    assert_eq!(live.next(), (FrameKind::Event, vec![3]));
    live.release();
    assert!(!slow.writer.is_closed());
    assert!(!live.writer.is_closed());
}

#[test]
fn closing_an_idle_lane_stops_the_writer_while_producers_still_exist() {
    let mut lane = Lane::new();
    lane.writer.force_close();
    lane.done
        .recv_timeout(Duration::from_secs(1))
        .expect("closed idle writer exits");
    lane.join.take().unwrap().join().unwrap();
}

#[test]
fn an_idle_writer_services_pong_without_waiting_for_a_business_frame() {
    let lane = Lane::new();
    // The bound is deliberately generous; it verifies an idle writer wakes,
    // not a real-time 5 ms latency guarantee under arbitrary system load.
    assert!(lane.writer.enqueue_pong(frame(FrameKind::Pong, 3)));
    assert_eq!(lane.next(), (FrameKind::Pong, vec![3]));
    lane.release();
}

#[test]
fn a_full_business_byte_budget_does_not_consume_the_pong_reserve() {
    let (sender, _receiver) = mpsc::sync_channel(1);
    let writer = Writer::for_test_with_queued_bytes(sender, Limits::default(), WRITER_QUEUE_BYTES);
    assert!(
        writer.enqueue_pong(frame(FrameKind::Pong, 7)),
        "Pong has an independent bounded reserve"
    );
    assert_eq!(writer.queued_bytes(), WRITER_QUEUE_BYTES);
    assert!(!writer.is_closed());
}

#[test]
fn zero_byte_event_timeout_builds_a_resync_instead_of_closing() {
    let limits = Limits::default();
    let (sender, _receiver) = mpsc::sync_channel(1);
    let writer = Writer::for_test(sender, limits);
    let event = WireSubscriptionEvent {
        subscription: 9,
        revision: 42,
        event: WireSubscriptionEventBody::QueueRecoveriesChanged,
    };
    let frame = encode(FrameKind::Event, ChannelId::CONTROL, &event, &limits).unwrap();
    let abort = writer.abort_frame_for_test(&frame).expect("resync frame");
    let (kind, payload) = decoded(&abort);
    assert_eq!(kind, FrameKind::Resync);
    let resync: WireResync = deserialize(&payload).unwrap();
    assert_eq!(resync.subscription, 9);
    assert_eq!(resync.revision, 42);
    assert!(!writer.is_closed());
}

#[test]
fn zero_byte_history_timeout_fails_only_that_request() {
    let limits = Limits::default();
    let (sender, _receiver) = mpsc::sync_channel(1);
    let writer = Writer::for_test(sender, limits);
    let id = RequestId::new("backend", Epoch(1), 7);
    writer.register_history_for_test(7, id.clone());
    let frame = HistoryData {
        sequence: 7,
        offset: 0,
        bytes: b"x",
    }
    .encode(ChannelId::CONTROL, &limits)
    .unwrap();
    let abort = writer.abort_frame_for_test(&frame).expect("result frame");
    let (kind, payload) = decoded(&abort);
    assert_eq!(kind, FrameKind::Result);
    let result: OperationResult = deserialize(&payload).unwrap();
    assert_eq!(result.id, id);
    assert!(matches!(result.outcome, Outcome::Failed { .. }));
    assert!(!writer.is_closed());
}

#[test]
fn zero_byte_event_timeout_recovers_and_queues_only_a_resync() {
    let limits = Limits::default();
    let (sender, _receiver) = mpsc::sync_channel(1);
    let writer = Writer::for_test(sender, limits);
    let event = WireSubscriptionEvent {
        subscription: 9,
        revision: 42,
        event: WireSubscriptionEventBody::QueueRecoveriesChanged,
    };
    let frame = encode(FrameKind::Event, ChannelId::CONTROL, &event, &limits).unwrap();
    let error = TransportError::WriteTimeout {
        written: 0,
        total: frame.len(),
    };
    assert!(writer.recover_write_timeout_for_test(WriteClass::Event, &frame, &error));
    assert!(!writer.is_closed());
    let abort = writer.pop_receipt_for_test().expect("queued resync");
    let (kind, payload) = decoded(&abort);
    assert_eq!(kind, FrameKind::Resync);
    let resync: WireResync = deserialize(&payload).unwrap();
    assert_eq!(resync.subscription, 9);
    assert_eq!(resync.revision, 42);
}

#[test]
fn partial_or_control_timeout_is_not_recoverable() {
    let limits = Limits::default();
    let (sender, _receiver) = mpsc::sync_channel(1);
    let writer = Writer::for_test(sender, limits);
    let event = WireSubscriptionEvent {
        subscription: 9,
        revision: 42,
        event: WireSubscriptionEventBody::QueueRecoveriesChanged,
    };
    let frame = encode(FrameKind::Event, ChannelId::CONTROL, &event, &limits).unwrap();
    let partial = TransportError::WriteTimeout {
        written: 1,
        total: frame.len(),
    };
    assert!(!writer.recover_write_timeout_for_test(WriteClass::Event, &frame, &partial));
    let zero = TransportError::WriteTimeout {
        written: 0,
        total: frame.len(),
    };
    assert!(!writer.recover_write_timeout_for_test(WriteClass::Control, &frame, &zero));
    assert!(writer.pop_receipt_for_test().is_none());
}
