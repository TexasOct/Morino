use std::{
    io::{self, Read},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Instant,
};
#[cfg(not(unix))]
use std::{
    process::{ChildStderr, ChildStdin, ChildStdout},
    sync::mpsc::{Receiver, RecvTimeoutError},
    thread::{self, JoinHandle},
};

use octarium_domain::SessionId;
use serde_json::Value;

#[cfg(not(unix))]
use super::super::transport::{send_charged_until_reaped, send_until_reaped, write_command};
#[cfg(unix)]
use super::super::transport::{send_charged_until_reaped_async, send_until_reaped_async};
use super::{
    super::transport::{count_decoder_tail, count_stderr_records},
    EventSender, RuntimeEvent, RuntimeEventKind, WORKER_POLL_INTERVAL, WorkerHandle, spawn_task,
};
use crate::protocol::{FrameResult, JsonlDecoder};

pub(super) fn command_has_images(command: &Value) -> bool {
    matches!(
        command.get("type").and_then(Value::as_str),
        Some("prompt" | "steer" | "follow_up")
    ) && command
        .get("images")
        .and_then(Value::as_array)
        .is_some_and(|images| !images.is_empty())
}

/// Maximum original bytes retained for one physical stderr line, excluding LF.
const MAX_STDERR_LINE_BYTES: usize = 64 * 1024;
/// Upper bound on 8 KiB reads drained after the child PID is reaped (512 KiB).
/// Prevents an inherited pipe held open by a noisy descendant process from
/// pinning `io_finished() == false` forever while draining buffered Pi output.
const MAX_POST_REAP_READS: usize = 64;

/// Fixed replacement for a stderr line that exceeded the per-line cap.
const STDERR_LINE_TOO_LONG: &str = "Pi RPC stderr line exceeded 65536 bytes";

/// Identity and queue handles shared by a runtime's pipe threads.
#[derive(Clone)]
pub(super) struct PipeContext {
    pub(super) reaped: Arc<AtomicBool>,
    pub(super) events: EventSender,
    pub(super) session_id: SessionId,
    pub(super) generation: u64,
    pub(super) image_records: Arc<AtomicBool>,
    pub(super) dropped_output: Arc<AtomicUsize>,
}

/// Serialize commands onto Pi's stdin until the sender closes or the process is
/// reaped.
#[cfg(not(unix))]
pub(super) fn spawn_writer(
    mut stdin: ChildStdin,
    command_rx: Receiver<Value>,
    context: PipeContext,
) -> WorkerHandle {
    WorkerHandle::Thread(spawn_writer_thread(stdin, command_rx, context))
}

