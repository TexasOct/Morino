//! Bounded parser turn for one terminal.
//!
//! Reads daemon output, parses it in bounded chunks, forwards parser replies and
//! attempts one close. No read is retried and no parser work runs on the UI
//! thread.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use alacritty_terminal::{Term, grid::Dimensions, vte::ansi::Processor};
use morino_domain::workspace::WorkspaceTerminalId;
use morino_sync::PoisonExt;
use tokio::sync::mpsc::{
    self, Sender,
    error::{TryRecvError, TrySendError},
};

use super::{
    EXITED_TURN, INPUT_QUEUE, READ_LIMIT, ReplySink, State, TURN, TerminalEvents, WRITE_LIMIT,
    bounded,
    color_scheme::{ColorSchemeEvent, ColorSchemeScanner, mode_report, scheme_report},
    control::Input,
    terminal_config,
};
use crate::{
    capture::Capture,
    controller::{operation::Completion, wait::Wait},
    palette::is_dark_rgb,
    pty::{Pty, PtyStatus},
};

pub(super) struct Parts<'a> {
    pub(super) state: &'a Arc<State>,
    pub(super) terminal: &'a WorkspaceTerminalId,
    pub(super) term: &'a Arc<Mutex<Term<TerminalEvents>>>,
    pub(super) replies: &'a Arc<Mutex<Vec<u8>>>,
    pub(super) detached: &'a Arc<AtomicBool>,
    pub(super) readiness: Wait,
    pub(super) clear: mpsc::Receiver<Completion>,
    pub(super) receive: Option<mpsc::Receiver<Input>>,
    pub(super) writer: Option<Sender<Input>>,
}

