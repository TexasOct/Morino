//! One bounded original-operation receipt, retained until its source consumes it.
use tokio::sync::mpsc::{self, Receiver, Sender};

use super::pointer::Settlement;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperationId {
    pub mount: u64,
    pub generation: u64,
    pub epoch: u64,
    pub sequence: u64,
}

pub struct Applied {
    pub id: OperationId,
    pub result: Result<(), String>,
}

pub type AppliedResult = Receiver<Applied>;

pub(super) struct Completion {
    id: OperationId,
    sender: Option<Sender<Applied>>,
    pointer: Option<Settlement>,
}

impl Completion {
    pub(super) fn channel(id: OperationId) -> (Self, AppliedResult) {
        let (sender, receiver) = mpsc::channel(1);
        (
            Self {
                id,
                sender: Some(sender),
                pointer: None,
            },
            receiver,
        )
    }

    pub(super) fn with_pointer(mut self, pointer: Settlement) -> Self {
        self.pointer = Some(pointer);
        self
    }

    pub(super) fn finish(mut self, result: Result<(), String>) {
        if let Some(pointer) = self.pointer.take() {
            pointer.finish(&result);
        }
        if let Some(sender) = self.sender.take() {
            let _ = sender.try_send(Applied {
                id: self.id,
                result,
            });
        }
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        let result = Err(
            "Terminal operation outcome is unknown: worker exited before completion; do not replay"
                .into(),
        );
        if let Some(pointer) = self.pointer.take() {
            pointer.finish(&result);
        }
        if let Some(sender) = self.sender.take() {
            let _ = sender.try_send(Applied {
                id: self.id,
                result,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> OperationId {
        OperationId {
            mount: 9,
            generation: 2,
            epoch: 7,
            sequence: 13,
        }
    }

    #[test]
    fn finish_delivers_exact_original_id_once() {
        let (completion, mut result) = Completion::channel(id());
        completion.finish(Ok(()));
        let receipt = result.try_recv().unwrap();
        assert_eq!(receipt.id, id());
        assert_eq!(receipt.result, Ok(()));
        assert!(result.try_recv().is_err());
    }

    #[test]
    fn dropped_completion_is_unknown_not_replayable_success() {
        let (completion, mut result) = Completion::channel(id());
        drop(completion);
        let receipt = result.try_recv().unwrap();
        assert_eq!(receipt.id, id());
        assert_eq!(
            receipt.result,
            Err(
                "Terminal operation outcome is unknown: worker exited before completion; do not replay"
                    .into()
            )
        );
        assert!(result.try_recv().is_err());
    }
}
