//! Bounded output inbox and asynchronous, cumulative parser-consumed credit.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

use octarium_api::{BackendError, ErrorCode};
use octarium_protocol::{OUTPUT_DATA_BYTES, OUTPUT_WINDOW_BYTES, OutputGrant, OutputMessage};
use octarium_sync::PoisonExt;
use octarium_transport::Transport;
use tokio::sync::Notify;

use octarium_client_ipc::UnixHalf;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    pty::{
        OPERATION_PTY_OUTPUT_ATTACH, WirePtyOutputAttach, WirePtyOutputGrant,
        WirePtyOutputMetadata, WirePtyStatus,
    },
    schema_is_supported,
};

use super::{PtyOutput, RemoteClient};

mod input;
pub(super) use input::InputWriter;
mod scopes;
pub(crate) use scopes::{OutputScope, OutputScopes};
#[cfg(test)]
pub(crate) mod fixture;

type Wake = Arc<dyn Fn() + Send + Sync>;
struct Inbox {
    queue: VecDeque<OutputMessage>,
    error: Option<String>,
    wake: Option<Wake>,
    ack: Option<(u64, u64)>,
    consumer_generation: u64,
    received_generation: u64,
    parsed_next: u64,
    outstanding: usize,
    cursor: u64,
    metadata: WirePtyOutputMetadata,
    ended: bool,
    clean_eof: bool,
    received_end: bool,
    stopping: bool,
}
struct Shared {
    inbox: Mutex<Inbox>,
    credit: Notify,
    cancel: Mutex<Box<dyn Transport>>,
    input: input::InputFlow,
}
impl Shared {
    fn revoke(&self, error: String) {
        if let Some(wake) = self.revoke_deferred(error) {
            wake();
        }
    }

    fn revoke_deferred(&self, error: String) -> Option<Wake> {
        let wake = {
            let mut inbox = self.inbox.lock_or_recover();
            if inbox.stopping {
                return None;
            }
            inbox.stopping = true;
            inbox.queue.clear();
            inbox.ack = None;
            inbox.outstanding = 0;
            inbox.error = Some(error);
            inbox.wake.clone()
        };
        self.input.stop();
        self.credit.notify_one();
        let _ = self.cancel.lock_or_recover().shutdown();
        wake
    }
}
/// Pack a validated, contiguous byte stream within the receive window. Only
/// the latest pending metadata snapshot matters. Removing its predecessor
/// also lets us pack the two byte runs on either side of it again.
fn enqueue_output(queue: &mut VecDeque<OutputMessage>, message: OutputMessage) {
    if matches!(message, OutputMessage::Metadata(_))
        && let Some(index) = queue
            .iter()
            .position(|event| matches!(event, OutputMessage::Metadata(_)))
    {
        queue.remove(index);
        let suffix = queue.split_off(index);
        for event in suffix {
            enqueue_output(queue, event);
        }
    }
    if let (
        Some(OutputMessage::Data {
            generation: previous,
            offset: start,
            bytes: pending,
        }),
        OutputMessage::Data {
            generation,
            offset,
            bytes,
        },
    ) = (queue.back_mut(), &message)
        && previous == generation
        && *start + pending.len() as u64 == *offset
    {
        let take = (OUTPUT_DATA_BYTES - pending.len()).min(bytes.len());
        pending.extend_from_slice(&bytes[..take]);
        if take < bytes.len() {
            queue.push_back(OutputMessage::Data {
                generation: *generation,
                offset: *offset + take as u64,
                bytes: bytes[take..].to_vec(),
            });
        }
    } else {
        queue.push_back(message);
    }
}

