//! Observe an admitted session command without parking a blocking worker.
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use morino_protocol::{OperationRequest, OperationResult, Outcome};
use tokio::sync::Semaphore;

use super::{
    intent_ledger::IntentKey,
    serve::retain_outcome,
    tasks::{CommandActivity, run_blocking},
    writer::Writer,
};
use crate::{backend::state::DaemonState, ipc::dispatch};

pub(super) struct CommandJob {
    pub(super) state: Arc<DaemonState>,
    pub(super) writer: Writer,
    pub(super) origin: u64,
    pub(super) request: OperationRequest,
    pub(super) intent_key: Option<IntentKey>,
}

impl CommandJob {
    pub(super) async fn run(mut self, blocking: Arc<Semaphore>, activity: CommandActivity) {
        let Ok(Some((job, observation, activity))) = run_blocking(blocking.clone(), move || {
            match catch_unwind(AssertUnwindSafe(|| {
                dispatch::session::admit_command(&self.state, self.origin, &mut self.request)
            })) {
                Ok(Ok(observation)) => Some((self, observation, activity)),
                Ok(Err(outcome)) => {
                    self.reply(outcome);
                    None
                }
                Err(_) => {
                    self.panicked();
                    None
                }
            }
        })
        .await
        else {
            return;
        };

        // As with queries, Tokio reports a panicked observation through the join.
        let observed = tokio::spawn(async move {
            let result = observation.wait().await;
            (observation, result)
        })
        .await;
        let _ = run_blocking(blocking, move || {
            let _activity = activity;
            let outcome = observed.ok().and_then(|(observation, result)| {
                catch_unwind(AssertUnwindSafe(|| observation.encode(result))).ok()
            });
            match outcome {
                Some(outcome) => job.reply(outcome),
                None => job.panicked(),
            }
        })
        .await;
    }

    fn panicked(self) {
        eprintln!(
            "operation {} panicked; reporting an unknown outcome",
            self.request.id.sequence
        );
        self.reply(Outcome::unknown(
            "the daemon operation panicked; its effects are unknown",
        ));
    }

    fn reply(self, outcome: Outcome) {
        // Always record terminal intent outcome even if the originating
        // connection closed while the command was running.
        if let Some(intent_key) = &self.intent_key {
            self.state.intent_ledger().finish(intent_key, &outcome);
        }
        retain_outcome(&self.state, self.origin, &self.request.id, &outcome);
        self.writer
            .send_receipt(OperationResult::new(self.request.id, outcome));
    }
}
