//! Reader dispatch, stream demultiplexing and lane invalidation.
use std::{thread, time::Instant};

use octarium_api::ErrorCode;
use octarium_protocol::{
    CHUNK_REASSEMBLY_TIMEOUT, ChunkAssembler, ChunkTarget, FrameKind, HistoryData, Limits,
    ServerIdentity, deserialize,
};
use octarium_transport::{Transport, TransportError};
use octarium_wire::lifecycle::{WireResync, WireSubscriptionEvent};

use super::*;
use crate::{Connection, ConnectionError, UnixHalf};

/// Why a live daemon connection stopped being usable.
///
/// This is deliberately neutral: desktop code can choose to reconnect, show
/// the reason, or keep an uncertain in-flight result unresolved. The client
/// never replays a command on its behalf.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidationReason {
    /// The daemon closed the socket or the operating system reported EOF.
    EndOfStream,
    /// The daemon sent bytes this client could not accept.
    Protocol,
    /// The daemon epoch changed; the old service identity is no longer valid.
    StaleEpoch,
    /// The transport failed for a reason other than an orderly EOF.
    Transport,
    /// A workspace observation bridge failed while the transport may be live.
    ObservationFailed,
}

impl InvalidationReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EndOfStream => "end-of-stream",
            Self::Protocol => "protocol",
            Self::StaleEpoch => "stale-epoch",
            Self::Transport => "transport",
            Self::ObservationFailed => "observation-failed",
        }
    }
}

/// A surfaced invalidation with the reason and the daemon's detail text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Invalidation {
    pub reason: InvalidationReason,
    /// Typed API cause when an observation or operation supplied one. Detail
    /// remains presentation-only and must never be parsed or durably logged.
    pub error_code: Option<ErrorCode>,
    pub detail: String,
}

/// Lane owner hooks. Failure is reported before shutting down its transport.
pub trait ReadObserver: Send + Sync + 'static {
    fn received(&self, now: Instant);
    fn pong(&self, bytes: &[u8], now: Instant);
    fn failed(&self, failure: Invalidation);
}

#[cfg(test)]
mod tests;

pub(super) fn deliver_result(result: OperationResult, pending: &Mutex<PendingCalls>) {
    if let Some(call) = pending.lock_or_recover().remove(&result.id) {
        call.deliver(Reply::Result(result));
    }
}

fn receive_history(
    payload: &[u8],
    server: &ServerIdentity,
    pending: &Mutex<PendingCalls>,
) -> Option<()> {
    let fragment = HistoryData::decode(payload)?;
    let id = RequestId::new(&server.backend_id, server.epoch, fragment.sequence);
    let mut pending = pending.lock_or_recover();
    let Some(call) = pending.get_mut(&id) else {
        // The caller may have timed out during transfer.
        return Some(());
    };
    let bytes = call.history.as_mut()?;
    if bytes.len() as u64 != fragment.offset {
        return None;
    }
    if fragment.bytes.is_empty() {
        if bytes.is_empty() {
            return None;
        }
        let mut call = pending.remove(&id)?;
        let bytes = call.history.take()?;
        call.deliver(Reply::History(bytes));
    } else {
        bytes.try_reserve(fragment.bytes.len()).ok()?;
        bytes.extend_from_slice(fragment.bytes);
    }
    Some(())
}

fn deliver_event(
    event: WireSubscriptionEvent,
    subscriptions: &Mutex<HashMap<u64, Arc<SubscriptionQueue>>>,
) {
    if let Some(queue) = subscriptions.lock_or_recover().get(&event.subscription) {
        queue.push(SubscriptionFrame::Event(event));
    }
}

fn fail_chunked_target(
    target: &ChunkTarget,
    detail: String,
    pending: &Mutex<PendingCalls>,
    subscriptions: &Mutex<HashMap<u64, Arc<SubscriptionQueue>>>,
) {
    match target {
        ChunkTarget::Result(id) => {
            deliver_result(
                OperationResult::new(id.clone(), Outcome::unknown(detail)),
                pending,
            );
        }
        ChunkTarget::Request(id) => {
            eprintln!("discarding an abandoned request upload {}", id.sequence);
        }
        ChunkTarget::Event(subscription) => {
            if let Some(queue) = subscriptions.lock_or_recover().get(subscription) {
                queue.push(SubscriptionFrame::Resync(WireResync {
                    subscription: *subscription,
                    revision: 0,
                    reason: detail,
                }));
            }
        }
    }
}

