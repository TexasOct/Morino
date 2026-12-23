//! Query admission and encoding stay off the Tokio worker; only the receipt wait is async.
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    time::Instant,
};

use octarium_protocol::{OperationRequest, OperationResult, Outcome};
use octarium_wire::{
    catalog::BorrowedQueryResult,
    error::{WireBackendError, WireErrorCode},
};
use serde::Serialize;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::{serve::retain_outcome, tasks::run_blocking, writer::Writer};
use crate::{
    backend::state::{DaemonState, OperationActivity},
    ipc::{
        dispatch::session::{self, EncodedQueryResult},
        outcome,
    },
};

pub(super) struct QueryJob {
    state: Arc<DaemonState>,
    writer: Writer,
    origin: u64,
    request: OperationRequest,
    history: bool,
    paged_delivery: bool,
}

impl QueryJob {
    pub(super) fn new(
        state: Arc<DaemonState>,
        writer: Writer,
        origin: u64,
        request: OperationRequest,
        history: bool,
    ) -> Self {
        let paged_delivery = matches!(
            request.arguments["query"]["kind"].as_str(),
            Some("session_history_page" | "session_history_around")
        );
        Self {
            paged_delivery,
            state,
            writer,
            origin,
            request,
            history,
        }
    }

    pub(super) fn state(&self) -> &Arc<DaemonState> {
        &self.state
    }

    pub(super) async fn run(
        mut self,
        blocking: Arc<Semaphore>,
        slot: OwnedSemaphorePermit,
        activity: OperationActivity,
    ) {
        // Keep activity and admission permits with any blocking phase even if
        // the async parent is dropped during runtime shutdown.
        let Ok((job, custody, started, mut stage, admission)) =
            run_blocking(blocking.clone(), move || {
                let started = Instant::now();
                let mut stage = "decode";
                let admission = catch_unwind(AssertUnwindSafe(|| {
                    session::admit_query(&self.state, self.origin, &mut self.request, &mut stage)
                }));
                (self, (slot, activity), started, stage, admission)
            })
            .await
        else {
            return;
        };

        use session::QueryAdmission::{Pending, Ready};
        let (backend_sequence, admitted, observed) = match admission {
            Ok(Ok(Pending(observation))) => {
                let sequence = observation.sequence();
                // A task panic becomes an unknown outcome, just as in sync dispatch.
                let waited = tokio::spawn(async move {
                    let result = observation.wait().await;
                    (observation, result)
                })
                .await
                .ok();
                (Some(sequence), None, waited)
            }
            Ok(Ok(Ready(result))) => (None, Some(Ok(EncodedQueryResult::Wire(result))), None),
            Ok(Err(outcome)) => (None, Some(Err(outcome)), None),
            Err(_) => (None, None, None),
        };
        let _ = run_blocking(blocking, move || {
            let _custody = custody;
            let result = match observed {
                Some((observation, result)) => {
                    catch_unwind(AssertUnwindSafe(|| observation.encode(result, &mut stage))).ok()
                }
                None => admitted,
            };
            match result {
                Some(result) => job.finish(result, started, stage, backend_sequence),
                None => job.panicked(),
            }
        })
        .await;
    }

    fn send_history_payload(
        &self,
        payload: &(impl Serialize + ?Sized),
    ) -> Result<(), WireBackendError> {
        if self.paged_delivery {
            self.writer.send_history_page(&self.request.id, payload);
            Ok(())
        } else {
            self.writer
                .deliver_history_result(self.request.id.clone(), payload)
                .map(|_| ())
        }
    }

    fn finish(
        self,
        result: Result<EncodedQueryResult, Outcome>,
        started: Instant,
        stage: &'static str,
        backend_sequence: Option<u64>,
    ) {
        if self.history {
            crate::logging::history_query(
                self.request.id.sequence,
                backend_sequence,
                stage,
                result.as_ref().err(),
                started.elapsed(),
            );
        }
        match result {
            Ok(reply) if self.history => {
                let delivered = match &reply {
                    EncodedQueryResult::Wire(page) => self.send_history_payload(page.as_ref()),
                    EncodedQueryResult::History(batch) => {
                        self.send_history_payload(&BorrowedQueryResult::history(batch))
                    }
                    EncodedQueryResult::SessionHistoryPage(page) => self.send_history_payload(
                        &BorrowedQueryResult::session_history_page(page.as_ref()),
                    ),
                };
                if let Err(error) = delivered {
                    self.reply(outcome::failed(error));
                    return;
                }
                let unavailable = outcome::failed(WireBackendError::new(
                    WireErrorCode::ResultNotRetained,
                    "history payloads are delivered only to the original query",
                ));
                retain_outcome(&self.state, self.origin, &self.request.id, &unavailable);
            }
            Ok(EncodedQueryResult::Wire(result)) => self.reply(outcome::completed(result.as_ref())),
            Ok(EncodedQueryResult::History(batch)) => {
                self.reply(outcome::completed(&BorrowedQueryResult::history(&batch)))
            }
            Ok(EncodedQueryResult::SessionHistoryPage(page)) => self.reply(outcome::completed(
                &BorrowedQueryResult::session_history_page(page.as_ref()),
            )),
            Err(outcome) => self.reply(outcome),
        }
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
        retain_outcome(&self.state, self.origin, &self.request.id, &outcome);
        self.writer
            .send_result(OperationResult::new(self.request.id, outcome));
    }
}