#[cfg(not(unix))]
fn spawn_writer_thread(
    mut stdin: ChildStdin,
    command_rx: Receiver<Value>,
    context: PipeContext,
) -> JoinHandle<()> {
    let PipeContext {
        reaped,
        events,
        session_id,
        generation,
        image_records,
        ..
    } = context;
    thread::spawn(move || {
        loop {
            let command = match command_rx.recv_timeout(WORKER_POLL_INTERVAL) {
                Ok(command) => command,
                Err(RecvTimeoutError::Timeout) if !reaped.load(Ordering::Acquire) => {
                    continue;
                }
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            };
            if reaped.load(Ordering::Acquire) {
                break;
            }
            if command_has_images(&command) {
                image_records.store(true, Ordering::Release);
            }
            let write_started = Instant::now();
            let safe_kind = crate::instrumentation::command_kind(
                command
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown"),
            );
            let write_context = events.logger.as_ref().map(|logger| {
                let mut context = events.producer.context(logger, &session_id.0, generation);
                let parent = logger
                    .reference(
                        octarium_logging::IdentityKind::RuntimeOwner,
                        None,
                        &events.producer.owner_key(),
                    )
                    .expect("bounded owner");
                if let Some(id) = command.get("id").and_then(Value::as_str).and_then(|id| {
                    logger.reference(
                        octarium_logging::IdentityKind::RpcRequest,
                        Some(&parent),
                        id,
                    )
                }) {
                    context =
                        context.with_reference(octarium_logging::IdentityKind::RpcRequest, id);
                }
                context
            });
            let result = serde_json::to_vec(&command).and_then(|mut bytes| {
                bytes.push(b'\n');
                write_command(&mut stdin, &bytes, &reaped).map_err(serde_json::Error::io)
            });
            if let (Some(logger), Some(context)) = (&events.logger, &write_context) {
                logger.emit(
                    if result.is_ok() {
                        &crate::instrumentation::COMMAND_WRITTEN
                    } else {
                        &crate::instrumentation::COMMAND_WRITE_FAILED
                    },
                    context,
                    |f| {
                        f.label("kind", safe_kind);
                        f.label("reason", if result.is_ok() { "none" } else { "io" });
                        f.unsigned(
                            "duration_ms",
                            write_started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                        );
                    },
                );
            }
            if let Err(error) = result {
                let observation = events
                    .producer
                    .observe(octarium_agent_protocol::ObservationOrigin::Synthetic);
                observation.trace(
                    events.logger.as_ref(),
                    &session_id.0,
                    generation,
                    "created",
                    "received",
                    ("unknown", "unknown"),
                );
                let _ = events.try_send(RuntimeEvent {
                    observation,
                    session_id: session_id.clone(),
                    generation,
                    kind: RuntimeEventKind::Stderr(format!(
                        "failed to write Pi RPC command: {error}"
                    )),
                });
                break;
            }
        }
    })
}

#[cfg(unix)]
struct PipeFd(std::fs::File);

#[cfg(unix)]
impl std::os::fd::AsRawFd for PipeFd {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.0.as_raw_fd()
    }
}

