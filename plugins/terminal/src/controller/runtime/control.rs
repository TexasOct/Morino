//! Bounded input queue into the daemon PTY.
//!
//! The control task awaits original control receipts. User input, resize
//! and formatted replies share one bounded FIFO, and a saturated queue rejects
//! input instead of blocking the caller.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use alacritty_terminal::Term;
use morino_sync::PoisonExt;
use tokio::sync::mpsc::{self, Sender, error::TrySendError};

use super::{State, TURN, TerminalEvents, WRITE_LIMIT};
use crate::{
    controller::{operation::Completion, wait::Wake},
    pty::Pty,
    runtime::TerminalSize,
};

pub(super) enum Input {
    Write(Vec<u8>, Option<Completion>),
    Resize(TerminalSize, Option<Completion>),
    Focus(Option<TerminalSize>, Option<Completion>),
    Replies(Vec<u8>),
    Barrier,
}

fn fail_input(input: Input, message: &str) {
    if let Input::Write(_, Some(completion))
    | Input::Resize(_, Some(completion))
    | Input::Focus(_, Some(completion)) = input
    {
        completion.finish(Err(message.into()));
    }
}

/// Only this task drives remote control operations. Parser and parsed credit
/// remain live even while a child cannot accept input. Admission order is the
/// one bounded FIFO shared by user input, resize and formatted replies.
pub(super) async fn control_worker(
    mut remote: Box<dyn Pty>,
    mut receive: mpsc::Receiver<Input>,
    state: Arc<State>,
    term: Arc<Mutex<Term<TerminalEvents>>>,
    detached: Arc<AtomicBool>,
    wake: Wake,
) {
    loop {
        if detached.load(Ordering::Acquire) {
            break;
        }
        if state.closing.load(Ordering::Acquire) {
            let receipt = remote.close_async().await;
            if let Err(error) = &receipt {
                *state.error.lock_or_recover() = Some(error.clone());
            }
            *state.close_receipt.lock_or_recover() = Some(receipt);
            state.dirty.store(true, Ordering::Release);
            let _ = wake.notify();
            break;
        }
        let input = match tokio::time::timeout(TURN, receive.recv()).await {
            Ok(Some(input)) => input,
            Err(_) => continue,
            Ok(None) => break,
        };
        if let Some(error) = state.control_error.lock_or_recover().clone() {
            fail_input(input, &error);
            continue;
        }
        let result = match input {
            Input::Write(bytes, completion) => {
                let result = remote.write_async(&bytes).await;
                if let Some(completion) = completion {
                    completion.finish(result.clone());
                }
                result
            }
            Input::Resize(size, completion) => {
                if !state.focus_owned.load(Ordering::Acquire) {
                    if let Some(completion) = completion {
                        completion.finish(Ok(()));
                    }
                    Ok(())
                } else {
                    let result = remote.resize_async(size).await;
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
                    result
                }
            }
            Input::Focus(size, completion) => {
                let result = remote.focus_async(size).await;
                if result.is_ok() {
                    if !remote.event_driven() {
                        state.focus_owned.store(true, Ordering::Release);
                    }
                    if let Some(size) = size {
                        *state.size.lock_or_recover() = size;
                        term.lock_or_recover().resize(size);
                        if let Some(stream) = &state.termini {
                            stream.mark_resized();
                        }
                    }
                    state.dirty.store(true, Ordering::Release);
                }
                if let Some(completion) = completion {
                    completion.finish(result.clone());
                }
                result
            }
            Input::Replies(bytes) => {
                if !state.focus_owned.load(Ordering::Acquire) {
                    Ok(())
                } else {
                    let mut result = Ok(());
                    for bytes in bytes.chunks(WRITE_LIMIT) {
                        result = remote.write_async(bytes).await;
                        if result.is_err() {
                            break;
                        }
                    }
                    result
                }
            }
            Input::Barrier => {
                state.replies_drained.store(true, Ordering::Release);
                Ok(())
            }
        };
        let _ = wake.notify();
        if let Err(error) = result {
            *state.control_error.lock_or_recover() = Some(error);
            let _ = wake.notify();
        }
    }
    while let Ok(input) = receive.try_recv() {
        fail_input(
            input,
            "Terminal control worker stopped; input was not replayed",
        );
    }
}

#[derive(Clone)]
pub(super) struct InputSender {
    pub(super) queue: Sender<Input>,
    pub(super) wake: Wake,
}

impl InputSender {
    pub(super) fn try_send(&self, input: Input) -> Result<(), String> {
        self.queue.try_send(input).map_err(|error| {
            let (input, message) = match error {
                TrySendError::Full(input) => (input, "Terminal input queue is full"),
                TrySendError::Closed(input) => (input, "Terminal input queue is closed"),
            };
            fail_input(input, message);
            message.to_owned()
        })?;
        self.wake.notify()
    }
}
