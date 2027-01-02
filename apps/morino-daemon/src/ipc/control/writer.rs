//! One physical writer, with independent reserves for Pong and small receipts.
//!
//! Scheduling is at complete-frame boundaries. Subscription events, bootstrap
//! replies and all chunked transfers stay on the regular FIFO.
//!
//! Frames also carry a write class. Control keeps the physical lane's lifetime;
//! a zero-byte event timeout becomes a resync for that subscription, and a
//! zero-byte history/chunk timeout becomes an error result for that request.
//! A partially written frame still terminates the lane because the peer can no
//! longer decode a frame boundary.
//!
//! Business frames are serialized once, then either encoded as one control
//! frame or split into bounded chunks. Every terminal outcome is owned by the
//! first close reason recorded here.
use std::{
    collections::{HashMap, VecDeque},
    io::{BufWriter, Error, ErrorKind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::TrySendError,
    },
    thread,
    time::{Duration, Instant},
};

use morino_protocol::{
    ChannelId, ChunkTarget, CodecError, ErrorBody, FrameHeader, FrameKind, HEADER_BYTES,
    HistoryData, Limits, OperationResult, Outcome, RequestId, decode_chunk, decode_payload, encode,
    encode_payload, serialize, split_borrowed,
};
use morino_sync::PoisonExt;
#[cfg(test)]
use morino_transport::send_frame;
use morino_transport::{FRAME_WRITE_TIMEOUT, Transport, TransportError};
use morino_wire::{
    error::{WireBackendError, WireErrorCode},
    lifecycle::{WireResync, WireSubscriptionEvent},
};
use serde::Serialize;
use tokio::sync::{Notify, mpsc};

use crate::{
    ipc::{outcome, unix::UnixHalf},
    logging::Lane,
};

/// Frames queued for one client before a slow consumer is told to resync.
#[cfg(not(test))]
const WRITER_QUEUE: usize = 1024;
#[cfg(test)]
pub(super) const WRITER_QUEUE: usize = 1024;
/// Bytes queued for one client; sized to carry concurrent split-pane detail
/// baselines without false backpressure while bounding slow consumers.
#[cfg(not(test))]
const WRITER_QUEUE_BYTES: usize = 24 * 1024 * 1024;
#[cfg(test)]
pub(super) const WRITER_QUEUE_BYTES: usize = 24 * 1024 * 1024;
/// How long a terminal result may wait for room in the writer queue before the
/// daemon closes the lane instead of pinning an executor thread indefinitely.
pub(crate) const RESULT_DELIVERY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone)]
enum FrameSender {
    Async(mpsc::Sender<Vec<u8>>),
    #[cfg(test)]
    Test(std::sync::mpsc::SyncSender<Vec<u8>>),
}

impl FrameSender {
    fn try_send(&self, frame: Vec<u8>) -> Result<(), TrySendError<Vec<u8>>> {
        match self {
            Self::Async(sender) => sender.try_send(frame).map_err(|error| match error {
                mpsc::error::TrySendError::Full(frame) => TrySendError::Full(frame),
                mpsc::error::TrySendError::Closed(frame) => TrySendError::Disconnected(frame),
            }),
            #[cfg(test)]
            Self::Test(sender) => sender.try_send(frame),
        }
    }
}
#[derive(Clone)]
pub(crate) struct Writer {
    sender: FrameSender,
    wait_for_space: bool,
    priority: Arc<PriorityFrames>,
    ready: Arc<Notify>,
    pong_space: Arc<Notify>,
    terminated: Arc<Notify>,
    channel: ChannelId,
    limits: Limits,
    closed: Arc<AtomicBool>,
    shutdown: Arc<Mutex<Option<Box<dyn Transport>>>>,
    queued_bytes: Arc<AtomicUsize>,
    high_watermark_bytes: Arc<AtomicUsize>,
    next_transfer: Arc<AtomicU64>,
    presence: crate::ipc::streams::presence::OriginPresenceHandle,
    /// History pages currently streaming, keyed by request sequence. A write
    /// timeout has only the frame bytes, so this map supplies the request id
    /// needed to fail that page without closing the connection.
    history_targets: Arc<Mutex<HashMap<u64, RequestId>>>,
}

/// Keep the serialized object when it needs chunking instead of serializing
/// the same full snapshot again after discovering the frame limit.
pub(crate) enum PreparedPayload {
    Frame(Vec<u8>),
    Chunked(Vec<u8>),
}

#[derive(Debug)]
enum ChunkSendError {
    Oversized,
    Delivery,
}

/// Serialize large bootstrap replies without first cloning them into a JSON
/// value. These private types preserve the public OperationResult wire shape.
#[derive(Serialize)]
struct CompletedResult<T> {
    id: RequestId,
    outcome: CompletedOutcome<T>,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum CompletedOutcome<T> {
    Completed { body: T },
}

struct HistoryStream<'a> {
    writer: &'a Writer,
    sequence: u64,
    offset: u64,
    capacity: usize,
}

