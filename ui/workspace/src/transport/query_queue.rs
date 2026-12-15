//! Bounded client-side query scheduling. Projected session snapshots must not
//! wait behind discovery, history loading or other deferred backend reads.
//! Transport work stays off the UI thread; commands retain their ordered lane.
use std::{
    future::Future,
    num::NonZeroUsize,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::sync::Notify;

use octarium_api::{
    BackendError, ErrorCode, Query, QueryResult, RequestHandle, WorkspaceKey,
    requests::{RequestQueue, RequestReceiver, RequestSequence},
};
use octarium_ui_core::ipc::{
    outbound::WriteError,
    request::{RequestError, Requests},
};

use super::exchange::{self, ExchangeError};

const WORKER_IDLE: Duration = Duration::from_millis(200);

type AsyncQueryExecutor = Arc<
    dyn Fn(u64, Query) -> Pin<Box<dyn Future<Output = Result<QueryResult, BackendError>> + Send>>
        + Send
        + Sync,
>;

pub struct Queries {
    deferred: RequestQueue<Query, QueryResult>,
    deferred_notify: Arc<Notify>,
    snapshots: RequestQueue<Query, QueryResult>,
    snapshots_notify: Arc<Notify>,
}

impl Queries {
    pub fn start(
        sequence: RequestSequence,
        capacity: NonZeroUsize,
        requests: Arc<Requests>,
        workspace: WorkspaceKey,
        failed: fn(RequestError) -> BackendError,
        history_query: fn(u64, bool, bool, &'static str, Option<ErrorCode>, Duration),
    ) -> Self {
        Self::start_async(
            sequence,
            capacity,
            Arc::new(move |sequence, query| {
                let requests = requests.clone();
                let workspace = workspace.clone();
                Box::pin(async move {
                    let start = Instant::now();
                    let (result, stage) =
                        match exchange::query(&requests, &workspace, sequence, &query).await {
                            Ok(result) => (Ok(result), "complete"),
                            Err(ExchangeError::Encode(error)) => (Err(error), "encode"),
                            Err(ExchangeError::Decode(error)) => (Err(error), "decode"),
                            Err(ExchangeError::Request(error)) => {
                                let stage = match &error {
                                    RequestError::Operation(_) => "daemon_reply",
                                    RequestError::Decode(_)
                                    | RequestError::Write(WriteError::Protocol(_)) => "decode",
                                    RequestError::Timeout => "timeout",
                                    _ => "transport",
                                };
                                (Err(failed(error)), stage)
                            }
                        };
                    if let Query::SessionHistoryPage { before, anchor, .. } = query {
                        history_query(
                            sequence,
                            before.is_some(),
                            anchor.is_some(),
                            stage,
                            result.as_ref().err().map(|error| error.code),
                            start.elapsed(),
                        );
                    }
                    result
                })
            }),
        )
    }

    fn start_async(
        sequence: RequestSequence,
        capacity: NonZeroUsize,
        execute: AsyncQueryExecutor,
    ) -> Self {
        // Both lanes retain the connection's request namespace so cancellation
        // and remote result correlation still address the original operation.
        let (deferred, deferred_rx) =
            RequestQueue::bounded_with_sequence(sequence.clone(), capacity);
        let deferred_notify = Arc::new(Notify::new());
        let deferred_task_notify = deferred_notify.clone();
        let deferred_execute = execute.clone();
        octarium_ui_core::ipc::async_runtime::spawn(async move {
            run_async(deferred_rx, deferred_task_notify, deferred_execute).await;
        });

        let (snapshots, snapshots_rx) = RequestQueue::bounded_with_sequence(sequence, capacity);
        let snapshots_notify = Arc::new(Notify::new());
        let snapshots_task_notify = snapshots_notify.clone();
        octarium_ui_core::ipc::async_runtime::spawn(async move {
            run_async(snapshots_rx, snapshots_task_notify, execute).await;
        });

        Self {
            deferred,
            deferred_notify,
            snapshots,
            snapshots_notify,
        }
    }

    pub fn submit(&self, query: Query) -> Result<RequestHandle<QueryResult>, BackendError> {
        match query {
            Query::Session { .. } => {
                let handle = self.snapshots.submit(query)?;
                self.snapshots_notify.notify_one();
                Ok(handle)
            }
            _ => {
                let handle = self.deferred.submit(query)?;
                self.deferred_notify.notify_one();
                Ok(handle)
            }
        }
    }
}

async fn run_async(
    receiver: RequestReceiver<Query, QueryResult>,
    notify: Arc<Notify>,
    execute: AsyncQueryExecutor,
) {
    let mut in_flight = tokio::task::JoinSet::new();
    let mut disconnected = false;
    loop {
        while !disconnected {
            match receiver.try_recv() {
                Ok(request) => {
                    if !matches!(request.completion.begin_execution(), Ok(true)) {
                        continue;
                    }
                    let sequence = request.completion.id().sequence;
                    let execute = execute.clone();
                    in_flight.spawn(async move {
                        let result = execute(sequence, request.payload).await;
                        let _ = request.completion.complete(result);
                    });
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => disconnected = true,
            }
        }
        if disconnected && in_flight.is_empty() {
            return;
        }
        if in_flight.is_empty() {
            tokio::select! {
                _ = notify.notified(), if !disconnected => {}
                _ = tokio::time::sleep(WORKER_IDLE) => {}
            }
        } else {
            tokio::select! {
                _ = notify.notified(), if !disconnected => {}
                _ = in_flight.join_next() => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, mpsc};

    use octarium_api::{BackendId, RequestPoll, ServiceId, SessionKey};
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    #[test]
    fn session_snapshot_is_not_queued_behind_slow_discovery() {
        let backend = BackendId::parse("query-scheduling-test").unwrap();
        let workspace = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        };
        let service = ServiceId { backend, epoch: 1 };
        let (entered, observed) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let gate = Arc::new(Mutex::new(gate));
        let queries = Queries::start_async(
            RequestSequence::new(service),
            NonZeroUsize::new(2).unwrap(),
            Arc::new(move |sequence, query| {
                let entered = entered.clone();
                let gate = gate.clone();
                Box::pin(async move {
                    octarium_ui_core::ipc::async_runtime::spawn_blocking(move || {
                        entered
                            .send((sequence, matches!(query, Query::Session { .. })))
                            .unwrap();
                        if matches!(query, Query::DiscoverSessions { .. }) {
                            gate.lock().unwrap().recv().unwrap();
                        }
                        Ok(QueryResult::Sessions(Vec::new()))
                    })
                    .await
                    .unwrap()
                })
            }),
        );
        let discovery = queries
            .submit(Query::DiscoverSessions {
                workspace: workspace.clone(),
            })
            .unwrap();
        let (discovery_sequence, _) = observed.recv_timeout(Duration::from_secs(1)).unwrap();
        let summary = queries
            .submit(Query::Session {
                session: SessionKey {
                    workspace,
                    session: SessionId::new("new-session"),
                },
            })
            .unwrap();
        let before_release = observed.recv_timeout(Duration::from_secs(1));
        // Always release/join the earlier request, even when the regression fails.
        release.send(()).unwrap();
        assert!(matches!(
            discovery.wait_timeout(Duration::from_secs(1)).unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        assert!(matches!(
            summary.wait_timeout(Duration::from_secs(1)).unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        let (summary_sequence, is_session) =
            before_release.expect("session summary was blocked behind discovery");
        assert!(is_session);
        assert_ne!(
            summary_sequence, discovery_sequence,
            "both lanes must share correlation IDs"
        );
    }
}
