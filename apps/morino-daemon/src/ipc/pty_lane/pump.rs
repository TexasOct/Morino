//! Authorized PTY output: raw bytes, bounded credit and event-driven wake.
//! Native I/O and connection admission are supplied by the composition edge.
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Result, anyhow};
use morino_api::{ErrorCode, SnapshotSubscription, events::SubscriptionPoll};
use morino_protocol::{InputResult, OUTPUT_WINDOW_BYTES, OutputErrorCode, OutputMessage};
use morino_sync::PoisonExt;
use morino_transport::{FRAME_WRITE_TIMEOUT, TransportError};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    pty::{WirePtyOutput, WirePtyOutputMetadata, WirePtyStatus},
};
use tokio::time::Instant;

use crate::{
    backend::{
        pty::input::WriteCompletion,
        state::{DaemonState, pty_output::OutputLease},
    },
    ipc::unix::UnixHalf,
    logging::Lane,
};

struct Progress {
    generation: u64,
    sent: u64,
    consumed: u64,
    closed: bool,
    invalid: bool,
    input_sequence: u64,
    input_pending: bool,
    input_result: Option<(u64, InputResult)>,
}

pub(super) async fn serve(
    mut reader: UnixHalf,
    mut writer: UnixHalf,
    lease: &OutputLease,
    state: &DaemonState,
) -> Result<()> {
    state
        .pty
        .watch(
            &lease.workspace,
            &lease.service,
            lease.terminal,
            &lease.signal,
        )
        .map_err(|_| anyhow!("PTY output source unavailable"))?;
    let until = Instant::now() + Duration::from_secs(2);
    let mut events = loop {
        if lease.revoked() {
            return Err(anyhow!("PTY output revoked before Ready"));
        }
        let wake = lease.signal.clone();
        match lease
            .backend
            .snapshot_subscribe(Vec::new(), Some(Arc::new(move || wake.notify_one())))
        {
            Ok(events) => break events,
            Err(error) if error.code == ErrorCode::Busy && Instant::now() < until => {
                tokio::select! {
                    () = lease.wait_for_revocation() => return Err(anyhow!("PTY output revoked before Ready")),
                    () = tokio::time::sleep(Duration::from_millis(1)) => {}
                }
            }
            Err(_) => return Err(anyhow!("PTY metadata subscription unavailable")),
        }
    };
    let initial = state
        .pty
        .read_limit_for_origin(
            &lease.workspace,
            &lease.service,
            lease.terminal,
            lease.cursor,
            0,
            Some(lease.origin),
        )
        .map_err(|_| anyhow!("PTY output source unavailable"))?;
    let cursor = lease.cursor.max(initial.first);
    let progress = Arc::new(Mutex::new(Progress {
        generation: 1,
        sent: cursor,
        consumed: cursor,
        closed: false,
        invalid: false,
        input_sequence: 0,
        input_pending: false,
        input_result: None,
    }));
    crate::logging::client_connected(Lane::PtyOutput);
    let result = {
        // Both directions belong to this peer task; credit and input can still
        // arrive while the writer awaits socket space. No detached reader.
        let reading = receive(&mut reader, state, lease, &progress);
        let writing = pump(
            &mut writer,
            state,
            lease,
            &progress,
            &mut events,
            initial,
            cursor,
        );
        tokio::pin!(reading, writing);
        tokio::select! {
            invalid = &mut reading => {
                // Invalid input may still get a protocol error, but EOF
                // tears down an in-flight write without waiting for it.
                if invalid { writing.await } else { Ok(()) }
            }
            result = &mut writing => result,
        }
    };
    let result = match result {
        Err(error)
            if lease.revoked() && matches!(error.downcast_ref(), Some(TransportError::Closed)) =>
        {
            Ok(())
        }
        result => result,
    };
    if result.is_ok() {
        crate::logging::client_disconnected(Lane::PtyOutput, "end_of_stream");
    }
    result
}
async fn receive(
    reader: &mut UnixHalf,
    state: &DaemonState,
    lease: &OutputLease,
    progress: &Arc<Mutex<Progress>>,
) -> bool {
    while let Ok(frame) = reader.receive().await {
        tokio::task::consume_budget().await;
        let message = OutputMessage::decode(&frame);
        if let Ok(OutputMessage::InputData { sequence, bytes }) = message {
            {
                let mut p = progress.lock_or_recover();
                if p.input_pending || p.input_sequence.checked_add(1) != Some(sequence) {
                    p.invalid = true;
                    break;
                }
                p.input_sequence = sequence;
                p.input_pending = true;
            }
            let completed = progress.clone();
            let wake = lease.signal.clone();
            let mut completion = Some(WriteCompletion::new(move |result| {
                completed.lock_or_recover().input_result = Some((sequence, result));
                wake.notify_one();
            }));
            if !state.outputs.admit_input(lease, || {
                state.pty.write_observed_for_origin(
                    &lease.workspace,
                    &lease.service,
                    lease.terminal,
                    bytes,
                    Some(lease.origin),
                    completion.take().expect("original input completion"),
                );
            }) {
                completion
                    .expect("refused input completion")
                    .finish(InputResult::NotAdmitted);
            }
            continue;
        }
        {
            let mut p = progress.lock_or_recover();
            match message {
                Ok(OutputMessage::Consumed { generation, .. }) if generation < p.generation => {
                    continue;
                }
                Ok(OutputMessage::Consumed { generation, next })
                    if generation == p.generation && next >= p.consumed && next <= p.sent =>
                {
                    p.consumed = next;
                }
                _ => {
                    p.invalid = true;
                    break;
                }
            }
        }
        lease.signal.notify_one();
    }
    let invalid = {
        let mut progress = progress.lock_or_recover();
        progress.closed = true;
        progress.invalid
    };
    lease.signal.notify_one();
    invalid
}