impl HistoryStream<'_> {
    fn send(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        if self.offset.saturating_add(bytes.len() as u64) > morino_protocol::MAX_HISTORY_PAGE_BYTES
        {
            return Err(Error::new(
                ErrorKind::FileTooLarge,
                "history page exceeded wire byte limit",
            ));
        }
        let frame = HistoryData {
            sequence: self.sequence,
            offset: self.offset,
            bytes,
        }
        .encode(self.writer.channel, &self.writer.limits)
        .map_err(Error::other)?;
        if !self.writer.enqueue(frame, RESULT_DELIVERY_TIMEOUT) {
            self.writer.close(CloseReason::PeerStoppedReading);
            return Err(ErrorKind::BrokenPipe.into());
        }
        self.offset += bytes.len() as u64;
        Ok(())
    }
}

impl std::io::Write for HistoryStream<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let n = bytes.len().min(self.capacity);
        if n > 0 {
            self.send(&bytes[..n])?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CloseReason {
    PeerStoppedReading,
    SerializeResult,
    EncodeResult,
    WriterGone,
    EndOfStream,
    DaemonShutdown,
    SubscriptionLoss,
    #[cfg(test)]
    ResyncBarrier,
    ReadTransport,
    WriteTransport,
    Protocol,
}

impl CloseReason {
    const fn label(self) -> &'static str {
        match self {
            Self::PeerStoppedReading => "peer_stopped_reading",
            Self::SerializeResult => "serialize_result",
            Self::EncodeResult => "encode_result",
            Self::WriterGone => "writer_gone",
            Self::EndOfStream => "end_of_stream",
            Self::DaemonShutdown => "daemon_shutdown",
            Self::SubscriptionLoss => "subscription_loss",
            #[cfg(test)]
            Self::ResyncBarrier => "resync_barrier",
            Self::ReadTransport => "read_transport",
            Self::WriteTransport => "write_transport",
            Self::Protocol => "protocol",
        }
    }
}
/// Frame classes share one physical socket but have independent write
/// deadlines and failure domains. A zero-byte event or bulk timeout fails only
/// that subscription/transfer; only control (or a partially written frame)
/// terminates the lane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WriteClass {
    Control,
    Event,
    Bulk,
}

