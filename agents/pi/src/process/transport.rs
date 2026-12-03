#[cfg(unix)]
use std::os::fd::AsFd;
use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
};
#[cfg(not(unix))]
use std::{io::Write, thread};

use super::supervisor::{EventSender, RuntimeEvent};
use crate::pi::protocol::JsonlDecoder;

#[cfg(unix)]
pub(super) fn set_nonblocking(pipe: &impl AsFd) -> io::Result<()> {
    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    let flags = fcntl(pipe, FcntlArg::F_GETFL).map_err(os_error)?;
    fcntl(
        pipe,
        FcntlArg::F_SETFL(OFlag::from_bits_truncate(flags) | OFlag::O_NONBLOCK),
    )
    .map_err(os_error)?;
    Ok(())
}
fn os_error(error: nix::errno::Errno) -> io::Error {
    io::Error::from_raw_os_error(error as i32)
}

/// Apply backpressure while Pi runs. Once the PID is reaped, abandon an
/// undeliverable tail rather than leaving a reader blocked indefinitely.
///
/// The wait is on the queue itself: as soon as the consumer frees a slot the
/// producer is woken, so delivery no longer costs a fixed retry interval. The
/// abort predicate keeps the post-reap guarantee that a reader cannot hang.
/// Events without a retained wire payload are charged by the diagnostic text
/// they carry; stdout frames use [`send_charged_until_reaped`] with the source
/// size their producer measured.
#[cfg(any(not(unix), test))]
pub(super) fn send_until_reaped(
    sender: &EventSender,
    reaped: &AtomicBool,
    event: RuntimeEvent,
) -> bool {
    let bytes = event.diagnostic_bytes();
    send_charged_until_reaped(sender, reaped, event, bytes)
}

#[cfg(unix)]
pub(super) async fn send_until_reaped_async(
    sender: &EventSender,
    reaped: &AtomicBool,
    event: RuntimeEvent,
) -> bool {
    let bytes = event.diagnostic_bytes();
    send_charged_until_reaped_async(sender, reaped, event, bytes).await
}

/// Enqueue `event` with an explicit residency charge.
///
/// A record's charge is the wire size that produced it, which can exceed the
/// retained payload; the diagnostic bytes of an oversized record are charged as
/// the notice that is actually queued.
#[cfg(any(not(unix), test))]
pub(super) fn send_charged_until_reaped(
    sender: &EventSender,
    reaped: &AtomicBool,
    event: RuntimeEvent,
    bytes: usize,
) -> bool {
    event.observation.trace(
        sender.logger(),
        &event.session_id.0,
        event.generation,
        if event.observation.is_stdout() {
            "decoded"
        } else {
            "created"
        },
        "received",
        ("unknown", "unknown"),
    );
    sender.send_blocking(event, bytes, |event| {
        reaped.load(Ordering::Acquire) && !sender.protects_response(event)
    })
}

#[cfg(unix)]
pub(super) async fn send_charged_until_reaped_async(
    sender: &EventSender,
    reaped: &AtomicBool,
    event: RuntimeEvent,
    bytes: usize,
) -> bool {
    event.observation.trace(
        sender.logger(),
        &event.session_id.0,
        event.generation,
        if event.observation.is_stdout() {
            "decoded"
        } else {
            "created"
        },
        "received",
        ("unknown", "unknown"),
    );
    sender
        .send_async(event, bytes, |event| {
            reaped.load(Ordering::Acquire) && !sender.protects_response(event)
        })
        .await
}

/// A synthetic delimiter reveals whether stdout ended with a buffered line.
/// It is only used for accounting after delivery of earlier frames fails;
/// incomplete JSON must never be delivered as a fabricated malformed frame.
/// An already-reported oversized line produces nothing in discard mode.
pub(super) fn count_decoder_tail(decoder: &mut JsonlDecoder) -> usize {
    decoder.push(b"\n").len()
}

/// Count complete lines and a nonempty trailing partial line in a bounded stderr chunk.
pub(super) fn count_stderr_records(bytes: &[u8]) -> usize {
    let complete = bytes.iter().filter(|&&byte| byte == b'\n').count();
    complete + usize::from(!bytes.is_empty() && bytes.last() != Some(&b'\n'))
}

#[cfg(not(unix))]
pub(super) fn write_command(
    stdin: &mut impl Write,
    bytes: &[u8],
    reaped: &AtomicBool,
) -> io::Result<()> {
    let mut remaining = bytes;
    while !remaining.is_empty() {
        if reaped.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Pi process exited",
            ));
        }
        match stdin.write(remaining) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => remaining = &remaining[n..],
            #[cfg(unix)]
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(super::supervisor::WORKER_POLL_INTERVAL);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
