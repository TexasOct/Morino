//! Bounded output inbox and asynchronous, cumulative parser-consumed credit.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use super::exchange::output::{
    self as binary, OutputEvent,
    attach::{AttachError, Attached},
};
use octarium_api::{BackendError, ErrorCode};
use octarium_protocol::{OUTPUT_DATA_BYTES, OUTPUT_WINDOW_BYTES};
use octarium_sync::PoisonExt;
use octarium_transport::Transport;
use tokio::sync::Notify;

use octarium_ui_core::ipc::{UnixHalf, async_runtime};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    pty::{WirePtyOutputAttach, WirePtyOutputMetadata, WirePtyStatus},
};

use super::{PtyLane, PtyOutput};

mod input;
pub(super) use input::InputWriter;
pub(crate) use octarium_ui_core::ipc::lease::{
    LeaseScope as OutputScope, LeaseScopes as OutputScopes,
};
#[cfg(feature = "test-support")]
#[path = "../../tests/support/daemon_output_fixture.rs"]
pub mod fixture;

type Wake = Arc<dyn Fn() + Send + Sync>;
struct Inbox {
    queue: VecDeque<OutputEvent>,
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

impl octarium_ui_core::ipc::lease::Revocable for Shared {
    fn revoke_deferred(&self, error: String) -> Option<octarium_ui_core::ipc::lease::Wake> {
        Shared::revoke_deferred(self, error)
    }
}
/// Pack a validated, contiguous byte stream within the receive window. Only
/// the latest pending metadata snapshot matters. Removing its predecessor
/// also lets us pack the two byte runs on either side of it again.
fn enqueue_output(queue: &mut VecDeque<OutputEvent>, message: OutputEvent) {
    if matches!(message, OutputEvent::Metadata(_))
        && let Some(index) = queue
            .iter()
            .position(|event| matches!(event, OutputEvent::Metadata(_)))
    {
        queue.remove(index);
        let suffix = queue.split_off(index);
        for event in suffix {
            enqueue_output(queue, event);
        }
    }
    if let (
        Some(OutputEvent::Data {
            generation: previous,
            offset: start,
            bytes: pending,
        }),
        OutputEvent::Data {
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
            queue.push_back(OutputEvent::Data {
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
impl OutputStream {
    pub(super) fn open(
        lane: &PtyLane,
        scope: &OutputScope,
        request: WirePtyOutputAttach,
    ) -> Result<Self, BackendError> {
        scope
            .check()
            .map_err(|error| BackendError::new(ErrorCode::Closed, error))?;
        let connector = lane.connector.as_ref().ok_or_else(|| {
            BackendError::new(
                ErrorCode::Unsupported,
                "PTY binary output endpoint is unavailable",
            )
        })?;
        let Attached {
            lane,
            mut decoder,
            ready,
            binary_input,
        } = lane
            .attachments
            .open(connector.as_ref(), request)
            .map_err(|error| match error {
                AttachError::Request(error) => super::request_failed(error),
                AttachError::Output(error) => error,
            })?;
        let octarium_transport::OutputLane {
            reader,
            writer,
            cancel,
        } = lane;
        let next = decoder.cursor();
        let shared = Arc::new(Shared {
            inbox: Mutex::new(Inbox {
                queue: VecDeque::from([ready]),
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
                    program_status: None,
                    agent: None,
                },
            }),
            credit: Notify::new(),
            cancel: Mutex::new(cancel),
            input: input::InputFlow::new(binary_input),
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
        async_runtime::io_runtime().spawn(async move {
            let result: Result<(), String> = async {
                loop {
                    let bytes = match reader.receive().await {
                        Ok(bytes) => bytes,
                        Err(octarium_transport::TransportError::Closed) if decoder.ended() => {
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
                    let message = decoder.decode(&bytes)?;
                    if let OutputEvent::InputResult { sequence, result } = message {
                        receive.input.settle(sequence, result)?;
                        continue;
                    }
                    let wake = {
                        let mut inbox = receive.inbox.lock_or_recover();
                        if inbox.stopping {
                            return Ok(());
                        }
                        if matches!(message, OutputEvent::End) {
                            inbox.received_end = true;
                        }
                        if let OutputEvent::Data { bytes, .. } = &message {
                            if inbox.outstanding + bytes.len() > OUTPUT_WINDOW_BYTES as usize {
                                return Err("PTY output receive window exceeded".into());
                            }
                            inbox.outstanding += bytes.len();
                        }
                        // A gap deliberately discards old-generation queued bytes.
                        // A parser-owned batch is released when the gap is pulled.
                        if let OutputEvent::Gap { generation, .. } = &message {
                            // Retain the latest semantic metadata even when the
                            // byte history is explicitly skipped.
                            let metadata = inbox.queue.iter().rev().find_map(|event| match event {
                                OutputEvent::Metadata(metadata) => Some(metadata.clone()),
                                _ => None,
                            });
                            inbox.queue.clear();
                            if let Some(metadata) = metadata {
                                inbox.queue.push_back(OutputEvent::Metadata(metadata));
                            }
                            inbox.received_generation = *generation;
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
        async_runtime::io_runtime().spawn(async move {
            loop {
                credit.credit.notified().await;
                let ack = {
                    let mut inbox = credit.inbox.lock_or_recover();
                    if inbox.stopping || inbox.clean_eof {
                        return;
                    }
                    inbox.ack.take()
                };
                // Credit cannot wait behind a PTY write; input is separately
                // bounded to one original operation and shares no JSON RPC.
                if binary::send(&mut writer, ack, credit.input.take())
                    .await
                    .is_err()
                {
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
            program_status: None,
            agent: None,
        };
        match message {
            OutputEvent::Ready {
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
            OutputEvent::Gap {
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
            OutputEvent::Data { offset, bytes, .. } => {
                output.next = offset + bytes.len() as u64;
                output.bytes = bytes;
            }
            OutputEvent::Metadata(metadata) => {
                inbox.metadata = *metadata;
                if crate::perf::trace() {
                    // Presence only: which half of the pipeline has the agent.
                    eprintln!("pty-metadata agent={}", inbox.metadata.agent.is_some());
                }
            }
            OutputEvent::End => inbox.ended = true,
            OutputEvent::InputResult { .. } => {
                return Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "unexpected PTY output event",
                ));
            }
        }
        inbox.cursor = output.next;
        output.agent = inbox.metadata.agent.clone();
        output.program_status = inbox.metadata.program_status.clone();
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

fn fail(shared: &Shared, error: String) {
    shared.revoke(error);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragmented_output_and_metadata_stay_bounded_without_skipping_bytes() {
        let mut queue = VecDeque::new();
        let end = u64::from(OUTPUT_WINDOW_BYTES);
        let mut offset = 0;
        while offset < end {
            let count = (end - offset).min(509) as usize;
            enqueue_output(
                &mut queue,
                OutputEvent::Data {
                    generation: 1,
                    offset,
                    bytes: vec![(offset % 251) as u8; count],
                },
            );
            enqueue_output(
                &mut queue,
                OutputEvent::Metadata(Box::new(WirePtyOutputMetadata {
                    schema: WIRE_SCHEMA_VERSION,
                    status: WirePtyStatus::Exited {
                        code: offset as u32,
                    },
                    program_status: None,
                    agent: None,
                })),
            );
            offset += count as u64;
        }
        enqueue_output(&mut queue, OutputEvent::End);

        assert_eq!(
            queue.len(),
            OUTPUT_WINDOW_BYTES as usize / OUTPUT_DATA_BYTES + 2
        );
        assert!(matches!(queue.pop_back(), Some(OutputEvent::End)));
        let last_offset = (end - 1) / 509 * 509;
        assert!(matches!(
            queue.pop_back(),
            Some(OutputEvent::Metadata(metadata))
                if matches!(metadata.status, WirePtyStatus::Exited { code } if u64::from(code) == last_offset)
        ));
        let mut cursor = 0;
        for message in queue {
            let OutputEvent::Data {
                generation: 1,
                offset,
                bytes,
            } = message
            else {
                panic!("expected a queued PTY data event");
            };
            assert_eq!(offset, cursor);
            for byte in bytes {
                assert_eq!(byte, ((cursor / 509 * 509) % 251) as u8);
                cursor += 1;
            }
        }
        assert_eq!(cursor, end);
    }
}