impl WriteClass {
    const fn timeout(self) -> Duration {
        match self {
            Self::Control => FRAME_WRITE_TIMEOUT,
            Self::Event => Duration::from_secs(2),
            Self::Bulk => Duration::from_secs(5),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct WriteProgress {
    frame_kind: &'static str,
    queued_bytes: u64,
    wait: Duration,
}

fn frame_class(frame: &[u8]) -> WriteClass {
    match FrameHeader::decode(frame).map(|header| header.kind) {
        Ok(FrameKind::Event) => WriteClass::Event,
        Ok(FrameKind::HistoryData | FrameKind::Chunk) => WriteClass::Bulk,
        _ => WriteClass::Control,
    }
}

fn frame_kind_label(frame: &[u8]) -> &'static str {
    match FrameHeader::decode(frame).map(|header| header.kind) {
        Ok(FrameKind::Result) => "result",
        Ok(FrameKind::Event) => "event",
        Ok(FrameKind::Resync) => "resync",
        Ok(FrameKind::Pong) => "pong",
        Ok(FrameKind::Chunk) => "chunk",
        Ok(FrameKind::HistoryData) => "history_data",
        _ => "other",
    }
}

impl Writer {
    /// One FIFO and two priority reserves, drained by a single socket task.
    #[cfg(test)]
    pub(super) fn start(
        lane: UnixHalf,
        shutdown_lane: Box<dyn Transport>,
        limits: Limits,
    ) -> (Self, tokio::task::JoinHandle<()>) {
        Self::start_with_presence(
            lane,
            shutdown_lane,
            limits,
            crate::ipc::streams::presence::OriginPresenceHandle::new_active(),
        )
    }

    pub(super) fn start_with_presence(
        lane: UnixHalf,
        shutdown_lane: Box<dyn Transport>,
        limits: Limits,
        presence: crate::ipc::streams::presence::OriginPresenceHandle,
    ) -> (Self, tokio::task::JoinHandle<()>) {
        let (sender, receiver) = mpsc::channel(WRITER_QUEUE);
        let writer = Self {
            sender: FrameSender::Async(sender),
            wait_for_space: true,
            priority: Arc::default(),
            ready: Arc::default(),
            pong_space: Arc::default(),
            terminated: Arc::default(),
            channel: ChannelId::CONTROL,
            limits,
            closed: Arc::default(),
            shutdown: Arc::new(Mutex::new(Some(shutdown_lane))),
            queued_bytes: Arc::default(),
            high_watermark_bytes: Arc::default(),
            next_transfer: Arc::new(AtomicU64::new(1)),
            presence,
            history_targets: Arc::default(),
        };
        let driver = writer.clone();
        (writer, tokio::spawn(driver.run(lane, receiver)))
    }

    pub(crate) async fn terminated(&self) {
        let notified = self.terminated.notified();
        if !self.is_closed() {
            notified.await;
        }
    }

    async fn run(self, mut lane: UnixHalf, mut inbox: mpsc::Receiver<Vec<u8>>) {
        let (mut pongs, mut receipts) = (0, 0);
        while !self.is_closed() {
            let pop_pong = || {
                let frame = self.priority.pongs.pop()?;
                self.pong_space.notify_one();
                Some(frame)
            };
            let frame = if pongs < PONG_BURST
                && let Some(frame) = pop_pong()
            {
                pongs += 1;
                frame
            } else if receipts < RECEIPT_BURST
                && let Some(frame) = self.priority.receipts.pop()
            {
                receipts += 1;
                frame
            } else if let Ok(frame) = inbox.try_recv() {
                self.queued_bytes.fetch_sub(frame.len(), Ordering::AcqRel);
                (pongs, receipts) = (0, 0);
                frame
            } else {
                // An empty FIFO resets the burst counters, including when
                // both reserves are busy. Each reserve must get another turn.
                (pongs, receipts) = (0, 0);
                if let Some(frame) = pop_pong() {
                    pongs = 1;
                    frame
                } else if let Some(frame) = self.priority.receipts.pop() {
                    receipts = 1;
                    frame
                } else {
                    tokio::select! {
                        () = self.terminated() => return,
                        () = self.ready.notified() => continue,
                    }
                }
            };
            let class = frame_class(&frame);
            let write_timeout = match class {
                WriteClass::Event => self.presence.event_write_timeout(),
                other => other.timeout(),
            };
            let started = Instant::now();
            tokio::select! {
                biased;
                () = self.terminated() => return,
                result = lane.send(&frame, write_timeout) => {
                    if result.is_ok()
                        && class == WriteClass::Bulk
                        && let Ok((header, payload)) = decode_payload(&frame, &self.limits)
                        && header.kind == FrameKind::HistoryData
                        && let Some(fragment) = HistoryData::decode(payload)
                        && fragment.bytes.is_empty()
                    {
                        // The empty fragment is the page's terminal marker.
                        self.history_targets
                            .lock_or_recover()
                            .remove(&fragment.sequence);
                    }
                    if let Err(error) = result {
                        let progress = WriteProgress {
                            frame_kind: frame_kind_label(&frame),
                            queued_bytes: self.queued_bytes.load(Ordering::Acquire) as u64,
                            wait: started.elapsed(),
                        };
                        // Zero bytes written means no partial frame reached the
                        // peer. Fail only this event/transfer and keep the lane
                        // for control traffic. A partial frame always closes.
                        if self.recover_write_timeout(class, &frame, &error) {
                            continue;
                        }
                        self.close_with_progress(
                            CloseReason::WriteTransport,
                            Some(&error),
                            progress,
                        );
                        return;
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(sender: std::sync::mpsc::SyncSender<Vec<u8>>, limits: Limits) -> Self {
        Self::for_test_with_queued_bytes(sender, limits, 0)
    }

    #[cfg(test)]
    pub(crate) fn for_test_with_queued_bytes(
        sender: std::sync::mpsc::SyncSender<Vec<u8>>,
        limits: Limits,
        queued_bytes: usize,
    ) -> Self {
        Self {
            sender: FrameSender::Test(sender),
            wait_for_space: true,
            priority: Arc::default(),
            ready: Arc::default(),
            pong_space: Arc::default(),
            terminated: Arc::default(),
            channel: ChannelId::CONTROL,
            limits,
            closed: Arc::new(AtomicBool::new(false)),
            shutdown: Arc::new(Mutex::new(None)),
            queued_bytes: Arc::new(AtomicUsize::new(queued_bytes)),
            high_watermark_bytes: Arc::new(AtomicUsize::new(queued_bytes)),
            next_transfer: Arc::new(AtomicU64::new(1)),
            presence: crate::ipc::streams::presence::OriginPresenceHandle::new_active(),
            history_targets: Arc::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn spawn_test_lane(
        lane: Box<dyn Transport>,
        limits: Limits,
        on_exit: std::sync::mpsc::Sender<()>,
    ) -> (Self, thread::JoinHandle<()>) {
        let (sender, receiver) = std::sync::mpsc::sync_channel(WRITER_QUEUE);
        let writer = Self::for_test(sender, limits);
        let join = writer.spawn_test_loop(lane, receiver, on_exit);
        (writer, join)
    }

    #[cfg(test)]
    pub(super) fn spawn_test_loop(
        &self,
        lane: Box<dyn Transport>,
        receiver: std::sync::mpsc::Receiver<Vec<u8>>,
        on_exit: std::sync::mpsc::Sender<()>,
    ) -> thread::JoinHandle<()> {
        let closed = self.closed.clone();
        let shutdown = self.shutdown.clone();
        let bytes = self.queued_bytes.clone();
        let priority = self.priority.clone();
        thread::spawn(move || {
            writer_loop(lane, receiver, closed, shutdown, bytes, priority);
            let _ = on_exit.send(());
        })
    }

    #[cfg(test)]
    pub(super) fn channel(&self) -> ChannelId {
        self.channel
    }

    #[cfg(test)]
    pub(super) fn limits(&self) -> Limits {
        self.limits
    }

    #[cfg(test)]
    pub(super) fn next_transfer(&self) -> u64 {
        self.next_transfer.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(super) fn try_send_raw(&self, frame: Vec<u8>) -> Result<(), TrySendError<Vec<u8>>> {
        self.sender.try_send(frame)
    }

    #[cfg(test)]
    pub(super) fn wake_test_sender(&self) {
        let _ = self.sender.try_send(Vec::new());
    }

    #[cfg(test)]
    pub(super) fn run_test_loop_with_pong(
        lane: Box<dyn Transport>,
        receiver: std::sync::mpsc::Receiver<Vec<u8>>,
        queued_bytes: Arc<AtomicUsize>,
        pong: Vec<u8>,
    ) -> bool {
        let priority = Arc::new(PriorityFrames::default());
        assert!(priority.pongs.push(pong).is_ok());
        let closed = Arc::new(AtomicBool::new(false));
        writer_loop(
            lane,
            receiver,
            closed.clone(),
            Arc::new(Mutex::new(None)),
            queued_bytes,
            priority,
        );
        closed.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn queued_bytes(&self) -> usize {
        self.queued_bytes.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn queued_bytes_handle(&self) -> Arc<AtomicUsize> {
        self.queued_bytes.clone()
    }

    #[cfg(test)]
    pub(super) fn force_close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    pub(crate) fn send_result(&self, result: OperationResult) {
        self.deliver_result(result);
    }

    /// Whether the original result was queued, rather than an Oversized
    /// replacement. Subscription ownership is committed only after this succeeds.
    pub(crate) fn deliver_result(&self, result: OperationResult) -> bool {
        let id = result.id.clone();
        self.deliver_prepared_result(id, self.prepare_payload(FrameKind::Result, result))
    }

    /// Deliver a non-replayable result on the ordinary result lane. Expose
    /// encoding/size refusals to the caller so it can retain the exact error.
    pub(super) fn deliver_history_result<T: Serialize>(
        &self,
        id: RequestId,
        body: T,
    ) -> Result<bool, WireBackendError> {
        let result = CompletedResult {
            id: id.clone(),
            outcome: CompletedOutcome::Completed { body },
        };
        let prepared = self
            .prepare_payload(FrameKind::Result, result)
            .map_err(|error| {
                WireBackendError::new(
                    WireErrorCode::Rejected,
                    format!("history result encoding failed: {error}"),
                )
            })?;
        if let PreparedPayload::Chunked(bytes) = &prepared
            && bytes.len() as u64 > u64::from(self.limits.max_chunked_bytes)
        {
            return Err(WireBackendError::new(
                WireErrorCode::Oversized,
                format!(
                    "result of {} bytes exceeds the {} byte chunk limit",
                    bytes.len(),
                    self.limits.max_chunked_bytes
                ),
            ));
        }
        Ok(self.deliver_prepared_result(id, Ok(prepared)))
    }

    pub(super) fn send_history_page(&self, id: &RequestId, page: &(impl Serialize + ?Sized)) {
        use std::io::Write as _;

        let started = Instant::now();
        let capacity = HistoryData::fragment_capacity(&self.limits, self.channel);
        if capacity == 0 {
            self.close(CloseReason::EncodeResult);
            crate::logging::history_delivery(id.sequence, false, 0, started.elapsed());
            return;
        }
        // The writer sees only frame bytes on timeout. Keep the request
        // identity beside the stream so a zero-byte bulk timeout can fail this
        // page instead of the whole business lane.
        self.history_targets
            .lock_or_recover()
            .insert(id.sequence, id.clone());
        let mut stream = BufWriter::with_capacity(
            capacity,
            HistoryStream {
                writer: self,
                sequence: id.sequence,
                offset: 0,
                capacity,
            },
        );
        let sent = serde_json::to_writer(&mut stream, page).is_ok()
            && stream.flush().is_ok()
            && stream.get_mut().send(&[]).is_ok();
        // Do not retry a buffered fragment on drop after a partial transfer.
        let (stream, _) = stream.into_parts();
        if !sent {
            // No terminal fragment can retire this page. Drop the transfer
            // identity with the failed lane.
            self.history_targets.lock_or_recover().remove(&id.sequence);
            // A prefix could already be on the wire. Invalidate partial reads.
            self.close(CloseReason::SerializeResult);
        }
        crate::logging::history_delivery(id.sequence, sent, stream.offset, started.elapsed());
    }

    pub(super) fn send_receipt(&self, result: OperationResult) {
        let id = result.id.clone();
        let prepared = match self.prepare_payload(FrameKind::Result, result) {
            Ok(PreparedPayload::Frame(frame)) if !self.is_closed() => {
                match self.priority.receipts.push(frame) {
                    Ok(()) => {
                        self.ready.notify_one();
                        return;
                    }
                    Err(frame) => Ok(PreparedPayload::Frame(frame)),
                }
            }
            prepared => prepared,
        };
        self.deliver_prepared_result(id, prepared);
    }

    /// Encode a bounded completion before entering authority locks. Guarded
    /// metadata replies must never queue a partial result or wait under a lock.
    pub(crate) fn prepare_metadata_result(
        &self,
        id: RequestId,
        body: bool,
    ) -> Result<Vec<u8>, WireBackendError> {
        match self.prepare_payload(
            FrameKind::Result,
            CompletedResult {
                id,
                outcome: CompletedOutcome::Completed { body },
            },
        ) {
            Ok(PreparedPayload::Frame(frame)) => Ok(frame),
            _ => Err(WireBackendError::new(
                WireErrorCode::Oversized,
                "metadata result does not fit a frame",
            )),
        }
    }

    pub(crate) fn deliver_completed<T: Serialize>(&self, id: RequestId, body: T) -> bool {
        let result = CompletedResult {
            id: id.clone(),
            outcome: CompletedOutcome::Completed { body },
        };
        match self.prepare_payload(FrameKind::Result, result) {
            Err(CodecError::Encode(error)) => {
                self.send_result(OperationResult::new(
                    id,
                    Outcome::failed(ErrorBody::new(
                        "encode_failed",
                        format!("the daemon could not encode its answer: {error}"),
                    )),
                ));
                // Delivering a replacement failure does not commit ownership of
                // the subscription whose snapshot could not be serialized.
                false
            }
            prepared => self.deliver_prepared_result(id, prepared),
        }
    }

    fn deliver_prepared_result(
        &self,
        id: RequestId,
        prepared: std::result::Result<PreparedPayload, CodecError>,
    ) -> bool {
        match prepared {
            Ok(PreparedPayload::Frame(frame)) => {
                let sent = self.enqueue(frame, RESULT_DELIVERY_TIMEOUT);
                if !sent {
                    self.close(CloseReason::PeerStoppedReading);
                }
                sent
            }
            Ok(PreparedPayload::Chunked(bytes)) => {
                match self.send_chunked(ChunkTarget::Result(id.clone()), &bytes) {
                    Ok(()) => true,
                    Err(ChunkSendError::Oversized) => {
                        self.send_failed(
                            id,
                            WireBackendError::new(
                                WireErrorCode::Oversized,
                                format!(
                                    "result of {} bytes exceeds the {} byte chunk limit",
                                    bytes.len(),
                                    self.limits.max_chunked_bytes
                                ),
                            ),
                        );
                        false
                    }
                    // Delivery may have sent an arbitrary prefix. Closing
                    // discards the peer's partial assembly and preserves Unknown.
                    Err(ChunkSendError::Delivery) => false,
                }
            }
            Err(error) => {
                eprintln!("encoding result for {}: {error}", id.sequence);
                self.close(if matches!(error, CodecError::Encode(_)) {
                    CloseReason::SerializeResult
                } else {
                    CloseReason::EncodeResult
                });
                false
            }
        }
    }

    /// Serialize once and release the owned wire snapshot before allocating a
    /// complete frame or waiting for any chunk to enter the writer queue.
    pub(crate) fn prepare_payload<T: Serialize>(
        &self,
        kind: FrameKind,
        payload: T,
    ) -> std::result::Result<PreparedPayload, CodecError> {
        let serialized = serialize(&payload);
        drop(payload);
        let bytes = serialized?;
        match encode_payload(kind, self.channel, &bytes, &self.limits) {
            Ok(frame) => Ok(PreparedPayload::Frame(frame)),
            Err(CodecError::FrameTooLarge { .. }) => {
                // A large snapshot can sit just over a Vec growth boundary.
                // Do not retain up to twice its JSON length for every chunk
                // and every queue wait throughout the transfer.
                Ok(PreparedPayload::Chunked(
                    bytes.into_boxed_slice().into_vec(),
                ))
            }
            Err(error) => Err(error),
        }
    }

    pub(super) async fn enqueue_pong_async(&self, mut frame: Vec<u8>) -> bool {
        tokio::select! {
            biased;
            () = self.terminated() => false,
            result = tokio::time::timeout(Duration::from_millis(20), async {
                loop {
                    frame = match self.priority.pongs.push(frame) {
                        Ok(()) => {
                            self.ready.notify_one();
                            return;
                        }
                        Err(frame) => frame,
                    };
                    self.pong_space.notified().await;
                }
            }) => result.is_ok(),
        }
    }

    #[cfg(test)]
    pub(super) fn enqueue_pong(&self, frame: Vec<u8>) -> bool {
        !self.is_closed() && self.priority.pongs.push(frame).is_ok()
    }

    #[cfg(test)]
    pub(super) fn queue_test_receipt(&self, frame: Vec<u8>) -> bool {
        self.priority.receipts.push(frame).is_ok()
    }

    /// A single nonblocking enqueue under source guards. The caller handles
    /// delivery failure after dropping those guards; no transport teardown here.
    pub(crate) fn try_enqueue_guarded(&self, frame: Vec<u8>) -> bool {
        self.try_enqueue_guarded_or_return(frame).is_ok()
    }

    /// Return an unsent frame so callers can retry off-lock and recheck custody.
    pub(crate) fn try_enqueue_guarded_or_return(&self, frame: Vec<u8>) -> Result<(), Vec<u8>> {
        if self.is_closed() {
            return Err(frame);
        }
        let length = frame.len();
        let reserved = self.queued_bytes.fetch_add(length, Ordering::AcqRel) + length;
        let prev_hwm = self
            .high_watermark_bytes
            .fetch_max(reserved, Ordering::AcqRel);
        if reserved > prev_hwm && reserved >= 256 * 1024 {
            morino_telemetry::sync::record_backlog_sampled(
                morino_telemetry::sync::process_sync_counters(),
                crate::logging::logger(),
                "daemon_writer",
                "global",
                0,
                reserved as u64,
                reserved as u64,
            );
        }
        let result = if reserved <= WRITER_QUEUE_BYTES {
            self.sender.try_send(frame).map_err(|error| match error {
                TrySendError::Full(frame) | TrySendError::Disconnected(frame) => frame,
            })
        } else {
            morino_telemetry::sync::record_stall_detected(
                morino_telemetry::sync::process_sync_counters(),
                crate::logging::logger(),
                "writer_backpressure",
                "control_congested",
                0,
                0,
            );
            Err(frame)
        };
        if result.is_err() {
            self.queued_bytes.fetch_sub(length, Ordering::AcqRel);
        } else {
            self.ready.notify_one();
        }
        result
    }

    /// Encode and queue one frame, waiting for a bounded writer-queue slot.
    #[cfg(test)]
    pub(super) fn enqueue_for_test(&self, frame: Vec<u8>, timeout: Duration) -> bool {
        self.enqueue(frame, timeout)
    }

    /// Inline routing shares a small pool across all lanes. Mandatory inline
    /// replies fail the congested lane instead of parking a routing worker.
    /// Background jobs and stream bootstrap retain their delivery deadlines.
    pub(super) fn without_wait(&self) -> Self {
        Self {
            wait_for_space: false,
            ..self.clone()
        }
    }

    fn enqueue(&self, frame: Vec<u8>, timeout: Duration) -> bool {
        if !self.wait_for_space {
            return self.try_enqueue_guarded(frame);
        }
        let deadline = Instant::now() + timeout;
        let mut pending = frame;
        loop {
            if self.closed.load(Ordering::Acquire) {
                return false;
            }
            let length = pending.len();
            let reserved = self.queued_bytes.fetch_add(length, Ordering::AcqRel) + length;
            if reserved > WRITER_QUEUE_BYTES {
                self.queued_bytes.fetch_sub(length, Ordering::AcqRel);
                if Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(2));
                    continue;
                }
                return false;
            }
            match self.sender.try_send(pending) {
                Ok(()) => {
                    self.ready.notify_one();
                    return true;
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.queued_bytes.fetch_sub(length, Ordering::AcqRel);
                    self.close(CloseReason::WriterGone);
                    return false;
                }
                Err(TrySendError::Full(returned)) => {
                    self.queued_bytes.fetch_sub(length, Ordering::AcqRel);
                    if Instant::now() >= deadline {
                        return false;
                    }
                    pending = returned;
                    thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }

    /// Distinguish a preflight object refusal from delivery failure. Once a
    /// transfer may have started, never reuse the lane with a partial assembly.
    fn send_chunked(
        &self,
        target: ChunkTarget,
        bytes: &[u8],
    ) -> std::result::Result<(), ChunkSendError> {
        if bytes.len() as u64 > u64::from(self.limits.max_chunked_bytes) {
            return Err(ChunkSendError::Oversized);
        }
        let transfer = self.next_transfer.fetch_add(1, Ordering::Relaxed);
        let frames = match split_borrowed(&target, transfer, bytes) {
            Ok(frames) => frames,
            Err(error) => {
                eprintln!("cannot chunk a daemon payload: {error}");
                self.close(CloseReason::EncodeResult);
                return Err(ChunkSendError::Delivery);
            }
        };
        for chunk in frames {
            let frame = match morino_protocol::encode_chunk(&chunk, &self.limits) {
                Ok(frame) => frame,
                Err(error) => {
                    eprintln!("encoding a daemon chunk: {error}");
                    self.close(CloseReason::EncodeResult);
                    return Err(ChunkSendError::Delivery);
                }
            };
            if !self.enqueue(frame, RESULT_DELIVERY_TIMEOUT) {
                self.close(CloseReason::PeerStoppedReading);
                return Err(ChunkSendError::Delivery);
            }
        }
        Ok(())
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub(crate) fn send_failed(&self, id: RequestId, error: WireBackendError) {
        self.send_result(OperationResult::new(id, outcome::failed(error)));
    }

    #[cfg(test)]
    pub(crate) fn try_frame<T: Serialize>(&self, kind: FrameKind, payload: &T) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        match encode(kind, self.channel, payload, &self.limits) {
            Ok(frame) => self.enqueue(frame, Duration::ZERO),
            Err(error) => {
                eprintln!("encoding a daemon frame: {error}");
                false
            }
        }
    }

    pub(crate) fn event_fragments<'a>(
        &'a self,
        target: &'a ChunkTarget,
        bytes: &'a [u8],
    ) -> Result<impl Iterator<Item = Result<Vec<u8>, WireBackendError>> + 'a, WireBackendError>
    {
        fn oversized() -> WireBackendError {
            WireBackendError::new(
                WireErrorCode::Oversized,
                "subscription event exceeds negotiated limits",
            )
        }
        if bytes.len() as u64 > u64::from(self.limits.max_chunked_bytes) {
            return Err(oversized());
        }
        let transfer = self.next_transfer.fetch_add(1, Ordering::Relaxed);
        Ok(split_borrowed(target, transfer, bytes)
            .map_err(|_| oversized())?
            .map(|chunk| {
                morino_protocol::encode_chunk(&chunk, &self.limits).map_err(|_| oversized())
            }))
    }

    /// Send one incremental event, fragmenting it when it exceeds the frame
    /// limit. A false result means the event was not queued and the caller must
    /// publish a resync barrier instead of silently losing it.
    #[cfg(test)]
    pub(crate) fn send_event(&self, event: WireSubscriptionEvent) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        let subscription = event.subscription;
        match self.prepare_payload(FrameKind::Event, event) {
            Ok(PreparedPayload::Frame(frame)) => self.enqueue(frame, Duration::from_millis(20)),
            Ok(PreparedPayload::Chunked(bytes)) => self
                .send_chunked(ChunkTarget::Event(subscription), &bytes)
                .is_ok(),
            Err(error) => {
                eprintln!("encoding a daemon event: {error}");
                false
            }
        }
    }

    /// Close both directions. A result that could not be delivered leaves the
    /// operation's outcome unknown to the peer; the client discovers that from
    /// the closed lane and must reconcile instead of receiving a made-up result.
    pub(crate) fn close(&self, reason: CloseReason) {
        self.close_with(reason, None);
    }

    /// Close on behalf of a caller that holds the transport error which caused
    /// the transition, so the durable log keeps the original cause.
    pub(crate) fn close_with(&self, reason: CloseReason, error: Option<&TransportError>) -> bool {
        self.close_with_progress(reason, error, WriteProgress::default())
    }

    fn close_with_progress(
        &self,
        reason: CloseReason,
        error: Option<&TransportError>,
        progress: WriteProgress,
    ) -> bool {
        let first = close_lane(&self.closed, &self.shutdown, reason, error, progress);
        if first {
            self.terminated.notify_waiters();
        }
        first
    }

    /// On a zero-byte event/bulk timeout, queue only the targeted failure and
    /// keep the physical lane open. Control frames and partial writes still
    /// terminate the lane at the caller.
    fn recover_write_timeout(
        &self,
        class: WriteClass,
        frame: &[u8],
        error: &TransportError,
    ) -> bool {
        if !matches!(error, TransportError::WriteTimeout { written: 0, .. })
            || class == WriteClass::Control
        {
            return false;
        }
        let Some(abort) = self.abort_frame(frame) else {
            return false;
        };
        if self.priority.receipts.push(abort).is_err() {
            return false;
        }
        self.ready.notify_one();
        true
    }

    /// Build the targeted failure for a zero-byte event/bulk timeout. Events
    /// become a resync barrier; history and chunked results become an error
    /// result for exactly that request.
    fn abort_frame(&self, frame: &[u8]) -> Option<Vec<u8>> {
        let (header, payload) = decode_payload(frame, &self.limits).ok()?;
        match header.kind {
            FrameKind::Event => {
                let event: WireSubscriptionEvent = serde_json::from_slice(payload).ok()?;
                self.abort_event(event.subscription, event.revision)
            }
            FrameKind::Chunk => {
                let chunk = decode_chunk(payload, &self.limits).ok()?;
                match chunk.target {
                    ChunkTarget::Event(subscription) => self.abort_event(subscription, 0),
                    ChunkTarget::Result(id) => self.abort_result(id),
                    ChunkTarget::Request(_) => None,
                }
            }
            FrameKind::HistoryData => {
                let fragment = HistoryData::decode(payload)?;
                let id = self
                    .history_targets
                    .lock_or_recover()
                    .get(&fragment.sequence)
                    .cloned()?;
                let result = self.abort_result(id);
                if fragment.bytes.is_empty() {
                    // The terminal fragment cannot be followed by more frames
                    // for this page, so retire its transfer identity here.
                    self.history_targets
                        .lock_or_recover()
                        .remove(&fragment.sequence);
                }
                result
            }
            _ => None,
        }
    }

    fn abort_event(&self, subscription: u64, revision: u64) -> Option<Vec<u8>> {
        let resync = WireResync {
            subscription,
            revision,
            reason: "write backpressure; resnapshot this subscription".to_owned(),
        };
        encode(FrameKind::Resync, ChannelId::CONTROL, &resync, &self.limits).ok()
    }

    fn abort_result(&self, id: RequestId) -> Option<Vec<u8>> {
        let result = OperationResult::new(
            id,
            outcome::failed(WireBackendError::new(
                WireErrorCode::Backpressure,
                "transfer aborted after a write timeout",
            )),
        );
        encode(FrameKind::Result, self.channel, &result, &self.limits).ok()
    }

    #[cfg(test)]
    pub(super) fn abort_frame_for_test(&self, frame: &[u8]) -> Option<Vec<u8>> {
        self.abort_frame(frame)
    }

    #[cfg(test)]
    pub(super) fn recover_write_timeout_for_test(
        &self,
        class: WriteClass,
        frame: &[u8],
        error: &TransportError,
    ) -> bool {
        self.recover_write_timeout(class, frame, error)
    }

    #[cfg(test)]
    pub(super) fn pop_receipt_for_test(&self) -> Option<Vec<u8>> {
        self.priority.receipts.pop()
    }

    #[cfg(test)]
    pub(super) fn register_history_for_test(&self, sequence: u64, id: RequestId) {
        self.history_targets.lock_or_recover().insert(sequence, id);
    }
}

const PONG_SLOTS: usize = 8;
// Accept even a negotiated ceiling-size opaque legacy probe. Normal client
// probes are 16 B; malformed/flooding peers cannot grow this queue unboundedly.
const PONG_BYTES: usize = Limits::CEILING.max_control_frame as usize + HEADER_BYTES;
const PONG_BURST: usize = 4;
const RECEIPT_SLOTS: usize = 16;
const RECEIPT_BYTES: usize = 256 * 1024;
const RECEIPT_FRAME_BYTES: usize = 16 * 1024;
const RECEIPT_BURST: usize = 4;
#[cfg(test)]
const WRITER_POLL: Duration = Duration::from_millis(5);

#[derive(Default)]
struct QueuedFrames {
    frames: VecDeque<Vec<u8>>,
    bytes: usize,
}

#[derive(Default)]
struct FrameReserve<const SLOTS: usize, const BYTES: usize, const MAX_FRAME: usize>(
    Mutex<QueuedFrames>,
);

#[cfg(test)]
#[derive(Default)]
pub(super) struct TestPongQueue(PongQueue);

#[cfg(test)]
impl TestPongQueue {
    pub(super) fn push(&self, frame: Vec<u8>) -> std::result::Result<(), Vec<u8>> {
        self.0.push(frame)
    }

    pub(super) fn pop(&self) -> Option<Vec<u8>> {
        self.0.pop()
    }
}

type PongQueue = FrameReserve<PONG_SLOTS, PONG_BYTES, PONG_BYTES>;
type ReceiptQueue = FrameReserve<RECEIPT_SLOTS, RECEIPT_BYTES, RECEIPT_FRAME_BYTES>;

#[derive(Default)]
struct PriorityFrames {
    pongs: PongQueue,
    receipts: ReceiptQueue,
}

impl<const SLOTS: usize, const BYTES: usize, const MAX_FRAME: usize>
    FrameReserve<SLOTS, BYTES, MAX_FRAME>
{
    fn push(&self, frame: Vec<u8>) -> std::result::Result<(), Vec<u8>> {
        if frame.len() > MAX_FRAME {
            return Err(frame);
        }
        let mut queue = self.0.lock_or_recover();
        if queue.frames.len() >= SLOTS || frame.len() > BYTES - queue.bytes {
            return Err(frame);
        }
        queue.bytes += frame.len();
        queue.frames.push_back(frame);
        Ok(())
    }

    fn pop(&self) -> Option<Vec<u8>> {
        let mut queue = self.0.lock_or_recover();
        let frame = queue.frames.pop_front()?;
        queue.bytes -= frame.len();
        Some(frame)
    }
}

#[cfg(test)]
fn writer_loop(
    mut lane: Box<dyn Transport>,
    receiver: std::sync::mpsc::Receiver<Vec<u8>>,
    closed: Arc<AtomicBool>,
    shutdown: Arc<Mutex<Option<Box<dyn Transport>>>>,
    queued_bytes: Arc<AtomicUsize>,
    priority: Arc<PriorityFrames>,
) {
    use std::sync::mpsc::TryRecvError;
    let mut pongs = 0;
    let mut receipts = 0;
    let mut waiting_frame = None;
    while !closed.load(Ordering::Acquire) {
        let frame = if pongs < PONG_BURST
            && let Some(frame) = priority.pongs.pop()
        {
            pongs += 1;
            frame
        } else if receipts < RECEIPT_BURST
            && let Some(frame) = priority.receipts.pop()
        {
            receipts += 1;
            frame
        } else {
            match waiting_frame.take().map_or_else(|| receiver.try_recv(), Ok) {
                Ok(frame) => {
                    queued_bytes.fetch_sub(frame.len(), Ordering::AcqRel);
                    pongs = 0;
                    receipts = 0;
                    frame
                }
                Err(TryRecvError::Disconnected) => {
                    // No producers remain; drain admitted priority frames.
                    if let Some(frame) = priority.pongs.pop().or_else(|| priority.receipts.pop()) {
                        frame
                    } else {
                        return;
                    }
                }
                Err(TryRecvError::Empty) => {
                    pongs = 0;
                    receipts = 0;
                    if let Some(frame) = priority.pongs.pop() {
                        pongs = 1;
                        frame
                    } else if let Some(frame) = priority.receipts.pop() {
                        receipts = 1;
                        frame
                    } else {
                        waiting_frame = receiver.recv_timeout(WRITER_POLL).ok();
                        // Wake up through the priority arbiter even when bulk
                        // work was what woke the writer. Keep its bytes charged.
                        continue;
                    }
                }
            }
        };
        if closed.load(Ordering::Acquire) {
            return;
        }
        let started = Instant::now();
        if let Err(error) = send_frame(lane.as_mut(), &frame, FRAME_WRITE_TIMEOUT) {
            // First terminal transition owns the durable reason. Accepted work
            // continues; an undelivered outcome is unknown to this peer.
            close_lane(
                &closed,
                &shutdown,
                CloseReason::WriteTransport,
                Some(&error),
                WriteProgress {
                    frame_kind: frame_kind_label(&frame),
                    queued_bytes: queued_bytes.load(Ordering::Acquire) as u64,
                    wait: started.elapsed(),
                },
            );
            return;
        }
    }
}

fn close_lane(
    closed: &AtomicBool,
    shutdown: &Mutex<Option<Box<dyn Transport>>>,
    reason: CloseReason,
    error: Option<&TransportError>,
    progress: WriteProgress,
) -> bool {
    if closed.swap(true, Ordering::AcqRel) {
        return false;
    }
    if matches!(
        reason,
        CloseReason::EndOfStream | CloseReason::DaemonShutdown
    ) {
        crate::logging::client_disconnected(Lane::Business, reason.label());
    } else {
        crate::logging::connection_failed_with_write(
            Lane::Business,
            reason.label(),
            error,
            progress.frame_kind,
            progress.queued_bytes,
            progress.wait,
        );
    }
    if let Some(mut lane) = shutdown.lock_or_recover().take() {
        let _ = lane.shutdown();
    }
    true
}

#[cfg(test)]
pub(super) fn close_lane_for_test(
    closed: &AtomicBool,
    shutdown: &Mutex<Option<Box<dyn Transport>>>,
    reason: CloseReason,
    error: Option<&TransportError>,
) -> bool {
    close_lane(closed, shutdown, reason, error, WriteProgress::default())
}
