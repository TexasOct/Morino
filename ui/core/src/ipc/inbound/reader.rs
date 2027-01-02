//! Reader dispatch, stream demultiplexing and lane invalidation.
use std::{
    collections::HashMap,
    io::Error,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use morino_api::ErrorCode;
use morino_protocol::{
    CHUNK_REASSEMBLY_TIMEOUT, ChunkAssembler, ChunkTarget, FrameKind, HistoryData, Limits,
    OperationResult, Outcome, RequestId, ServerIdentity, deserialize,
};
use morino_sync::PoisonExt;
use morino_transport::TransportError;
use morino_wire::lifecycle::{WireResync, WireSubscriptionEvent};

use super::{
    PendingCalls, Reply,
    subscription::{SubscriptionFrame, SubscriptionQueue},
};
use crate::ipc::{
    Connection, ConnectionError, UnixHalf, control_lane::ControlLane, outbound::HeartbeatEvents,
};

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

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::{super::PendingCall, *};
    use crate::ipc::hello;

    #[test]
    fn history_fragments_require_a_contiguous_matching_reply() {
        let server = ServerIdentity {
            backend_id: "history-test".into(),
            epoch: morino_protocol::Epoch(1),
            hostname: None,
            app_version: None,
        };
        let id = RequestId::new(&server.backend_id, server.epoch, 7);
        let (sender, receiver) = mpsc::channel();
        let pending = Mutex::new(HashMap::from([(
            id.clone(),
            PendingCall {
                sender,
                registration: Arc::default(),
                history: Some(Vec::new()),
            },
        )]));
        let send = |sequence, offset, bytes| {
            let mut payload = Vec::new();
            payload.extend_from_slice(&u64::to_le_bytes(sequence));
            payload.extend_from_slice(&u64::to_le_bytes(offset));
            payload.extend_from_slice(bytes);
            receive_history(&payload, &server, &pending)
        };
        assert_eq!(send(7, 0, b""), None, "empty stream");
        assert_eq!(send(8, 0, b"ignored"), Some(()), "unsolicited stream");
        assert_eq!(send(7, 1, b"out of order"), None);
        assert_eq!(send(7, 0, b"abc"), Some(()));
        assert_eq!(send(7, 0, b"duplicate"), None);
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        assert_eq!(send(7, 3, b""), Some(()));
        assert!(matches!(receiver.try_recv(), Ok(Reply::History(bytes)) if bytes == b"abc"));
        assert!(!pending.lock_or_recover().contains_key(&id));
    }

    #[test]
    fn history_fragments_reject_pages_exceeding_wire_byte_limit() {
        let server = ServerIdentity {
            backend_id: "history-cap-test".into(),
            epoch: morino_protocol::Epoch(1),
            hostname: None,
            app_version: None,
        };
        let id = RequestId::new(&server.backend_id, server.epoch, 9);
        let (sender, _receiver) = mpsc::channel();
        let at_limit = morino_protocol::MAX_HISTORY_PAGE_BYTES as usize;
        let pending = Mutex::new(HashMap::from([(
            id,
            PendingCall {
                sender,
                registration: Arc::default(),
                history: Some(vec![0u8; at_limit]),
            },
        )]));
        let mut payload = Vec::new();
        payload.extend_from_slice(&u64::to_le_bytes(9));
        payload.extend_from_slice(&u64::to_le_bytes(at_limit as u64));
        payload.push(b'x');
        assert_eq!(receive_history(&payload, &server, &pending), None);
    }

    #[cfg(unix)]
    #[test]
    fn malformed_control_payloads_fail_closed_before_followup_eof() {
        use std::os::unix::net::UnixStream;

        use morino_protocol::{ChannelId, Epoch, Limits, WireSchemaRange, encode_payload};
        use morino_transport::{
            DuplexTransport, FrameLane, Transport, UnixTransport, accept_with, connect_with,
        };
        use morino_wire::WIRE_SCHEMA_VERSION;

        for kind in [
            FrameKind::Result,
            FrameKind::Event,
            FrameKind::Resync,
            FrameKind::Chunk,
            FrameKind::HistoryData,
        ] {
            let (client, server) = UnixStream::pair().unwrap();
            let server = thread::spawn(move || {
                let (session, mut lane) = accept_with(
                    UnixTransport::from_stream(server),
                    ServerIdentity {
                        backend_id: "malformed-test".into(),
                        epoch: Epoch(1),
                        hostname: None,
                        app_version: None,
                    },
                    Limits::default(),
                    WireSchemaRange::new(morino_wire::MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION),
                    |hello| hello.check(),
                )
                .unwrap();
                lane.send(
                    &encode_payload(kind, ChannelId::CONTROL, b"{", &session.limits).unwrap(),
                )
                .unwrap();
                // EOF must not overwrite the preceding protocol failure.
            });
            let mut lane = UnixTransport::from_stream(client)
                .into_lane(Duration::from_secs(2))
                .unwrap();
            let (session, _) = connect_with(&mut lane, &hello("malformed-test", "test")).unwrap();
            let FrameLane { reader, cancel, .. } = lane;
            let server_identity = session.server.clone();
            let connection = Connection::from_parts(reader, session);
            let lane = Arc::new(ControlLane::new(cancel, |_| Vec::new()));
            let inbox = lane.inbox.clone();
            let receiver = inbox
                .register(RequestId::new("malformed-test", Epoch(1), 1), None, false)
                .unwrap();
            let queue = inbox.subscribe(1);
            reader_loop(
                connection,
                ReaderState {
                    lane: lane.clone(),
                    server: server_identity,
                    heartbeat: HeartbeatEvents::new(),
                },
            );
            server.join().unwrap();
            assert_eq!(
                lane.first_failure().unwrap().reason,
                InvalidationReason::Protocol,
                "{kind:?}"
            );
            assert!(matches!(
                receiver.wait(Duration::from_millis(100)).unwrap(),
                Reply::Result(OperationResult {
                    outcome: Outcome::Unknown { .. },
                    ..
                })
            ));
            assert!(matches!(queue.pop(), Some(SubscriptionFrame::Closed(_))));
        }
    }

    #[test]
    fn connection_failures_classify_into_typed_invalidation_reasons() {
        use morino_protocol::CodecError;

        assert_eq!(
            invalidation_reason(&ConnectionError::Transport(TransportError::Closed)),
            InvalidationReason::EndOfStream
        );
        assert_eq!(
            invalidation_reason(&ConnectionError::Protocol(CodecError::ShortHeader {
                received: 0
            })),
            InvalidationReason::Protocol
        );
        assert_eq!(
            invalidation_reason(&ConnectionError::UnexpectedFrame {
                expected: FrameKind::Result,
                received: FrameKind::Event,
            }),
            InvalidationReason::Protocol
        );
        assert_eq!(
            invalidation_reason(&ConnectionError::Transport(TransportError::Backpressure)),
            InvalidationReason::Transport
        );
        assert_eq!(InvalidationReason::StaleEpoch.as_str(), "stale-epoch");
    }
}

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
        if (bytes.len() as u64).saturating_add(fragment.bytes.len() as u64)
            > morino_protocol::MAX_HISTORY_PAGE_BYTES
        {
            return None;
        }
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
    lane: Arc<ControlLane>,
    server: ServerIdentity,
    heartbeat: HeartbeatEvents,
}