pub(super) fn invalidation_reason(error: &ConnectionError) -> InvalidationReason {
    match error {
        ConnectionError::Transport(TransportError::Closed) => InvalidationReason::EndOfStream,
        ConnectionError::Protocol(_) | ConnectionError::UnexpectedFrame { .. } => {
            InvalidationReason::Protocol
        }
        ConnectionError::Transport(_) => InvalidationReason::Transport,
    }
}

fn malformed_payload(kind: FrameKind) -> Invalidation {
    Invalidation {
        reason: InvalidationReason::Protocol,
        error_code: Some(ErrorCode::SynchronizationFailed),
        // Never include rejected payload bytes or decoder text here.
        detail: format!("the daemon sent an unreadable {kind:?} payload"),
    }
}

struct ReaderState {
    inbox: Arc<LaneInbox>,
    server: ServerIdentity,
    observer: Arc<dyn ReadObserver>,
    cancel: Arc<Mutex<Box<dyn Transport>>>,
}

// Chunk assembly bounds partial objects while decoding directly on the reader.
const READ_POLL: Duration = Duration::from_millis(200);

#[derive(Debug)]
pub enum ReaderStartError {
    Transport(TransportError),
    Thread(std::io::Error),
}

pub fn spawn_reader(
    connection: Connection,
    inbox: Arc<LaneInbox>,
    observer: Arc<dyn ReadObserver>,
    cancel: Arc<Mutex<Box<dyn Transport>>>,
) -> Result<(), ReaderStartError> {
    let state = ReaderState {
        server: connection.session().server.clone(),
        inbox,
        observer,
        cancel,
    };
    if connection.has_unix_fd() {
        let limits = *connection.limits();
        let reader = connection
            .into_unix_reader()
            .map_err(|error| ReaderStartError::Transport(error.into()))?;
        crate::async_runtime::io_runtime().spawn(read_unix(reader, limits, state));
        return Ok(());
    }
    // Injected transports without readiness keep their blocking contract.
    thread::Builder::new()
        .name("octarium-client-reader".to_owned())
        .spawn(move || reader_loop(connection, state))
        .map(|_| ())
        .map_err(ReaderStartError::Thread)
}

fn reader_loop(mut connection: Connection, state: ReaderState) {
    let limits = *connection.limits();
    let failure = decode_frames(&mut connection, &limits, &state);
    state.observer.failed(failure);
    let _ = state.cancel.lock_or_recover().shutdown();
}

async fn read_unix(mut reader: UnixHalf, limits: Limits, state: ReaderState) {
    let mut chunks = ChunkAssembler::for_connection(32, CHUNK_REASSEMBLY_TIMEOUT, &limits);
    let failure = loop {
        let received = tokio::time::timeout(READ_POLL, reader.receive()).await;
        let now = Instant::now();
        expire_chunks(&mut chunks, now, &state);
        let frame = match received {
            Ok(result) => result.map_err(ConnectionError::from),
            Err(_) => continue,
        };
        match frame.and_then(|frame| {
            octarium_protocol::decode_payload(&frame, &limits)
                .map(|(header, payload)| (header.kind, payload.to_vec()))
                .map_err(Into::into)
        }) {
            Ok((kind, payload)) => {
                if let Err(failure) =
                    dispatch_frame(kind, &payload, &limits, &state, &mut chunks, now)
                {
                    break failure;
                }
                // Buffered frames can be immediately ready, even on a busy lane.
                tokio::task::yield_now().await;
            }
            Err(error) => {
                break Invalidation {
                    reason: invalidation_reason(&error),
                    error_code: None,
                    detail: format!("the daemon connection ended: {error}"),
                };
            }
        }
    };
    state.observer.failed(failure);
    let _ = state.cancel.lock_or_recover().shutdown();
}

fn expire_chunks(chunks: &mut ChunkAssembler, now: Instant, state: &ReaderState) {
    for target in chunks.expire(now) {
        fail_chunked_target(
            &target,
            "chunked object exceeded its reassembly deadline".to_owned(),
            &state.inbox.pending_calls,
            &state.inbox.subscriptions,
        );
    }
}