/// Returns `Ok` when the observation ended (detached, exited, or closed).
pub(super) fn run(remote: &dyn Pty, parts: Parts<'_>) -> Result<(), String> {
    let Parts {
        state,
        terminal,
        term,
        replies,
        detached,
        readiness,
        mut clear,
        mut receive,
        writer,
    } = parts;
    let mut parser: Processor = Processor::new();
    // Image protocols are consumed before the parser: sixel, kitty and iTerm2
    // payloads are not text and must never reach the grid.
    let mut capture = Capture::new();
    let mut color_scheme = ColorSchemeScanner::default();
    // Only live parser reservations belong in the version-specific estimate.
    struct ParserPresence<'a>(&'a State);
    impl Drop for ParserPresence<'_> {
        fn drop(&mut self) {
            self.0.parser_present.store(false, Ordering::Relaxed);
            self.0.sync_pending.store(0, Ordering::Relaxed);
        }
    }
    state.parser_present.store(true, Ordering::Relaxed);
    let _presence = ParserPresence(state);
    let mut cursor = remote.mapped_cursor();
    let mut fresh_parser = true;
    let mut eof = None;
    let mut barrier_sent = false;
    let mut snapshot_since: Option<Instant> = None;
    loop {
        if crate::memory::enabled() {
            state
                .sync_pending
                .store(parser.sync_bytes_count(), Ordering::Relaxed);
        }
        if detached.load(Ordering::Acquire) {
            return Ok(());
        }
        if let Some(error) = state.control_error.lock_or_recover().clone() {
            return Err(error);
        }
        if state.closing.load(Ordering::Acquire) {
            if writer.is_some() {
                if state.close_receipt.lock_or_recover().is_some() {
                    return Ok(());
                }
                readiness.wait(Instant::now() + TURN);
                continue;
            }
            // A failed close has an uncertain outcome; it is attempted once and
            // its receipt is retained verbatim, never replayed.
            let receipt = remote.close();
            if let Err(error) = &receipt {
                *state.error.lock_or_recover() = Some(error.clone());
            }
            *state.close_receipt.lock_or_recover() = Some(receipt);
            state.dirty.store(true, Ordering::Release);
            return Ok(());
        }
        if let Some(stream) = &state.termini {
            if stream.snapshot_requested() {
                snapshot_since.get_or_insert_with(Instant::now);
            } else {
                snapshot_since = None;
            }
        }
        for _ in 0..INPUT_QUEUE {
            let Some(receive) = &mut receive else {
                break;
            };
            match receive.try_recv() {
                Ok(Input::Write(bytes, completion)) => {
                    let result = remote.write(&bytes);
                    if let Some(completion) = completion {
                        completion.finish(result.clone());
                    }
                    result?;
                }
                Ok(Input::Resize(size, completion)) => {
                    if !state.focus_owned.load(Ordering::Acquire) {
                        if let Some(completion) = completion {
                            completion.finish(Ok(()));
                        }
                    } else {
                        let result = remote.resize(size);
                        if result.is_ok() {
                            *state.size.lock_or_recover() = size;
                            term.lock_or_recover().resize(size);
                            if let Some(stream) = &state.termini {
                                stream.mark_resized();
                            }
                            state.dirty.store(true, Ordering::Release);
                        }
                        if let Some(completion) = completion {
                            completion.finish(result.clone());
                        }
                        result?;
                    }
                }
                Ok(Input::Focus(size, completion)) => {
                    let result = remote.focus(size);
                    if result.is_ok() {
                        let prev_focus = state.focus_owned.swap(true, Ordering::AcqRel);
                        if let Some(size) = size {
                            *state.size.lock_or_recover() = size;
                            term.lock_or_recover().resize(size);
                            if let Some(stream) = &state.termini {
                                stream.mark_resized();
                            }
                        }
                        replies.lock_or_recover().clear();
                        if !prev_focus && state.color_scheme_reporting.load(Ordering::Acquire) {
                            let dark = is_dark_rgb(state.colors.lock_or_recover()[1]);
                            match ReplySink(replies.clone()).send(scheme_report(dark).into()) {
                                Ok(()) => {
                                    *state.last_queried_dark.lock_or_recover() = Some(dark);
                                }
                                Err(error) => *state.error.lock_or_recover() = Some(error),
                            }
                        }
                        state.dirty.store(true, Ordering::Release);
                    }
                    if let Some(completion) = completion {
                        completion.finish(result.clone());
                    }
                    result?;
                }
                Ok(Input::Replies(_)) | Ok(Input::Barrier) => unreachable!("legacy input only"),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        // A full control FIFO must not suppress synchronized-update
        // deadlines or credit for bytes already parsed by the VT machine.
        if sync_expired(&parser, Instant::now()) {
            parser.stop_sync(&mut *term.lock_or_recover());
            check_parser(state)?;
            state.dirty.store(true, Ordering::Release);
            parsed(remote, cursor, &parser)?;
        }
        // Keep clear out of the VT parser and order it after synchronized
        // output already accepted by the parser, before the next pull.
        if parser.sync_bytes_count() == 0 {
            for _ in 0..INPUT_QUEUE {
                let Ok(completion) = clear.try_recv() else {
                    break;
                };
                if crate::clear::primary(&mut term.lock_or_recover()) {
                    state.images.clear();
                    if let Some(stream) = &state.termini {
                        stream.mark_clear();
                    }
                    state.dirty.store(true, Ordering::Release);
                }
                completion.finish(Ok(()));
            }
        }
        // Replies must enter the FIFO before its EOF barrier.
        if !drain_replies(remote, writer.as_ref(), replies, state)? {
            readiness.wait_until(sync_deadline(&parser));
            continue;
        }
        if let Some(code) = eof {
            if !barrier_sent {
                if let Some(writer) = &writer {
                    match writer.try_send(Input::Barrier) {
                        Ok(()) => barrier_sent = true,
                        Err(TrySendError::Full(_)) => {
                            readiness.wait(Instant::now() + TURN);
                            continue;
                        }
                        Err(_) => {
                            return Err("Terminal control writer stopped before EOF".into());
                        }
                    }
                } else {
                    state.replies_drained.store(true, Ordering::Release);
                    barrier_sent = true;
                }
            }
            if state.replies_drained.load(Ordering::Acquire) {
                *state.exit_code.lock_or_recover() = Some(code);
                state.exited.store(true, Ordering::Release);
                state.dirty.store(true, Ordering::Release);
                eof = None;
            } else {
                readiness.wait(Instant::now() + TURN);
                continue;
            }
        }
        let mut output = match remote.try_pull(cursor) {
            Ok(Some(output)) => output,
            Ok(None) => {
                let snapshot_waiting = if let Some(since) = snapshot_since {
                    let now = Instant::now();
                    let elapsed = now.saturating_duration_since(since);
                    let in_sync = parser.sync_bytes_count() > 0;
                    let ready = (!fresh_parser && !in_sync)
                        || (elapsed >= Duration::from_millis(50) && !in_sync)
                        || elapsed >= Duration::from_millis(200);
                    if ready {
                        publish_snapshot(state, term);
                        snapshot_since = None;
                        false
                    } else {
                        true
                    }
                } else {
                    false
                };
                let deadline = if remote.event_driven() {
                    if snapshot_waiting {
                        Some(Instant::now() + TURN)
                    } else {
                        sync_deadline(&parser)
                    }
                } else {
                    Some(Instant::now() + TURN)
                };
                readiness.wait_until(deadline);
                continue;
            }
            Err(error) => {
                if detached.load(Ordering::Acquire)
                    || state.closing.load(Ordering::Acquire)
                    || state.exited.load(Ordering::Acquire)
                {
                    return Ok(());
                }
                const BACKOFF_MS: [u64; 4] = [200, 500, 1000, 2000];
                let mut reattached = false;
                let mut last_error = error;
                for delay_ms in BACKOFF_MS {
                    readiness.wait(Instant::now() + Duration::from_millis(delay_ms));
                    if detached.load(Ordering::Acquire)
                        || state.closing.load(Ordering::Acquire)
                        || state.exited.load(Ordering::Acquire)
                    {
                        return Ok(());
                    }
                    match remote.reattach_output(cursor) {
                        Ok(true) => {
                            if state.focus_owned.load(Ordering::Acquire) {
                                let _ = remote.resize(*state.size.lock_or_recover());
                            }
                            reattached = true;
                            break;
                        }
                        Ok(false) => break,
                        Err(err) => last_error = err,
                    }
                }
                if !reattached {
                    return Err(last_error);
                }
                continue;
            }
        };
        *state.program_status.lock_or_recover() = output.program_status.take();
        let prev_focus = state.focus_owned.swap(output.focus_owned, Ordering::AcqRel);
        if prev_focus != output.focus_owned {
            if !output.focus_owned {
                replies.lock_or_recover().clear();
            } else {
                if let Some(stream) = &state.termini {
                    stream.mark_resized();
                }
                if state.color_scheme_reporting.load(Ordering::Acquire) {
                    let dark = is_dark_rgb(state.colors.lock_or_recover()[1]);
                    match ReplySink(replies.clone()).send(scheme_report(dark).into()) {
                        Ok(()) => *state.last_queried_dark.lock_or_recover() = Some(dark),
                        Err(error) => *state.error.lock_or_recover() = Some(error),
                    }
                }
            }
            state.dirty.store(true, Ordering::Release);
        }
        if !output.focus_owned
            && let Some(remote_size) = output.size
        {
            let changed = {
                let mut current = state.size.lock_or_recover();
                if current.rows != remote_size.rows || current.columns != remote_size.columns {
                    *current = remote_size;
                    true
                } else {
                    false
                }
            };
            if changed {
                term.lock_or_recover().resize(remote_size);
                if let Some(stream) = &state.termini {
                    stream.mark_resized();
                }
                state.dirty.store(true, Ordering::Release);
            }
        }
        if state.exited.load(Ordering::Acquire) {
            state.observe_agent(output.agent, terminal)?;
            if !remote.event_driven() {
                readiness.wait(Instant::now() + EXITED_TURN);
            }
            continue;
        }
        // Semantic metadata changes even with no VT bytes. Keep it out of
        // the emulator's dirty bit so a rename never recaptures the grid.
        state.observe_agent(output.agent.take(), terminal)?;
        if output.gap {
            // Never feed a discontinuous byte stream into the old parser.
            let size = *state.size.lock_or_recover();
            *term.lock_or_recover() = Term::new(
                terminal_config(),
                &size,
                TerminalEvents {
                    state: state.clone(),
                    replies: ReplySink(replies.clone()),
                },
            );
            parser = Processor::new();
            capture = Capture::new();
            color_scheme.reset();
            *state.last_queried_dark.lock_or_recover() = None;
            fresh_parser = true;
            state.dirty.store(true, Ordering::Release);
        }
        if fresh_parser {
            if let Some(stream) = &state.termini {
                stream.reset(&output.replay_prelude);
            }
            let mut prelude_scheme = ColorSchemeScanner::default();
            prelude_scheme.feed(&output.replay_prelude, |event| {
                if let ColorSchemeEvent::SetReporting(enabled) = event {
                    state
                        .color_scheme_reporting
                        .store(enabled, Ordering::Release);
                }
            });
            parser.advance(&mut *term.lock_or_recover(), &output.replay_prelude);
            // Prelude is mode state, never stream credit.
            parser.stop_sync(&mut *term.lock_or_recover());
            check_parser(state)?;
            fresh_parser = false;
            state.dirty.store(true, Ordering::Release);
        }
        // Credit starts where this pull's bytes begin, minus whatever a sequence
        // still holds from an earlier pull: those bytes were read but the parser
        // has not taken them, so they stay uncredited until they are flushed.
        let held = capture.held();
        cursor = output
            .next
            .checked_sub(output.bytes.len() as u64)
            .and_then(|cursor| cursor.checked_sub(held))
            .ok_or("Terminal output cursor underflow")?;
        if !output.bytes.is_empty() {
            // Keep bounded parse turns and drain already-formatted replies
            // between escape-delimited segments.
            'parse: for segment in segments(&output.bytes) {
                for chunk in segment.chunks(4096) {
                    // Credit follows settled bytes only. A sequence the scanner
                    // still holds is credited when it is flushed, so the reported
                    // parsed cursor can never move backwards when a held prefix
                    // later reaches the parser inside a synchronized update.
                    let settled = capture.feed(chunk, &mut |bytes| {
                        if !bytes.is_empty() {
                            if let Some(stream) = &state.termini {
                                stream.append(bytes);
                            }
                            color_scheme.feed(bytes, |event| match event {
                                ColorSchemeEvent::SetReporting(enabled) => {
                                    state
                                        .color_scheme_reporting
                                        .store(enabled, Ordering::Release);
                                    if enabled && state.focus_owned.load(Ordering::Acquire) {
                                        let current_dark =
                                            is_dark_rgb(state.colors.lock_or_recover()[1]);
                                        let stale = state
                                            .last_queried_dark
                                            .lock_or_recover()
                                            .is_some_and(|prev| prev != current_dark);
                                        if stale {
                                            match ReplySink(replies.clone())
                                                .send(scheme_report(current_dark).into())
                                            {
                                                Ok(()) => {
                                                    *state.last_queried_dark.lock_or_recover() =
                                                        Some(current_dark);
                                                }
                                                Err(error) => {
                                                    *state.error.lock_or_recover() = Some(error);
                                                }
                                            }
                                        }
                                    }
                                }
                                ColorSchemeEvent::Query => {
                                    if state.focus_owned.load(Ordering::Acquire) {
                                        let dark = is_dark_rgb(state.colors.lock_or_recover()[1]);
                                        match ReplySink(replies.clone())
                                            .send(scheme_report(dark).into())
                                        {
                                            Ok(()) => {
                                                *state.last_queried_dark.lock_or_recover() =
                                                    Some(dark);
                                            }
                                            Err(error) => {
                                                *state.error.lock_or_recover() = Some(error);
                                            }
                                        }
                                    }
                                }
                                ColorSchemeEvent::ModeQuery => {
                                    if state.focus_owned.load(Ordering::Acquire) {
                                        let enabled =
                                            state.color_scheme_reporting.load(Ordering::Acquire);
                                        if let Err(error) = ReplySink(replies.clone())
                                            .send(mode_report(enabled).into())
                                        {
                                            *state.error.lock_or_recover() = Some(error);
                                        }
                                    }
                                }
                            });
                            parser.advance(&mut *term.lock_or_recover(), bytes);
                        }
                    });
                    cursor += settled;
                    // Strict parsed credit must not stall before ESU arrives.
                    if parser.sync_bytes_count() >= 128 << 10
                        || sync_expired(&parser, Instant::now())
                    {
                        parser.stop_sync(&mut *term.lock_or_recover());
                    }
                    check_parser(state)?;
                    parsed(remote, cursor, &parser)?;
                    while !drain_replies(remote, writer.as_ref(), replies, state)? {
                        if detached.load(Ordering::Acquire) {
                            return Ok(());
                        }
                        if state.closing.load(Ordering::Acquire) {
                            break 'parse;
                        }
                        if let Some(error) = state.control_error.lock_or_recover().clone() {
                            return Err(error);
                        }
                        if sync_expired(&parser, Instant::now()) {
                            parser.stop_sync(&mut *term.lock_or_recover());
                            check_parser(state)?;
                            state.dirty.store(true, Ordering::Release);
                            parsed(remote, cursor, &parser)?;
                        }
                        readiness.wait_until(sync_deadline(&parser));
                    }
                    // Image payloads in this segment anchor at the cursor they
                    // were parsed against; the frame carries their placements.
                    for raw in capture.take_images() {
                        let Some((width, height, rgba)) =
                            crate::images::decode(raw.kind, &raw.payload)
                        else {
                            continue;
                        };
                        let (line, column) = {
                            let term = term.lock_or_recover();
                            (
                                term.grid().cursor.point.line.0,
                                term.grid().cursor.point.column.0,
                            )
                        };
                        if state
                            .images
                            .insert(line, column as u16, width, height, rgba)
                            .is_some()
                        {
                            state.dirty.store(true, Ordering::Release);
                        }
                    }
                    if detached.load(Ordering::Acquire) || state.closing.load(Ordering::Acquire) {
                        break 'parse;
                    }
                }
            }
            state.dirty.store(true, Ordering::Release);
        }
        // A synchronized update must end on its own deadline even if the child
        // keeps streaming; buffered output is then parsed in this bounded turn.
        let now = Instant::now();
        if sync_expired(&parser, now) {
            parser.stop_sync(&mut *term.lock_or_recover());
            check_parser(state)?;
            state.dirty.store(true, Ordering::Release);
            drain_replies(remote, writer.as_ref(), replies, state)?;
        }
        match output.status {
            PtyStatus::Exited { code } if output.bytes.is_empty() => {
                // EOF: no synchronized update may stay buffered, and its replies
                // are written before completion is published.
                parser.stop_sync(&mut *term.lock_or_recover());
                check_parser(state)?;
                state.dirty.store(true, Ordering::Release);
                drain_replies(remote, writer.as_ref(), replies, state)?;
                parsed(remote, cursor, &parser)?;
                eof = Some(code);
            }
            PtyStatus::Exited { .. } | PtyStatus::Starting | PtyStatus::Running => {}
            PtyStatus::Failed { detail } => return Err(bounded(detail)),
        }
        parsed(remote, cursor, &parser)?;
        if let Some(since) = snapshot_since {
            let elapsed = Instant::now().saturating_duration_since(since);
            if (!fresh_parser && parser.sync_bytes_count() == 0)
                || elapsed >= Duration::from_millis(200)
            {
                publish_snapshot(state, term);
                snapshot_since = None;
            }
        }
        if !remote.event_driven() && output.bytes.len() < READ_LIMIT {
            // The next turn is the sooner of the poll interval and the
            // synchronized-update deadline, so continuous output stays fair.
            let deadline = sync_deadline(&parser).map_or(now + TURN, |sync| sync.min(now + TURN));
            readiness.wait(deadline.max(now));
        }
    }
}