// Chunk assembly bounds partial objects while decoding directly on the reader.
const READ_POLL: Duration = Duration::from_millis(200);

#[derive(Debug)]
pub enum ReaderStartError {
    Transport(TransportError),
    Thread(Error),
}

pub fn spawn_reader(
    connection: Connection,
    lane: Arc<ControlLane>,
    heartbeat: HeartbeatEvents,
) -> Result<(), ReaderStartError> {
    let state = ReaderState {
        server: connection.session().server.clone(),
        lane,
        heartbeat,
    };
    if connection.has_unix_fd() {
        let limits = *connection.limits();
        let reader = connection
            .into_unix_reader()
            .map_err(|error| ReaderStartError::Transport(error.into()))?;
        crate::ipc::async_runtime::io_runtime().spawn(read_unix(reader, limits, state));
        return Ok(());
    }
    // Injected transports without readiness keep their blocking contract.
    thread::Builder::new()
        .name("morino-client-reader".to_owned())
        .spawn(move || reader_loop(connection, state))
        .map(|_| ())
        .map_err(ReaderStartError::Thread)
}

fn reader_loop(mut connection: Connection, state: ReaderState) {
    let limits = *connection.limits();
    let failure = decode_frames(&mut connection, &limits, &state);
    state.lane.close(failure);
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
            morino_protocol::decode_payload(&frame, &limits)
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
    state.lane.close(failure);
}

fn expire_chunks(chunks: &mut ChunkAssembler, now: Instant, state: &ReaderState) {
    for target in chunks.expire(now) {
        fail_chunked_target(
            &target,
            "chunked object exceeded its reassembly deadline".to_owned(),
            &state.lane.inbox.pending_calls,
            &state.lane.inbox.subscriptions,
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
    let pending = &state.lane.inbox.pending_calls;
    let subscriptions = &state.lane.inbox.subscriptions;
    let observer = &state.heartbeat;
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
        FrameKind::Chunk => match morino_protocol::decode_chunk(payload, limits) {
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