pub(super) struct OutputStream {
    shared: Arc<Shared>,
}
struct CancelOnDrop(Option<Box<dyn Transport>>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(cancel) = &mut self.0 {
            let _ = cancel.shutdown();
        }
    }
}
impl OutputStream {
    pub(super) fn open(
        client: &RemoteClient,
        scope: &OutputScope,
        request: WirePtyOutputAttach,
    ) -> Result<Self, BackendError> {
        scope
            .check()
            .map_err(|error| BackendError::new(ErrorCode::Closed, error))?;
        let connector = client.output_connector.as_ref().ok_or_else(|| {
            BackendError::new(
                ErrorCode::Unsupported,
                "PTY binary output endpoint is unavailable",
            )
        })?;
        // QUIC does not order independent streams; keep attach issuance serial
        // through its original response. Never replay a lost grant response.
        let mut seq = client.output_sequence.lock_or_recover();
        *seq = seq
            .checked_add(1)
            .ok_or_else(|| BackendError::new(ErrorCode::Closed, "PTY attach sequence exhausted"))?;
        let request = WirePtyOutputAttach {
            attach_seq: *seq,
            ..request
        };
        let grant: WirePtyOutputGrant = client
            .call(
                OPERATION_PTY_OUTPUT_ATTACH,
                serde_json::to_value(request).map_err(|_| {
                    BackendError::new(ErrorCode::InvalidInput, "invalid PTY attach")
                })?,
            )
            .map_err(super::super::backend::remote_failed)?;
        drop(seq);
        if !schema_is_supported(grant.schema) {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "PTY output schema mismatch",
            ));
        }
        let lane = connector
            .connect(OutputGrant(grant.grant))
            .map_err(|_| BackendError::new(ErrorCode::Closed, "PTY output connect failed"))?;
        let octarium_transport::OutputLane {
            mut reader,
            writer,
            cancel,
        } = lane;
        let mut cancel = CancelOnDrop(Some(cancel));
        // A stalled/malicious server cannot block launch indefinitely.
        let ready = reader
            .receive_timeout(Duration::from_secs(5))
            .map_err(|_| BackendError::new(ErrorCode::Closed, "PTY output Ready timed out"))?;
        let message = OutputMessage::decode(&ready)
            .map_err(|_| BackendError::new(ErrorCode::InvalidInput, "invalid PTY output Ready"))?;
        let OutputMessage::Ready {
            generation,
            cursor,
            window,
            ..
        } = &message
        else {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "PTY output attach refused",
            ));
        };
        if *generation != 1 || *window != OUTPUT_WINDOW_BYTES {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "unsupported PTY output window",
            ));
        }
        let mut next = *cursor;
        let mut generation = *generation;
        let shared = Arc::new(Shared {
            inbox: Mutex::new(Inbox {
                queue: VecDeque::from([message]),
                error: None,
                wake: None,
                ack: None,
                consumer_generation: 1,
                received_generation: 1,
                parsed_next: next,
                outstanding: 0,
                cursor: next,
                ended: false,
                clean_eof: false,
                received_end: false,
                stopping: false,
                metadata: WirePtyOutputMetadata {
                    schema: WIRE_SCHEMA_VERSION,
                    status: WirePtyStatus::Starting,
                    agent: None,
                },
            }),
            credit: Notify::new(),
            cancel: Mutex::new(cancel.0.take().expect("output cancellation handle")),
            input: input::InputFlow::new(grant.binary_input),
        });
        if let Err(error) = scope.register(&shared) {
            shared.revoke(error.clone());
            return Err(BackendError::new(ErrorCode::Closed, error));
        }
        let (mut reader, mut writer) = UnixHalf::new(reader)
            .and_then(|reader| UnixHalf::new(writer).map(|writer| (reader, writer)))
            .map_err(|_| {
                shared.revoke("registering PTY output lane failed".into());
                BackendError::new(ErrorCode::Closed, "registering PTY output lane failed")
            })?;
        let receive = shared.clone();
        crate::async_runtime::io_runtime().spawn(async move {
            let result: Result<(), String> = async {
                let mut ended = false;
                loop {
                    let bytes = match reader.receive().await {
                        Ok(bytes) => bytes,
                        Err(octarium_transport::TransportError::Closed) if ended => {
                            // End seals the byte stream. Preserve queued tail and
                            // End on a clean EOF; control/scope revocation still
                            // clears them immediately through Shared::revoke.
                            let wake = {
                                let mut inbox = receive.inbox.lock_or_recover();
                                inbox.clean_eof = true;
                                inbox.wake.clone()
                            };
                            receive.input.stop();
                            receive.credit.notify_one();
                            if let Some(wake) = wake {
                                wake();
                            }
                            return Ok(());
                        }
                        Err(_) => return Err("PTY output disconnected".into()),
                    };
                    let message =
                        OutputMessage::decode(&bytes).map_err(|_| "invalid PTY output frame")?;
                    if let OutputMessage::InputResult { sequence, result } = message {
                        receive.input.settle(sequence, result)?;
                        continue;
                    }
                    match &message {
                        OutputMessage::Data {
                            generation: g,
                            offset,
                            bytes,
                        } if !ended && *g == generation && *offset == next => {
                            next += bytes.len() as u64
                        }
                        OutputMessage::Gap {
                            generation: g,
                            from,
                            next: start,
                            ..
                        } if !ended && *g == generation + 1 && *from == next && *start >= next => {
                            generation = *g;
                            next = *start;
                        }
                        OutputMessage::Metadata(bytes) => {
                            let metadata: WirePtyOutputMetadata = serde_json::from_slice(bytes)
                                .map_err(|_| "invalid PTY output metadata")?;
                            if !schema_is_supported(metadata.schema) {
                                return Err("PTY output metadata schema mismatch".into());
                            }
                        }
                        OutputMessage::End {
                            generation: g,
                            next: end,
                        } if !ended && *g == generation && *end == next => ended = true,
                        OutputMessage::Error(code) => {
                            return Err(format!("PTY output refused: {code:?}"));
                        }
                        _ => return Err("PTY output cursor or message order violation".into()),
                    }
                    let wake = {
                        let mut inbox = receive.inbox.lock_or_recover();
                        if inbox.stopping {
                            return Ok(());
                        }
                        if matches!(message, OutputMessage::End { .. }) {
                            inbox.received_end = true;
                        }
                        if let OutputMessage::Data { bytes, .. } = &message {
                            if inbox.outstanding + bytes.len() > OUTPUT_WINDOW_BYTES as usize {
                                return Err("PTY output receive window exceeded".into());
                            }
                            inbox.outstanding += bytes.len();
                        }
                        // A gap deliberately discards old-generation queued bytes.
                        // A parser-owned batch is released when the gap is pulled.
                        if let OutputMessage::Gap { .. } = &message {
                            // Retain the latest semantic metadata even when the
                            // byte history is explicitly skipped.
                            let metadata = inbox
                                .queue
                                .iter()
                                .rev()
                                .find(|event| matches!(event, OutputMessage::Metadata(_)))
                                .cloned();
                            inbox.queue.clear();
                            if let Some(metadata) = metadata {
                                inbox.queue.push_back(metadata);
                            }
                            inbox.received_generation = generation;
                            inbox.outstanding = 0;
                        }
                        // Pending bytes stay charged until the parser acknowledges
                        // them. Only the daemon can advance the gap generation.
                        enqueue_output(&mut inbox.queue, message);
                        inbox.wake.clone()
                    };
                    if let Some(wake) = wake {
                        wake();
                    }
                    tokio::task::consume_budget().await;
                }
            }
            .await;
            if let Err(error) = result {
                fail(&receive, error);
            }
        });
        let credit = shared.clone();
        crate::async_runtime::io_runtime().spawn(async move {
            loop {
                credit.credit.notified().await;
                let ack = {
                    let mut inbox = credit.inbox.lock_or_recover();
                    if inbox.stopping || inbox.clean_eof {
                        return;
                    }
                    inbox.ack.take()
                };
                let ack =
                    ack.map(|(generation, next)| OutputMessage::Consumed { generation, next });
                // Credit cannot wait behind a PTY write; input is separately
                // bounded to one original operation and shares no JSON RPC.
                for message in [ack, credit.input.take()].into_iter().flatten() {
                    let sent = match message.encode() {
                        Ok(frame) => writer
                            .send(&frame, octarium_transport::FRAME_WRITE_TIMEOUT)
                            .await
                            .is_ok(),
                        Err(_) => false,
                    };
                    if !sent {
                        // A sealed byte stream must not lose its queued tail
                        // merely because its final credit raced a clean EOF.
                        // The reader still handles Error/revocation/reset.
                        if !credit.inbox.lock_or_recover().received_end {
                            fail(&credit, "PTY output credit disconnected".into());
                        } else {
                            // Keep a sealed output tail, but never strand an
                            // input receipt after its only writer has exited.
                            credit.input.stop();
                        }
                        return;
                    }
                }
            }
        });
        Ok(Self { shared })
    }
    pub(super) fn input_writer(&self) -> InputWriter {
        InputWriter::new(self.shared.clone())
    }
    pub(super) fn set_wake(&self, wake: Wake) {
        {
            self.shared.inbox.lock_or_recover().wake = Some(wake.clone());
        }
        wake();
    }
    pub(super) fn try_pull(&self) -> Result<Option<PtyOutput>, BackendError> {
        let mut inbox = self.shared.inbox.lock_or_recover();
        if inbox.stopping {
            return Err(BackendError::new(
                ErrorCode::Closed,
                inbox
                    .error
                    .clone()
                    .unwrap_or_else(|| "PTY output revoked".into()),
            ));
        }
        let message = match inbox.queue.pop_front() {
            Some(message) => message,
            None => {
                if let Some(error) = &inbox.error {
                    return Err(BackendError::new(ErrorCode::Closed, error.clone()));
                }
                return Ok(None);
            }
        };
        let mut output = PtyOutput {
            schema: WIRE_SCHEMA_VERSION,
            first: inbox.cursor,
            next: inbox.cursor,
            gap: false,
            bytes: Vec::new(),
            replay_prelude: Vec::new(),
            status: WirePtyStatus::Running,
            agent: None,
        };
        match message {
            OutputMessage::Ready {
                generation,
                first,
                cursor,
                prelude,
                ..
            } => {
                inbox.consumer_generation = generation;
                inbox.parsed_next = cursor;
                output.first = first;
                output.next = cursor;
                output.replay_prelude = prelude;
            }
            OutputMessage::Gap {
                generation,
                next,
                prelude,
                ..
            } => {
                inbox.consumer_generation = generation;
                inbox.parsed_next = next;
                output.first = next;
                output.next = next;
                output.gap = true;
                output.replay_prelude = prelude;
            }
            OutputMessage::Data { offset, bytes, .. } => {
                output.next = offset + bytes.len() as u64;
                output.bytes = bytes;
            }
            OutputMessage::Metadata(bytes) => {
                inbox.metadata = serde_json::from_slice(&bytes).map_err(|_| {
                    BackendError::new(ErrorCode::InvalidInput, "invalid PTY metadata")
                })?;
                if octarium_ui_terminal::perf::trace() {
                    // Presence only: which half of the pipeline has the agent.
                    eprintln!("pty-metadata agent={}", inbox.metadata.agent.is_some());
                }
            }
            OutputMessage::End { .. } => inbox.ended = true,
            _ => {
                return Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "unexpected PTY output event",
                ));
            }
        }
        inbox.cursor = output.next;
        output.agent = inbox.metadata.agent.clone();
        // Status can precede the output tail. Only End settles the VT parser.
        if inbox.ended {
            output.status = inbox.metadata.status.clone();
        }
        Ok(Some(output))
    }
    pub(super) fn parsed(&self, next: u64) -> Result<(), String> {
        let mut inbox = self.shared.inbox.lock_or_recover();
        if inbox.stopping {
            return Err(inbox
                .error
                .clone()
                .unwrap_or_else(|| "PTY output revoked".into()));
        }
        if next > inbox.cursor || next < inbox.parsed_next {
            // Numbers, never content: the only way to tell a stale generation
            // from credit that moved before the parser did.
            return Err(format!(
                "PTY parsed cursor outside current generation \
                 (parsed={next} expected={}..={} generation={} received={})",
                inbox.parsed_next,
                inbox.cursor,
                inbox.consumer_generation,
                inbox.received_generation
            ));
        }
        let generation = inbox.consumer_generation;
        let released = (next - inbox.parsed_next) as usize;
        // Queued gaps may already have revoked old-generation reservations.
        if inbox.received_generation == generation {
            inbox.outstanding = inbox
                .outstanding
                .checked_sub(released)
                .ok_or("PTY output reservation underflow")?;
        }
        inbox.parsed_next = next;
        if next == inbox.cursor || released > 0 {
            inbox.ack = Some((generation, next));
        }
        drop(inbox);
        self.shared.credit.notify_one();
        Ok(())
    }
}
impl Drop for OutputStream {
    fn drop(&mut self) {
        self.shared.revoke("PTY output observer detached".into());
    }
}
#[cfg(test)]
mod tests;

fn fail(shared: &Shared, error: String) {
    shared.revoke(error);
}