#[cfg(unix)]
async fn write_command_async(
    stdin: &mut tokio::io::unix::AsyncFd<PipeFd>,
    bytes: &[u8],
    reaped: &AtomicBool,
    reaped_rx: &mut tokio::sync::watch::Receiver<bool>,
) -> io::Result<()> {
    use std::io::Write as _;
    let mut remaining = bytes;
    while !remaining.is_empty() {
        if reaped.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Pi process exited",
            ));
        }
        let mut guard = tokio::select! {
            res = stdin.writable() => res?,
            _ = reaped_rx.changed() => continue,
        };
        let write_res = guard.try_io(|inner| (&inner.get_ref().0).write(remaining));
        drop(guard);
        match write_res {
            Err(_would_block) => continue,
            Ok(Ok(0)) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(Ok(n)) => remaining = &remaining[n..],
            Ok(Err(error)) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn spawn_writer_async(
    runtime: &tokio::runtime::Handle,
    stdin: std::os::fd::OwnedFd,
    mut command_rx: tokio::sync::mpsc::Receiver<Value>,
    context: PipeContext,
    mut reaped_rx: tokio::sync::watch::Receiver<bool>,
) -> io::Result<WorkerHandle> {
    let file = std::fs::File::from(stdin);
    // SAFETY: the pipe fd is owned here and lives as long as the AsyncFd.
    let mut async_stdin = unsafe {
        tokio::io::unix::AsyncFd::register_with_interest(
            PipeFd(file),
            tokio::io::Interest::WRITABLE,
        )
    }?;
    let PipeContext {
        reaped,
        events,
        session_id,
        generation,
        image_records,
        ..
    } = context;
    Ok(WorkerHandle::Task(spawn_task(runtime, async move {
        loop {
            let _ = *reaped_rx.borrow_and_update();
            if reaped.load(Ordering::Acquire) {
                break;
            }
            let command = tokio::select! {
                biased;
                _ = reaped_rx.changed() => continue,
                maybe = command_rx.recv() => match maybe {
                    Some(command) => command,
                    None => break,
                },
            };
            if reaped.load(Ordering::Acquire) {
                break;
            }
            if command_has_images(&command) {
                image_records.store(true, Ordering::Release);
            }
            let write_started = Instant::now();
            let safe_kind = crate::instrumentation::command_kind(
                command
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown"),
            );
            let write_context = events.logger.as_ref().map(|logger| {
                let mut context = events.producer.context(logger, &session_id.0, generation);
                let parent = logger
                    .reference(
                        octarium_logging::IdentityKind::RuntimeOwner,
                        None,
                        &events.producer.owner_key(),
                    )
                    .expect("bounded owner");
                if let Some(id) = command.get("id").and_then(Value::as_str).and_then(|id| {
                    logger.reference(
                        octarium_logging::IdentityKind::RpcRequest,
                        Some(&parent),
                        id,
                    )
                }) {
                    context =
                        context.with_reference(octarium_logging::IdentityKind::RpcRequest, id);
                }
                context
            });
            let result = serde_json::to_vec(&command).map(|mut bytes| {
                bytes.push(b'\n');
                bytes
            });
            let result = match result {
                Ok(bytes) => write_command_async(&mut async_stdin, &bytes, &reaped, &mut reaped_rx)
                    .await
                    .map_err(serde_json::Error::io),
                Err(error) => Err(error),
            };
            if let (Some(logger), Some(context)) = (&events.logger, &write_context) {
                logger.emit(
                    if result.is_ok() {
                        &crate::instrumentation::COMMAND_WRITTEN
                    } else {
                        &crate::instrumentation::COMMAND_WRITE_FAILED
                    },
                    context,
                    |f| {
                        f.label("kind", safe_kind);
                        f.label("reason", if result.is_ok() { "none" } else { "io" });
                        f.unsigned(
                            "duration_ms",
                            write_started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                        );
                    },
                );
            }
            if let Err(error) = result {
                let observation = events
                    .producer
                    .observe(octarium_agent_protocol::ObservationOrigin::Synthetic);
                observation.trace(
                    events.logger.as_ref(),
                    &session_id.0,
                    generation,
                    "created",
                    "received",
                    ("unknown", "unknown"),
                );
                let _ = events.try_send(RuntimeEvent {
                    observation,
                    session_id: session_id.clone(),
                    generation,
                    kind: RuntimeEventKind::Stderr(format!(
                        "failed to write Pi RPC command: {error}"
                    )),
                });
                break;
            }
        }
    })))
}

#[cfg(unix)]
pub(super) fn spawn_stdout_reader_async(
    runtime: &tokio::runtime::Handle,
    stdout: std::os::fd::OwnedFd,
    context: PipeContext,
    mut reaped_rx: tokio::sync::watch::Receiver<bool>,
) -> io::Result<WorkerHandle> {
    let file = std::fs::File::from(stdout);
    // SAFETY: the pipe fd is owned here and lives as long as the AsyncFd.
    let async_stdout = unsafe {
        tokio::io::unix::AsyncFd::register_with_interest(
            PipeFd(file),
            tokio::io::Interest::READABLE,
        )
    }?;
    let PipeContext {
        reaped,
        events,
        session_id,
        generation,
        image_records,
        dropped_output,
    } = context;
    Ok(WorkerHandle::Task(spawn_task(runtime, async move {
        let mut buffer = [0_u8; 8192];
        let mut decoder = JsonlDecoder::default();
        let mut waiting = false;
        let mut post_reap_reads: usize = 0;
        loop {
            let _ = *reaped_rx.borrow_and_update();
            let read_res = if waiting {
                if reaped.load(Ordering::Acquire) {
                    if !events.protects_generation(&session_id, generation) {
                        break;
                    }
                    tokio::select! {
                        res = async_stdout.readable() => match res {
                            Ok(mut guard) => {
                                let res = guard.try_io(|inner| (&inner.get_ref().0).read(&mut buffer));
                                drop(guard);
                                match res {
                                    Ok(io) => io,
                                    Err(_would_block) => continue,
                                }
                            }
                            Err(_) => break,
                        },
                        _ = tokio::time::sleep(WORKER_POLL_INTERVAL) => continue,
                    }
                } else {
                    tokio::select! {
                        res = async_stdout.readable() => match res {
                            Ok(mut guard) => {
                                let res = guard.try_io(|inner| (&inner.get_ref().0).read(&mut buffer));
                                drop(guard);
                                match res {
                                    Ok(io) => io,
                                    Err(_would_block) => continue,
                                }
                            }
                            Err(_) => break,
                        },
                        _ = reaped_rx.changed() => {
                            waiting = false;
                            continue;
                        }
                    }
                }
            } else {
                (&async_stdout.get_ref().0).read(&mut buffer)
            };
            match read_res {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if reaped.load(Ordering::Acquire)
                        && !events.protects_generation(&session_id, generation)
                    {
                        break;
                    }
                    waiting = true;
                }
                Ok(0) => break,
                Ok(read) => {
                    waiting = false;
                    if reaped.load(Ordering::Acquire)
                        && !events.protects_generation(&session_id, generation)
                    {
                        post_reap_reads = post_reap_reads.saturating_add(1);
                        if post_reap_reads >= MAX_POST_REAP_READS {
                            break;
                        }
                    }
                    if image_records.load(Ordering::Acquire) {
                        decoder.permit_image_records();
                    }
                    let frames = decoder.push_charged(&buffer[..read]);
                    let frame_count = frames.len();
                    for (index, (frame, source_bytes)) in frames.into_iter().enumerate() {
                        if let Some(logger) = &events.logger {
                            let invalid = match &frame {
                                FrameResult::Malformed { .. } => Some("malformed"),
                                FrameResult::Oversized => Some("oversized"),
                                _ => None,
                            };
                            if let Some(kind) = invalid {
                                let context =
                                    events.producer.context(logger, &session_id.0, generation);
                                let outcome = logger.emit(
                                    &crate::instrumentation::PROTOCOL_INVALID,
                                    &context,
                                    |f| {
                                        f.label("kind", kind);
                                        f.unsigned("count", 1);
                                        match &frame {
                                            FrameResult::Malformed { raw_bytes, .. } => {
                                                f.unsigned("size_bytes", *raw_bytes as u64);
                                            }
                                            FrameResult::Oversized => {
                                                f.unsigned(
                                                    "size_lower_bound_bytes",
                                                    decoder.max_record_bytes().saturating_add(1)
                                                        as u64,
                                                );
                                            }
                                            _ => {}
                                        }
                                    },
                                );
                                #[cfg(test)]
                                events.observe_emission(
                                    "runtime.protocol.invalid",
                                    context,
                                    outcome,
                                );
                                #[cfg(not(test))]
                                let _ = outcome;
                            }
                        }
                        let kind = match frame {
                            FrameResult::Record(record) => RuntimeEventKind::Record(record),
                            FrameResult::Malformed { line, error, .. } => {
                                RuntimeEventKind::MalformedRecord { line, error }
                            }
                            FrameResult::Oversized => RuntimeEventKind::Stderr(format!(
                                "Pi RPC record exceeded the {} MiB limit",
                                decoder.max_record_bytes() / (1024 * 1024)
                            )),
                        };
                        let bytes = match &kind {
                            RuntimeEventKind::Stderr(text) if source_bytes == 0 => text.len(),
                            _ => source_bytes,
                        };
                        if !send_charged_until_reaped_async(
                            &events,
                            &reaped,
                            RuntimeEvent {
                                observation: events
                                    .producer
                                    .observe(octarium_agent_protocol::ObservationOrigin::Stdout),
                                session_id: session_id.clone(),
                                generation,
                                kind,
                            },
                            bytes,
                        )
                        .await
                        {
                            if events.protects_generation(&session_id, generation) {
                                dropped_output.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            dropped_output.fetch_add(
                                frame_count - index + count_decoder_tail(&mut decoder),
                                Ordering::Relaxed,
                            );
                            return;
                        }
                    }
                }
                Err(error) => {
                    if !send_until_reaped_async(
                        &events,
                        &reaped,
                        RuntimeEvent {
                            observation: events
                                .producer
                                .observe(octarium_agent_protocol::ObservationOrigin::Stdout),
                            session_id: session_id.clone(),
                            generation,
                            kind: RuntimeEventKind::Stderr(format!(
                                "failed to read Pi RPC stdout: {error}"
                            )),
                        },
                    )
                    .await
                    {
                        dropped_output.fetch_add(1, Ordering::Relaxed);
                    }
                    break;
                }
            }
        }
        let tail_size = decoder.buffered_bytes();
        if let Some((frame, source_bytes)) = decoder.push_charged(b"\n").pop() {
            let delivered = match frame {
                FrameResult::Record(record) => {
                    send_charged_until_reaped_async(
                        &events,
                        &reaped,
                        RuntimeEvent {
                            observation: events
                                .producer
                                .observe(octarium_agent_protocol::ObservationOrigin::Stdout),
                            session_id,
                            generation,
                            kind: RuntimeEventKind::Record(record),
                        },
                        source_bytes,
                    )
                    .await
                }
                FrameResult::Malformed { .. } | FrameResult::Oversized => {
                    if let Some(logger) = &events.logger {
                        let context = events.producer.context(logger, &session_id.0, generation);
                        let outcome =
                            logger.emit(&crate::instrumentation::PROTOCOL_INVALID, &context, |f| {
                                f.label("kind", "unterminated");
                                f.unsigned("count", 1);
                                f.unsigned("size_bytes", tail_size as u64);
                            });
                        #[cfg(test)]
                        events.observe_emission("runtime.protocol.invalid", context, outcome);
                        #[cfg(not(test))]
                        let _ = outcome;
                    }
                    false
                }
            };
            if !delivered {
                dropped_output.fetch_add(1, Ordering::Relaxed);
            }
        }
    })))
}

#[cfg(unix)]
pub(super) fn spawn_stderr_reader_async(
    runtime: &tokio::runtime::Handle,
    stderr: std::os::fd::OwnedFd,
    context: PipeContext,
    mut reaped_rx: tokio::sync::watch::Receiver<bool>,
) -> io::Result<WorkerHandle> {
    let file = std::fs::File::from(stderr);
    // SAFETY: the pipe fd is owned here and lives as long as the AsyncFd.
    let async_stderr = unsafe {
        tokio::io::unix::AsyncFd::register_with_interest(
            PipeFd(file),
            tokio::io::Interest::READABLE,
        )
    }?;
    let PipeContext {
        reaped,
        events,
        session_id,
        generation,
        dropped_output,
        ..
    } = context;
    Ok(WorkerHandle::Task(spawn_task(runtime, async move {
        let send_stderr = |line: String| {
            send_until_reaped_async(
                &events,
                &reaped,
                RuntimeEvent {
                    observation: events
                        .producer
                        .observe(octarium_agent_protocol::ObservationOrigin::Synthetic),
                    session_id: session_id.clone(),
                    generation,
                    kind: RuntimeEventKind::Stderr(line),
                },
            )
        };
        let mut buffer = [0_u8; 8192];
        let mut partial = Vec::new();
        let mut discarding = false;
        let mut read_error = None;
        let mut waiting = false;
        let mut post_reap_reads: usize = 0;
        loop {
            let _ = *reaped_rx.borrow_and_update();
            let read_res = if waiting {
                if reaped.load(Ordering::Acquire) {
                    break;
                }
                tokio::select! {
                    res = async_stderr.readable() => match res {
                        Ok(mut guard) => {
                            let res = guard.try_io(|inner| (&inner.get_ref().0).read(&mut buffer));
                            drop(guard);
                            match res {
                                Ok(io) => io,
                                Err(_would_block) => continue,
                            }
                        }
                        Err(_) => break,
                    },
                    _ = reaped_rx.changed() => {
                        waiting = false;
                        continue;
                    }
                }
            } else {
                (&async_stderr.get_ref().0).read(&mut buffer)
            };
            match read_res {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if reaped.load(Ordering::Acquire) {
                        break;
                    }
                    waiting = true;
                }
                Ok(0) => break,
                Ok(n) => {
                    waiting = false;
                    if reaped.load(Ordering::Acquire) {
                        post_reap_reads = post_reap_reads.saturating_add(1);
                        if post_reap_reads >= MAX_POST_REAP_READS {
                            break;
                        }
                    }
                    for (index, &byte) in buffer[..n].iter().enumerate() {
                        if byte == b'\n' {
                            let line = if discarding {
                                discarding = false;
                                STDERR_LINE_TOO_LONG.to_owned()
                            } else {
                                let line = String::from_utf8_lossy(&partial)
                                    .trim_end_matches('\r')
                                    .to_owned();
                                partial.clear();
                                line
                            };
                            if !send_stderr(line).await {
                                let remaining = count_stderr_records(&buffer[index + 1..n]);
                                dropped_output.fetch_add(1 + remaining, Ordering::Relaxed);
                                return;
                            }
                        } else if discarding {
                        } else if partial.len() >= MAX_STDERR_LINE_BYTES {
                            partial = Vec::new();
                            discarding = true;
                        } else {
                            partial.push(byte);
                        }
                    }
                }
                Err(error) => {
                    read_error = Some(error);
                    break;
                }
            }
        }
        let tail = if discarding {
            Some(STDERR_LINE_TOO_LONG.to_owned())
        } else if partial.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(&partial).to_string())
        };
        if let Some(tail) = tail
            && !send_stderr(tail).await
        {
            dropped_output.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if let Some(error) = read_error
            && !send_stderr(format!("failed to read Pi RPC stderr: {error}")).await
        {
            dropped_output.fetch_add(1, Ordering::Relaxed);
        }
    })))
}