/// Split output at escape boundaries for bounded reply draining.
/// Large plain text is still bounded by `READ_LIMIT`.
fn segments(bytes: &[u8]) -> Vec<&[u8]> {
    let mut segments = Vec::new();
    let mut start = 0;
    for index in 1..bytes.len() {
        if bytes[index] == 0x1B {
            segments.push(&bytes[start..index]);
            start = index;
        }
    }
    if start < bytes.len() {
        segments.push(&bytes[start..]);
    }
    segments
}

fn publish_snapshot(state: &Arc<State>, term: &Arc<Mutex<Term<TerminalEvents>>>) {
    let Some(stream) = &state.termini else {
        return;
    };
    if !stream.snapshot_requested() {
        return;
    }
    let (bytes, size) = {
        let locked = term.lock_or_recover();
        let grid = locked.grid();
        let rows = grid.screen_lines().min(u16::MAX as usize) as u16;
        let cols = grid.columns().min(u16::MAX as usize) as u16;
        (crate::snapshot::encode(&*locked), (rows, cols))
    };
    stream.replace_snapshot(&bytes, size);
}

fn parsed(remote: &dyn Pty, cursor: u64, parser: &Processor) -> Result<(), String> {
    remote.parsed(
        cursor
            .checked_sub(parser.sync_bytes_count() as u64)
            .ok_or("Terminal synchronized cursor underflow")?,
    )
}