fn decode_frames(
    connection: &mut Connection,
    limits: &Limits,
    state: &ReaderState,
) -> Invalidation {
    let mut chunks = ChunkAssembler::for_connection(32, CHUNK_REASSEMBLY_TIMEOUT, limits);
    loop {
        let received = connection.receive_timeout(READ_POLL);
        let now = Instant::now();
        expire_chunks(&mut chunks, now, state);
        match received {
            Ok((header, payload)) => {
                if let Err(failure) =
                    dispatch_frame(header.kind, &payload, limits, state, &mut chunks, now)
                {
                    return failure;
                }
            }
            Err(ConnectionError::Transport(TransportError::Timeout)) => continue,
            Err(error) => {
                return Invalidation {
                    reason: invalidation_reason(&error),
                    error_code: None,
                    detail: format!("the daemon connection ended: {error}"),
                };
            }
        }
    }
}

fn dispatch_frame(
    kind: FrameKind,
    payload: &[u8],
    limits: &Limits,
    state: &ReaderState,
    chunks: &mut ChunkAssembler,
    now: Instant,
) -> Result<(), Invalidation> {
    let pending = &state.inbox.pending_calls;
    let subscriptions = &state.inbox.subscriptions;
    let observer = &state.observer;
    match kind {
        FrameKind::Result => match deserialize::<OperationResult>(payload) {
            Ok(result) => {
                // A terminal result supersedes any partially assembled chunked
                // result, including the daemon's targeted backpressure abort.
                chunks.discard_target(&ChunkTarget::Result(result.id.clone()));
                observer.received(Instant::now());
                deliver_result(result, pending);
            }
            Err(_) => return Err(malformed_payload(FrameKind::Result)),
        },
        FrameKind::HistoryData => {
            if receive_history(payload, &state.server, pending).is_none() {
                return Err(malformed_payload(FrameKind::HistoryData));
            }
            observer.received(Instant::now());
        }
        FrameKind::Chunk => match octarium_protocol::decode_chunk(payload, limits) {
            Ok(frame) => {
                let target = frame.target.clone();
                match chunks.push(frame, now) {
                    Ok(Some(done)) => match done.target {
                        ChunkTarget::Result(_) => match deserialize::<OperationResult>(&done.bytes)
                        {
                            Ok(result) => {
                                observer.received(Instant::now());
                                deliver_result(result, pending);
                            }
                            Err(error) => fail_chunked_target(
                                &done.target,
                                format!("chunked result could not be decoded: {error}"),
                                pending,
                                subscriptions,
                            ),
                        },
                        ChunkTarget::Request(id) => {
                            eprintln!("discarding an unsolicited request upload {}", id.sequence);
                        }
                        ChunkTarget::Event(_) => {
                            match deserialize::<WireSubscriptionEvent>(&done.bytes) {
                                Ok(event) => {
                                    observer.received(Instant::now());
                                    deliver_event(event, subscriptions);
                                }
                                Err(error) => fail_chunked_target(
                                    &done.target,
                                    format!("chunked event could not be decoded: {error}"),
                                    pending,
                                    subscriptions,
                                ),
                            }
                        }
                    },
                    Ok(None) => {
                        observer.received(Instant::now());
                    }
                    Err(error) => fail_chunked_target(
                        &target,
                        format!("chunked object was rejected: {error}"),
                        pending,
                        subscriptions,
                    ),
                }
            }
            Err(_) => return Err(malformed_payload(FrameKind::Chunk)),
        },
        FrameKind::Event => match deserialize::<WireSubscriptionEvent>(payload) {
            Ok(event) => {
                observer.received(Instant::now());
                deliver_event(event, subscriptions);
            }
            Err(_) => return Err(malformed_payload(FrameKind::Event)),
        },
        FrameKind::Resync => match deserialize::<WireResync>(payload) {
            Ok(resync) => {
                chunks.discard_target(&ChunkTarget::Event(resync.subscription));
                observer.received(Instant::now());
                if let Some(queue) = subscriptions.lock_or_recover().get(&resync.subscription) {
                    queue.push(SubscriptionFrame::Resync(resync));
                }
            }
            Err(_) => return Err(malformed_payload(FrameKind::Resync)),
        },
        FrameKind::Pong => {
            observer.pong(payload, Instant::now());
        }
        FrameKind::Snapshot => {
            // Subscription snapshots arrive inside the subscribe reply.
        }
        kind => eprintln!("ignoring unexpected {kind:?} from the daemon"),
    }
    Ok(())
}
