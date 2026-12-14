//! One original input at a time, independently of parser/output credit.
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::daemon::exchange::output::Input;
use octarium_api::{BackendError, ErrorCode};
use octarium_protocol::{INPUT_DATA_BYTES, InputResult};
use octarium_sync::PoisonExt;
use tokio::sync::oneshot;

use super::Shared;

struct Pending {
    sequence: u64,
    result: oneshot::Sender<Result<(), BackendError>>,
}
#[derive(Default)]
struct State {
    next: u64,
    outgoing: Option<Input>,
    pending: Option<Pending>,
    stopped: bool,
}
pub(super) struct InputFlow {
    enabled: bool,
    state: Mutex<State>,
}
impl InputFlow {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            state: Mutex::default(),
        }
    }
    fn submit(
        &self,
        bytes: &[u8],
    ) -> Result<oneshot::Receiver<Result<(), BackendError>>, BackendError> {
        if !self.enabled {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "daemon lacks binary PTY input; restart the paired daemon",
            ));
        }
        if bytes.is_empty() || bytes.len() > INPUT_DATA_BYTES {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "PTY writes require 1..=16384 bytes",
            ));
        }
        let mut state = self.state.lock_or_recover();
        if state.stopped {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "PTY input connection closed",
            ));
        }
        if state.pending.is_some() {
            return Err(BackendError::new(
                ErrorCode::QueueFull,
                "PTY input already has an original write pending",
            ));
        }
        let sequence = state
            .next
            .checked_add(1)
            .ok_or_else(|| BackendError::new(ErrorCode::Closed, "PTY input sequence exhausted"))?;
        let (send, receive) = oneshot::channel();
        state.next = sequence;
        state.pending = Some(Pending {
            sequence,
            result: send,
        });
        state.outgoing = Some(Input {
            sequence,
            bytes: bytes.to_vec(),
        });
        Ok(receive)
    }
    pub(super) fn take(&self) -> Option<Input> {
        self.state.lock_or_recover().outgoing.take()
    }
    pub(super) fn settle(&self, sequence: u64, result: InputResult) -> Result<(), String> {
        let mut state = self.state.lock_or_recover();
        if state.stopped {
            return Ok(());
        }
        if !state
            .pending
            .as_ref()
            .is_some_and(|pending| pending.sequence == sequence)
            || state.outgoing.is_some()
        {
            return Err("PTY input result does not match the original sent write".into());
        }
        let pending = state.pending.take().expect("matching original input");
        let result = match result {
            InputResult::Written => Ok(()),
            InputResult::NotAdmitted => Err(BackendError::new(
                ErrorCode::Rejected,
                "PTY input was not admitted",
            )),
            InputResult::Failed => Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "PTY input failed; some bytes may have been written; do not replay",
            )),
        };
        let _ = pending.result.send(result);
        Ok(())
    }
    pub(super) fn stop(&self) {
        let mut state = self.state.lock_or_recover();
        state.stopped = true;
        state.outgoing = None;
        if let Some(pending) = state.pending.take() {
            let _ = pending.result.send(Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "PTY input connection lost; do not replay the original write",
            )));
        }
    }
}

#[derive(Clone)]
pub(in crate::daemon) struct InputWriter {
    shared: Arc<Shared>,
}
impl InputWriter {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        Self { shared }
    }
    pub(in crate::daemon) fn write(&self, bytes: &[u8]) -> Result<(), BackendError> {
        octarium_ui_core::ipc::async_runtime::block_on(self.write_async(bytes))
    }
    pub(in crate::daemon) async fn write_async(&self, bytes: &[u8]) -> Result<(), BackendError> {
        let result = self.shared.input.submit(bytes)?;
        self.shared.credit.notify_one();
        match tokio::time::timeout(Duration::from_secs(130), result).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) | Err(_) => {
                self.shared
                    .revoke("PTY input original result unavailable".into());
                Err(BackendError::new(
                    ErrorCode::UnknownOutcome,
                    "PTY input original result unavailable; do not replay",
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_write_requires_matching_result_and_no_concurrent_input() {
        let input = InputFlow::new(true);
        let mut receive = input.submit(b"one").unwrap();
        assert_eq!(input.submit(b"two").unwrap_err().code, ErrorCode::QueueFull);
        assert!(receive.try_recv().is_err());
        assert!(input.settle(1, InputResult::Written).is_err());
        assert!(matches!(input.take(), Some(Input { sequence: 1, .. })));
        assert!(input.settle(2, InputResult::Written).is_err());
        input.settle(1, InputResult::Written).unwrap();
        receive.blocking_recv().unwrap().unwrap();
        assert!(input.settle(1, InputResult::Written).is_err());
    }

    #[test]
    fn disconnect_never_turns_pending_write_into_retryable_refusal() {
        let input = InputFlow::new(true);
        let receive = input.submit(b"private").unwrap();
        input.take();
        input.stop();
        assert_eq!(
            receive.blocking_recv().unwrap().unwrap_err().code,
            ErrorCode::UnknownOutcome
        );
        assert!(input.take().is_none());
        assert_eq!(input.submit(b"later").unwrap_err().code, ErrorCode::Closed);
        assert_eq!(
            InputFlow::new(false).submit(b"legacy").unwrap_err().code,
            ErrorCode::Unsupported
        );
    }
}