async fn pump(
    lane: &mut UnixHalf,
    state: &DaemonState,
    lease: &OutputLease,
    progress: &Mutex<Progress>,
    events: &mut SnapshotSubscription,
    initial: WirePtyOutput,
    mut cursor: u64,
) -> Result<()> {
    if lease.revoked() {
        send(lane, lease, OutputMessage::Error(OutputErrorCode::Revoked)).await?;
        return Ok(());
    }
    let mapping = state
        .pty
        .mapping(&lease.workspace, &lease.service, lease.terminal)
        .map_err(|_| anyhow!("PTY unavailable"))?;
    send(
        lane,
        lease,
        OutputMessage::Ready {
            stream: lease.terminal,
            generation: 1,
            first: initial.first,
            next: mapping.next,
            cursor,
            window: OUTPUT_WINDOW_BYTES,
            prelude: if cursor == initial.first {
                initial.replay_prelude
            } else {
                Vec::new()
            },
        },
    )
    .await?;
    let mut metadata = Vec::new();
    let mut ended = false;
    let mut metadata_closed = false;
    loop {
        tokio::task::consume_budget().await;
        if lease.revoked() {
            send(lane, lease, OutputMessage::Error(OutputErrorCode::Revoked)).await?;
            return Ok(());
        }
        let (closed, invalid, generation, available, input_result) = {
            let mut p = progress.lock_or_recover();
            let result = p.input_result.take();
            (
                p.closed,
                p.invalid,
                p.generation,
                (OUTPUT_WINDOW_BYTES as u64).saturating_sub(p.sent - p.consumed) as usize,
                result,
            )
        };
        if closed {
            if invalid {
                send(
                    lane,
                    lease,
                    OutputMessage::Error(OutputErrorCode::InvalidCursor),
                )
                .await?;
            }
            return Ok(());
        }
        // Input completion is never gated by parser-consumed output credit.
        if let Some((sequence, result)) = input_result {
            send(lane, lease, OutputMessage::InputResult { sequence, result }).await?;
            progress.lock_or_recover().input_pending = false;
        }
        let mut retry_metadata = false;
        while !metadata_closed {
            match events.subscription.try_poll() {
                Ok(SubscriptionPoll::Event(_)) => tokio::task::consume_budget().await,
                Ok(SubscriptionPoll::Empty) => break,
                Ok(SubscriptionPoll::ResyncRequired { .. }) => {
                    let wake = lease.signal.clone();
                    match lease
                        .backend
                        .snapshot_subscribe(Vec::new(), Some(Arc::new(move || wake.notify_one())))
                    {
                        Ok(subscription) => *events = subscription,
                        Err(error) if error.code == ErrorCode::Busy => retry_metadata = true,
                        Err(_) => return Err(anyhow!("PTY metadata resync unavailable")),
                    }
                    break;
                }
                Ok(SubscriptionPoll::Closed) => {
                    metadata_closed = true;
                    break;
                }
                Err(error) if error.code == ErrorCode::Busy => {
                    retry_metadata = true;
                    break;
                }
                Err(_) => return Err(anyhow!("PTY metadata subscription unavailable")),
            }
        }
        let output = state
            .pty
            .read_limit_for_origin(
                &lease.workspace,
                &lease.service,
                lease.terminal,
                cursor,
                available.min(16 << 10),
                Some(lease.origin),
            )
            .map_err(|_| anyhow!("PTY output source unavailable"))?;
        let new_metadata = serde_json::to_vec(&WirePtyOutputMetadata {
            schema: WIRE_SCHEMA_VERSION,
            status: output.status.clone(),
            program_status: if lease.program_status {
                output.program_status
            } else {
                None
            },
            agent: output.agent,
            focus_owned: output.focus_owned,
            size: output.size,
        })?;
        if new_metadata != metadata {
            send(lane, lease, OutputMessage::Metadata(new_metadata.clone())).await?;
            metadata = new_metadata;
        }
        if output.gap {
            let generation = generation
                .checked_add(1)
                .ok_or_else(|| anyhow!("output generation exhausted"))?;
            let from = cursor;
            cursor = output.first;
            {
                let mut p = progress.lock_or_recover();
                p.generation = generation;
                p.sent = cursor;
                p.consumed = cursor;
            }
            send(
                lane,
                lease,
                OutputMessage::Gap {
                    generation,
                    from,
                    next: cursor,
                    prelude: output.replay_prelude,
                },
            )
            .await?;
            continue;
        }
        if !ended && !output.bytes.is_empty() {
            let offset = cursor;
            cursor = output.next;
            // Publish before send: a fast parsed ACK must see its sent bound.
            progress.lock_or_recover().sent = cursor;
            send(
                lane,
                lease,
                OutputMessage::Data {
                    generation,
                    offset,
                    bytes: output.bytes,
                },
            )
            .await?;
            continue;
        }
        if !ended
            && matches!(
                output.status,
                WirePtyStatus::Exited { .. } | WirePtyStatus::Failed { .. }
            )
        {
            let mapping = state
                .pty
                .mapping(&lease.workspace, &lease.service, lease.terminal)
                .map_err(|_| anyhow!("PTY unavailable"))?;
            if cursor == mapping.next {
                send(
                    lane,
                    lease,
                    OutputMessage::End {
                        generation,
                        next: cursor,
                    },
                )
                .await?;
                ended = true;
            }
        }
        // Append, credit, service reducer and revocation all use this coalesced
        // signal. Registering precedes snapshots, so no byte/status wake is lost.
        if retry_metadata {
            tokio::select! {
                () = lease.signal.notified() => {},
                () = tokio::time::sleep(Duration::from_millis(1)) => {},
            }
        } else {
            lease.signal.notified().await;
        }
    }
}

