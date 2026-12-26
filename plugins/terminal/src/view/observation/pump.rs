//! Per-turn pump of one observation worker.
//!
//! The loop waits for admitted native input, drives its original IO through the
//! controller and publishes the controller's latest view to the mount. Every
//! fact it touches belongs to the retained `Worker` in `super`: no process, PTY,
//! emulator or AppKit surface is owned here.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use alacritty_terminal::term::TermMode;
use morino_sync::PoisonExt;
use tokio::sync::mpsc;

use super::{
    Admission, Admitted, CUSTODY_NOTICE_DELAY, Meta, Output, Status, TURN,
    input::{Operations, apply, payload_bytes},
};
use crate::{
    controller::{
        OperationId, PointerClaimError, TerminalController, TerminalReceipt, TerminalState,
    },
    view::{
        mailbox::Mailbox,
        protocol::{Command, Frame, GeometryState, RemoteStroke},
    },
};

/// The owned half of one worker: state shared with the handle plus this thread's
/// receive side.
pub(super) struct Parts<'a> {
    pub(super) controller: &'a TerminalController,
    pub(super) receiver: mpsc::Receiver<Admitted>,
    pub(super) published: &'a Mutex<Output>,
    pub(super) meta: &'a Mutex<Meta>,
    pub(super) mailbox: &'a Mailbox,
    pub(super) displaying: &'a AtomicBool,
    pub(super) refreshing: &'a AtomicBool,
    pub(super) stopped: &'a AtomicBool,
    pub(super) mount: u64,
}