/// Decode Pi's stdout JSONL frames into runtime events.
#[cfg(not(unix))]
pub(super) fn spawn_stdout_reader(mut stdout: ChildStdout, context: PipeContext) -> WorkerHandle {
    WorkerHandle::Thread(spawn_stdout_reader_thread(stdout, context))
}

#[cfg(not(unix))]
fn spawn_stdout_reader_thread(mut stdout: ChildStdout, context: PipeContext) -> JoinHandle<()> {
    let PipeContext {
        reaped,
        events,
        session_id,
        generation,
        image_records,
        dropped_output,
    } = context;
    thread::spawn(move || {
        let mut buffer = [0_u8; 8192];
        let mut decoder = JsonlDecoder::default();
        let mut post_reap_reads: usize = 0;
        loop {
            match stdout.read(&mut buffer) {
                Ok(0) => break,
                #[cfg(unix)]
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if reaped.load(Ordering::Acquire)
                        && !events.protects_generation(&session_id, generation)
                    {
                        break;
                    }
                    thread::sleep(WORKER_POLL_INTERVAL);
                }
                Ok(read) => {
                    if reaped.load(Ordering::Acquire)
                        && !events.protects_generation(&session_id, generation)
                    {
                        post_reap_reads = post_reap_reads.saturating_add(1);
                        if post_reap_reads >= MAX_POST_REAP_READS {
                            break;
                        }
                    }
                    if image_records.load(Ordering::Acquire) {
                        decoder.permit_image_records();
                    }
                    let frames = decoder.push_charged(&buffer[..read]);
                    let frame_count = frames.len();
                    for (index, (frame, source_bytes)) in frames.into_iter().enumerate() {
                        if let Some(logger) = &events.logger {
                            let invalid = match &frame {
                                FrameResult::Malformed { .. } => Some("malformed"),
                                FrameResult::Oversized => Some("oversized"),
                                _ => None,
                            };
                            if let Some(kind) = invalid {
                                let context =
                                    events.producer.context(logger, &session_id.0, generation);
                                let outcome = logger.emit(
                                    &crate::instrumentation::PROTOCOL_INVALID,
                                    &context,
                                    |f| {
                                        f.label("kind", kind);
                                        f.unsigned("count", 1);
                                        match &frame {
                                            FrameResult::Malformed { raw_bytes, .. } => {
                                                f.unsigned("size_bytes", *raw_bytes as u64);
                                            }
                                            FrameResult::Oversized => {
                                                f.unsigned(
                                                    "size_lower_bound_bytes",
                                                    decoder.max_record_bytes().saturating_add(1)
                                                        as u64,
                                                );
                                            }
                                            _ => {}
                                        }
                                    },
                                );
                                #[cfg(test)]
                                events.observe_emission(
                                    "runtime.protocol.invalid",
                                    context,
                                    outcome,
                                );
                                #[cfg(not(test))]
                                let _ = outcome;
                            }
                        }
                        let kind = match frame {
                            FrameResult::Record(record) => RuntimeEventKind::Record(record),
                            FrameResult::Malformed { line, error, .. } => {
                                RuntimeEventKind::MalformedRecord { line, error }
                            }
                            FrameResult::Oversized => RuntimeEventKind::Stderr(format!(
                                "Pi RPC record exceeded the {} MiB limit",
                                decoder.max_record_bytes() / (1024 * 1024)
                            )),
                        };
                        // A decoded record is charged the source bytes that
                        // produced it. An oversized record has no retained
                        // payload, so its admission is charged the diagnostic
                        // text it actually queues.
                        let bytes = match &kind {
                            RuntimeEventKind::Stderr(text) if source_bytes == 0 => text.len(),
                            _ => source_bytes,
                        };
                        if !send_charged_until_reaped(
                            &events,
                            &reaped,
                            RuntimeEvent {
                                observation: events
                                    .producer
                                    .observe(octarium_agent_protocol::ObservationOrigin::Stdout),
                                session_id: session_id.clone(),
                                generation,
                                kind,
                            },
                            bytes,
                        ) {
                            if events.protects_generation(&session_id, generation) {
                                // A dropped non-response must not discard a
                                // following response in this decoded chunk.
                                // Protected responses themselves backpressure.
                                dropped_output.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            dropped_output.fetch_add(
                                frame_count - index + count_decoder_tail(&mut decoder),
                                Ordering::Relaxed,
                            );
                            return;
                        }
                    }
                }
                Err(error) => {
                    if !send_until_reaped(
                        &events,
                        &reaped,
                        RuntimeEvent {
                            observation: events
                                .producer
                                .observe(octarium_agent_protocol::ObservationOrigin::Stdout),
                            session_id: session_id.clone(),
                            generation,
                            kind: RuntimeEventKind::Stderr(format!(
                                "failed to read Pi RPC stdout: {error}"
                            )),
                        },
                    ) {
                        dropped_output.fetch_add(1, Ordering::Relaxed);
                    }
                    break;
                }
            }
        }
        // Only a valid JSON value may become an event without its final
        // LF. Invalid/partial input is accounted for, never synthesized
        // into a malformed protocol frame.
        let tail_size = decoder.buffered_bytes();
        if let Some((frame, source_bytes)) = decoder.push_charged(b"\n").pop() {
            let delivered = match frame {
                FrameResult::Record(record) => send_charged_until_reaped(
                    &events,
                    &reaped,
                    RuntimeEvent {
                        observation: events
                            .producer
                            .observe(octarium_agent_protocol::ObservationOrigin::Stdout),
                        session_id,
                        generation,
                        kind: RuntimeEventKind::Record(record),
                    },
                    source_bytes,
                ),
                FrameResult::Malformed { .. } | FrameResult::Oversized => {
                    if let Some(logger) = &events.logger {
                        let context = events.producer.context(logger, &session_id.0, generation);
                        let outcome =
                            logger.emit(&crate::instrumentation::PROTOCOL_INVALID, &context, |f| {
                                f.label("kind", "unterminated");
                                f.unsigned("count", 1);
                                f.unsigned("size_bytes", tail_size as u64);
                            });
                        #[cfg(test)]
                        events.observe_emission("runtime.protocol.invalid", context, outcome);
                        #[cfg(not(test))]
                        let _ = outcome;
                    }
                    false
                }
            };
            if !delivered {
                dropped_output.fetch_add(1, Ordering::Relaxed);
            }
        }
    })
}