async fn send(lane: &mut UnixHalf, lease: &OutputLease, message: OutputMessage) -> Result<()> {
    let revoked_notice = matches!(message, OutputMessage::Error(OutputErrorCode::Revoked));
    let frame = message
        .encode()
        .map_err(|_| anyhow!("invalid PTY output message"))?;
    if revoked_notice {
        // Best effort when immediately writable; never await socket space.
        tokio::select! {
            biased;
            result = lane.send(&frame, FRAME_WRITE_TIMEOUT) => result?,
            () = lease.wait_for_revocation() => return Err(TransportError::Closed.into()),
        }
    } else {
        tokio::select! {
            biased;
            () = lease.wait_for_revocation() => return Err(TransportError::Closed.into()),
            result = lane.send(&frame, FRAME_WRITE_TIMEOUT) => result?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{os::unix::net::UnixStream, time::Duration};

    use morino_api::{BackendId, WorkspaceKey};
    use morino_domain::workspace::WorkspaceId;
    use morino_protocol::OutputGrant;
    use morino_test_support::backend::ControlledBackend;
    use morino_transport::{DuplexTransport, UnixTransport};

    use super::*;
    use crate::backend::state::pty_output::OutputRegistry;

    #[tokio::test]
    async fn origin_release_interrupts_a_write_to_a_stalled_pty_socket() {
        let workspace = WorkspaceKey {
            backend: BackendId::parse("pty-pump-test").unwrap(),
            workspace: WorkspaceId::new(),
        };
        let outputs = OutputRegistry::default();
        outputs.register(1);
        let backend = ControlledBackend::for_workspace(8, workspace.clone()).handle();
        let grant = outputs
            .issue(1, (1, 1), workspace, backend, 7, (0, false))
            .unwrap();
        let lease = outputs.redeem(&OutputGrant(grant.grant)).unwrap();

        let (server, _stalled) = UnixStream::pair().unwrap();
        let mut lane = UnixTransport::from_stream(server)
            .into_lane(Duration::from_secs(1))
            .unwrap();
        // Fill the kernel send buffer while the peer holds its descriptor open.
        let data = [0; 16 * 1024];
        loop {
            match lane.writer.send_from(&data, 0) {
                Err(TransportError::Backpressure) => break,
                other => assert!(matches!(other, Ok(n) if n > 0), "{other:?}"),
            }
        }
        let mut writer = UnixHalf::new(lane.writer).unwrap();
        let sending = send(
            &mut writer,
            &lease,
            OutputMessage::Data {
                generation: 1,
                offset: 0,
                bytes: data.to_vec(),
            },
        );
        tokio::pin!(sending);
        assert!(
            tokio::time::timeout(Duration::from_millis(25), &mut sending)
                .await
                .is_err()
        );
        outputs.release_origin(1);
        let result = tokio::time::timeout(Duration::from_secs(1), &mut sending)
            .await
            .expect("revocation must not wait for the socket deadline");
        assert!(matches!(
            result.unwrap_err().downcast_ref(),
            Some(TransportError::Closed)
        ));
    }
}