fn check_parser(state: &State) -> Result<(), String> {
    match state.error.lock_or_recover().clone() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Overflow fails the observation, never drops replies and continues.
/// The parser never waits for a blocking control RPC.
fn drain_replies(
    remote: &dyn Pty,
    writer: Option<&Sender<Input>>,
    replies: &Arc<Mutex<Vec<u8>>>,
    state: &Arc<State>,
) -> Result<bool, String> {
    let bytes = std::mem::take(&mut *replies.lock_or_recover());
    if bytes.is_empty() {
        return Ok(true);
    }
    if !state.focus_owned.load(Ordering::Acquire) {
        return Ok(true);
    }
    if state.closing.load(Ordering::Acquire) {
        return Err("Terminal replies cancelled by close".into());
    }
    if let Some(writer) = writer {
        match writer.try_send(Input::Replies(bytes)) {
            Ok(()) => {}
            Err(TrySendError::Full(Input::Replies(bytes))) => {
                *replies.lock_or_recover() = bytes;
                return Ok(false);
            }
            Err(_) => return Err("Terminal reply writer stopped".into()),
        }
    } else {
        for reply in bytes.chunks(WRITE_LIMIT) {
            remote.write(reply)?;
        }
    }
    Ok(true)
}

fn sync_deadline(parser: &Processor) -> Option<Instant> {
    parser.sync_timeout().sync_timeout()
}

fn sync_expired(parser: &Processor, now: Instant) -> bool {
    sync_deadline(parser).is_some_and(|deadline| deadline <= now)
}