/// Forward Pi's stderr lines as diagnostic events.
#[cfg(not(unix))]
pub(super) fn spawn_stderr_reader(mut stderr: ChildStderr, context: PipeContext) -> WorkerHandle {
    WorkerHandle::Thread(spawn_stderr_reader_thread(stderr, context))
}

#[cfg(not(unix))]
fn spawn_stderr_reader_thread(mut stderr: ChildStderr, context: PipeContext) -> JoinHandle<()> {
    let PipeContext {
        reaped,
        events,
        session_id,
        generation,
        dropped_output,
        ..
    } = context;
    thread::spawn(move || {
        let send_stderr = |line: String| {
            send_until_reaped(
                &events,
                &reaped,
                RuntimeEvent {
                    observation: events
                        .producer
                        .observe(octarium_agent_protocol::ObservationOrigin::Synthetic),
                    session_id: session_id.clone(),
                    generation,
                    kind: RuntimeEventKind::Stderr(line),
                },
            )
        };
        let mut buffer = [0_u8; 8192];
        let mut partial = Vec::new();
        let mut discarding = false;
        let mut read_error = None;
        let mut post_reap_reads: usize = 0;
        loop {
            match stderr.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    if reaped.load(Ordering::Acquire) {
                        post_reap_reads = post_reap_reads.saturating_add(1);
                        if post_reap_reads >= MAX_POST_REAP_READS {
                            break;
                        }
                    }
                    for (index, &byte) in buffer[..n].iter().enumerate() {
                        if byte == b'\n' {
                            let line = if discarding {
                                discarding = false;
                                STDERR_LINE_TOO_LONG.to_owned()
                            } else {
                                let line = String::from_utf8_lossy(&partial)
                                    .trim_end_matches('\r')
                                    .to_owned();
                                partial.clear();
                                line
                            };
                            if !send_stderr(line) {
                                let remaining = count_stderr_records(&buffer[index + 1..n]);
                                dropped_output.fetch_add(1 + remaining, Ordering::Relaxed);
                                return;
                            }
                        } else if discarding {
                            // Discard the rest of the line before reporting it.
                        } else if partial.len() >= MAX_STDERR_LINE_BYTES {
                            partial = Vec::new();
                            discarding = true;
                        } else {
                            partial.push(byte);
                        }
                    }
                }
                #[cfg(unix)]
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if reaped.load(Ordering::Acquire) {
                        break;
                    }
                    thread::sleep(WORKER_POLL_INTERVAL);
                }
                Err(error) => {
                    read_error = Some(error);
                    break;
                }
            }
        }
        let tail = if discarding {
            Some(STDERR_LINE_TOO_LONG.to_owned())
        } else if partial.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(&partial).to_string())
        };
        if let Some(tail) = tail
            && !send_stderr(tail)
        {
            dropped_output.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if let Some(error) = read_error
            && !send_stderr(format!("failed to read Pi RPC stderr: {error}"))
        {
            dropped_output.fetch_add(1, Ordering::Relaxed);
        }
    })
}