pub(super) async fn run(parts: Parts<'_>) {
    let Parts {
        controller,
        mut receiver,
        published,
        meta: admission_meta,
        mailbox: frames,
        displaying,
        refreshing,
        stopped: stop,
        mount,
    } = parts;
    let mut sequence = 0;
    let mut status: Option<Status> = None;
    let mut terminal_receipt: Option<TerminalReceipt> = None;
    let mut close_receipt: Option<TerminalReceipt> = None;
    let mut admission = Admission::default();
    let mut custody_wait: Option<(PointerClaimError, Instant)> = None;
    // Pump observations while waiting for IO, not just between commands.
    let mut observe = |custody_wait: Option<(PointerClaimError, Instant)>| {
        if stop.load(Ordering::Acquire) {
            return;
        }
        if let Some(view) = controller.latest() {
            let mut next = Status::of(&view);
            if matches!(
                view.state,
                TerminalState::Launching | TerminalState::Running
            ) && view.generation == controller.generation()
                && let Some((reason, since)) = custody_wait
                && since.elapsed() >= CUSTODY_NOTICE_DELAY
            {
                next.input_wait = Some(reason);
            }
            // Capture/validate outside the mailbox lock: input admission
            // and the UI poll must never wait on frame construction.
            let active = displaying.load(Ordering::Acquire);
            let refresh = active && refreshing.swap(false, Ordering::AcqRel);
            let captured = if active && (view.sequence != sequence || refresh) {
                view.frame.as_ref().map(|frame| {
                    let images = parts
                        .mailbox
                        .images()
                        .map(|images| {
                            images.placements(
                                frame.display_offset(),
                                frame.rows().try_into().unwrap_or(u16::MAX),
                            )
                        })
                        .unwrap_or_default();
                    Frame::capture(frame, mount, view.sequence, view.generation, images)
                })
            } else {
                None
            };
            let mut output = published.lock_or_recover();
            // The generation is a persistent observation fact: only a
            // view carrying one may change it, never an empty poll.
            if next.generation != 0 {
                output.generation = next.generation;
                admission_meta.lock_or_recover().source = (mount, next.generation);
            }
            if status.as_ref() != Some(&next) {
                status = Some(next.clone());
                output.status = Some(next);
            }
            if let Some(captured) = captured {
                sequence = view.sequence;
                match captured {
                    Ok(frame) => {
                        output.mode = frame.mode;
                        drop(output);
                        let notice = frames.publish(frame);
                        output = published.lock_or_recover();
                        output.frame = notice;
                    }
                    Err(error) => output.fail(admission_meta, error),
                }
            }
            drop(output);
        }
        let receipts = controller.receipts();
        if receipts.terminal != terminal_receipt {
            terminal_receipt = receipts.terminal.clone();
            if let Some(receipt) = receipts.terminal {
                published.lock_or_recover().terminal_receipt = Some(receipt);
            }
        }
        if receipts.close != close_receipt {
            close_receipt = receipts.close.clone();
            if let Some(receipt) = receipts.close {
                published.lock_or_recover().close_receipt = Some(receipt);
            }
        }
    };
    let claim_pointer =
        |admission: &mut Admission, custody_wait: &mut Option<(PointerClaimError, Instant)>| {
            let generation = controller.generation();
            if admission.lease.is_none() && generation != 0 {
                match controller.try_claim_pointer(generation, mount) {
                    Ok(lease) => {
                        *custody_wait = None;
                        admission.lease = Some(lease);
                        admission.refresh_remote();
                        let mut output = published.lock_or_recover();
                        let mut meta = admission_meta.lock_or_recover();
                        meta.source = (mount, generation);
                        meta.custody_ready = true;
                        drop(meta);
                        if admission.remote != RemoteStroke::Released {
                            output.fail(admission_meta, "Retained remote mouse button is not confirmed released; remount cannot clear it".into());
                        }
                    }
                    Err(PointerClaimError::GenerationChanged) => *custody_wait = None,
                    Err(reason) => {
                        if custody_wait.is_none_or(|(previous, _)| previous != reason) {
                            *custody_wait = Some((reason, Instant::now()));
                        }
                    }
                }
            } else {
                *custody_wait = None;
            }
        };
    claim_pointer(&mut admission, &mut custody_wait);
    observe(custody_wait);
    while !stop.load(Ordering::Acquire) {
        claim_pointer(&mut admission, &mut custody_wait);
        match tokio::time::timeout(TURN, receiver.recv()).await {
            Ok(Some(admitted)) => {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let epoch = admitted.epoch;
                let (event, cancelled) = {
                    let mut meta = admission_meta.lock_or_recover();
                    meta.queued -= 1;
                    if meta
                        .input_tail
                        .as_ref()
                        .is_some_and(|(tail, _)| tail.ptr_eq(&Arc::downgrade(&admitted.event)))
                    {
                        meta.input_tail = None;
                    }
                    let event = admitted.into_event();
                    meta.queued_bytes -= payload_bytes(&event.command);
                    admission.refresh_remote();
                    meta.settle_stroke(&mut admission);
                    let cancelled = epoch <= meta.cancel_through
                        || event.stroke_revision != meta.stroke_revision();
                    (event, cancelled)
                };
                if matches!(&event.command, Command::Dispose) {
                    // Detach the view only, never the retained PTY.
                    stop.store(true, Ordering::Release);
                    break;
                }
                if cancelled {
                    if matches!(event.command, Command::Resize { .. }) {
                        admission_meta
                            .lock_or_recover()
                            .geometry_result(&event, GeometryState::NotAdmitted);
                    }
                    continue;
                }
                let mode = TermMode::from_bits_retain(published.lock_or_recover().mode);
                let id = OperationId {
                    mount,
                    generation: event.generation,
                    epoch,
                    sequence: event.sequence,
                };
                // Exactly one source operation in flight. No metadata or
                // output lock is held while waiting on its original IO.
                // Only fixed-size geometry needs an identity after apply;
                // never retain another copy of text or paste payloads.
                let geometry =
                    matches!(event.command, Command::Resize { .. }).then(|| event.clone());
                let mut observed = Instant::now();
                let result = apply(
                    &mut Operations {
                        controller,
                        id,
                        progress: &mut || {
                            // Fast chunk receipts must not drive frame
                            // capture faster than the normal display turn.
                            if observed.elapsed() >= TURN {
                                observe(custody_wait);
                                observed = Instant::now();
                            }
                        },
                    },
                    &mut admission,
                    event,
                    mode,
                )
                .await;
                if let Some(geometry) = geometry {
                    admission_meta.lock_or_recover().geometry_result(
                        &geometry,
                        if result.is_ok() {
                            GeometryState::Confirmed
                        } else {
                            GeometryState::Unknown
                        },
                    );
                }
                if let Err(error) = result {
                    published.lock_or_recover().fail(admission_meta, error);
                }
            }
            Ok(None) => break,
            Err(_) => {}
        }
        {
            let mut meta = admission_meta.lock_or_recover();
            admission.refresh_remote();
            meta.settle_stroke(&mut admission);
            let ready = meta.paused.is_none() && meta.custody_ready;
            meta.geometry_ready(ready);
        }
        claim_pointer(&mut admission, &mut custody_wait);
        observe(custody_wait);
    }
}
