//! Admission limits for IPC work submitted to the daemon's Tokio runtime.
use std::{sync::Arc, time::Duration};

use octarium_wire::error::{WireBackendError, WireErrorCode};
use tokio::{
    runtime::Handle,
    sync::{OwnedSemaphorePermit, Semaphore, oneshot},
};

use super::{command::CommandJob, ledger::ATTACH_TIMEOUT, query::QueryJob};
use crate::backend::state::{DaemonState, OperationActivity};

pub(crate) const BUSINESS_THREADS: usize = 4;
const BUSINESS_CAPACITY: usize = BUSINESS_THREADS + 128;
// Parked commands share the business budget but cannot consume its last slots.
const COMMAND_CAPACITY: usize = BUSINESS_CAPACITY - BUSINESS_THREADS;
const QUERY_THREADS: usize = 4;
const QUERY_CAPACITY: usize = 64;
const ATTACH_THREADS: usize = 2;
const ATTACH_CAPACITY: usize = 64;
const ROUTE_THREADS: usize = 2;
const STREAM_SETUP_THREADS: usize = 2;
const ORIGIN_THREADS: usize = 1;
/// Budget each blocking class separately within the daemon runtime.
pub(crate) const IPC_BLOCKING_THREADS: usize = BUSINESS_THREADS
    + QUERY_THREADS
    + ATTACH_THREADS
    + ROUTE_THREADS
    + STREAM_SETUP_THREADS
    + ORIGIN_THREADS
    + crate::ipc::streams::task::STREAM_STEP_THREADS;

#[derive(Clone)]
pub(crate) struct IpcTasks {
    runtime: Handle,
    business: Arc<Semaphore>,
    business_blocking: Arc<Semaphore>,
    commands: Arc<Semaphore>,
    query: Arc<Semaphore>,
    query_blocking: Arc<Semaphore>,
    attached: Arc<Semaphore>,
    attach_blocking: Arc<Semaphore>,
    route_blocking: Arc<Semaphore>,
    stream_setup_blocking: Arc<Semaphore>,
    origin_blocking: Arc<Semaphore>,
}

impl IpcTasks {
    pub(crate) fn new(runtime: Handle) -> Self {
        Self {
            runtime,
            business: Arc::new(Semaphore::new(BUSINESS_CAPACITY)),
            business_blocking: Arc::new(Semaphore::new(BUSINESS_THREADS)),
            commands: Arc::new(Semaphore::new(COMMAND_CAPACITY)),
            query: Arc::new(Semaphore::new(QUERY_CAPACITY)),
            query_blocking: Arc::new(Semaphore::new(QUERY_THREADS)),
            attached: Arc::new(Semaphore::new(ATTACH_CAPACITY)),
            attach_blocking: Arc::new(Semaphore::new(ATTACH_THREADS)),
            route_blocking: Arc::new(Semaphore::new(ROUTE_THREADS)),
            stream_setup_blocking: Arc::new(Semaphore::new(STREAM_SETUP_THREADS)),
            origin_blocking: Arc::new(Semaphore::new(ORIGIN_THREADS)),
        }
    }

    // Transitional seam for synchronous frame decoding/routing. A lane waits
    // for each turn, so it cannot enqueue unbounded work behind a slow peer.
    pub(super) async fn route<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, tokio::task::JoinError> {
        run_blocking(self.route_blocking.clone(), job).await
    }

    // A legacy stream bootstrap can serialize and send a large snapshot. It
    // must not consume the permits used to decode and admit normal requests.
    pub(super) async fn stream_setup<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, tokio::task::JoinError> {
        run_blocking(self.stream_setup_blocking.clone(), job).await
    }

    pub(super) async fn origin(
        &self,
        job: impl FnOnce() + Send + 'static,
    ) -> Result<(), tokio::task::JoinError> {
        run_blocking(self.origin_blocking.clone(), job).await
    }

    pub(super) fn business(
        &self,
        state: &Arc<DaemonState>,
        job: impl FnOnce() + Send + 'static,
    ) -> Result<(), WireBackendError> {
        let activity = state.track_operation()?;
        let slot = self.business_slot()?;
        let blocking = self.business_blocking.clone();
        self.runtime.spawn(async move {
            let _ = run_blocking(blocking, move || {
                let (_slot, _activity) = (slot, activity);
                job();
            })
            .await;
        });
        Ok(())
    }

    fn business_slot(&self) -> Result<OwnedSemaphorePermit, WireBackendError> {
        self.business.clone().try_acquire_owned().map_err(|_| {
            WireBackendError::new(
                WireErrorCode::QueueFull,
                "the daemon execution queue is full; retry later",
            )
        })
    }

    pub(super) fn command(&self, job: CommandJob) -> Result<(), WireBackendError> {
        let activity = job.state.track_operation()?;
        let command = self.commands.clone().try_acquire_owned().map_err(|_| {
            WireBackendError::new(
                WireErrorCode::QueueFull,
                "the daemon command queue is full; retry later",
            )
        })?;
        let activity = CommandActivity {
            _operation: activity,
            _command: command,
            _business: self.business_slot()?,
        };
        self.runtime
            .spawn(job.run(self.business_blocking.clone(), activity));
        Ok(())
    }

    pub(super) fn query(&self, job: QueryJob) -> Result<(), WireBackendError> {
        let activity = job.state().track_operation()?;
        let slot = self.query.clone().try_acquire_owned().map_err(|_| {
            WireBackendError::new(
                WireErrorCode::QueueFull,
                "the daemon query queue is full; retry later",
            )
        })?;
        let blocking = self.query_blocking.clone();
        self.runtime.spawn(job.run(blocking, slot, activity));
        Ok(())
    }

    pub(super) fn attach(
        &self,
        receiver: oneshot::Receiver<serde_json::Value>,
        reply: impl FnOnce(Option<serde_json::Value>) + Send + 'static,
    ) -> bool {
        let Ok(slot) = self.attached.clone().try_acquire_owned() else {
            return false;
        };
        let blocking = self.attach_blocking.clone();
        self.runtime.spawn(async move {
            let outcome = wait_for_attach(receiver, ATTACH_TIMEOUT).await;
            let _ = run_blocking(blocking, move || {
                let _slot = slot;
                reply(outcome);
            })
            .await;
        });
        true
    }
}

// Keep both admission permits and shutdown custody until delivery, including
// while the command future is parked without a blocking worker.
pub(super) struct CommandActivity {
    _operation: OperationActivity,
    _command: OwnedSemaphorePermit,
    _business: OwnedSemaphorePermit,
}

async fn wait_for_attach(
    receiver: oneshot::Receiver<serde_json::Value>,
    timeout: Duration,
) -> Option<serde_json::Value> {
    tokio::time::timeout(timeout, receiver).await.ok()?.ok()
}

// Acquire before submitting to Tokio: its blocking queue is unbounded, and
// one class must never occupy the threads reserved for another class.
pub(super) async fn run_blocking<T: Send + 'static>(
    slots: Arc<Semaphore>,
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, tokio::task::JoinError> {
    let permit = slots
        .acquire_owned()
        .await
        .expect("IPC semaphore is never closed");
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        job()
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroUsize, sync::mpsc, time::Instant};

    use octarium_api::{
        Backend, BackendError, Cancellation, Capabilities, Command, CommandResult, Query,
        QueryResult, RequestHandle, ServiceId, SessionHistoryPage, SessionKey,
        SnapshotSubscription, WorkspaceKey,
        events::Wake,
        identity::{RequestId as BackendRequestId, ResourceKey},
        requests::{RequestQueue, RequestReceiver},
    };
    use octarium_protocol::{
        FrameKind, HistoryData, Limits, OPERATION_BACKEND_INFO, OperationName, OperationRequest,
        OperationResult, Outcome, RequestId, decode_payload, deserialize,
    };
    use octarium_wire::{
        WIRE_SCHEMA_VERSION,
        catalog::{
            OPERATION_QUERY, WireQuery, WireQueryRequest, WireQueryResult, WireWorkspacePoll,
        },
        ids::{WireSessionKey, WireWorkspaceKey},
        session::WireMessageKey,
    };

    use super::*;
    use crate::{
        backend::state::tests::fixture_with_dependencies,
        ipc::control::{
            ledger::{Retained, WorkKind},
            serve::admit,
            writer::{CloseReason, Writer},
        },
    };

    const WAIT: Duration = Duration::from_secs(5);
    const ORIGIN: u64 = 17;

    mod commands {
        use std::{collections::HashMap, sync::Mutex};

        use octarium_api::requests::Completion;
        use octarium_transport::{Transport, TransportError};
        use octarium_wire::{
            catalog::{OPERATION_COMMAND, WireCommand, WireCommandRequest, WireCommandResult},
            error::WireErrorCode,
            lifecycle::{
                OPERATION_REQUEST_CANCEL, WireCancelReply, WireCancellation,
                WireRequestCancelRequest,
            },
            registry::{OPERATION_SET_WORKSPACE_ARCHIVED, WireSetWorkspaceArchived},
        };

        use super::*;

        struct PendingCommands {
            handle: octarium_api::BackendHandle,
            queue: RequestQueue<Command, CommandResult>,
            completions: Mutex<HashMap<BackendRequestId, Completion<CommandResult>>>,
        }

        impl Backend for PendingCommands {
            fn identity(&self) -> ServiceId {
                self.handle.identity()
            }

            fn capabilities(&self) -> Capabilities {
                self.handle.capabilities()
            }

            fn command(
                &self,
                command: Command,
            ) -> Result<RequestHandle<CommandResult>, BackendError> {
                let (handle, completion) = self.queue.admit(command)?;
                self.completions
                    .lock()
                    .unwrap()
                    .insert(handle.id().clone(), completion);
                Ok(handle)
            }

            fn query(&self, query: Query) -> Result<RequestHandle<QueryResult>, BackendError> {
                self.handle.query(query)
            }

            fn snapshot_subscribe(
                &self,
                resources: Vec<ResourceKey>,
                wake: Option<Wake>,
            ) -> Result<SnapshotSubscription, BackendError> {
                self.handle.snapshot_subscribe(resources, wake)
            }

            fn cancel(&self, id: &BackendRequestId) -> Result<Cancellation, BackendError> {
                self.completions.lock().unwrap()[id].cancel()
            }
        }

        struct CaptureFrames(mpsc::Sender<Vec<u8>>);

        impl Transport for CaptureFrames {
            fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
                self.0
                    .send(frame.to_vec())
                    .map_err(|_| TransportError::Closed)
            }

            fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
                Err(TransportError::Closed)
            }
        }

        #[test]
        fn parked_commands_leave_control_and_cancel_responsive_without_releasing_the_workspace_fence()
         {
            let (_dir, state, workspace) = acquired_workspace();
            let handle = state.handle(ORIGIN, &workspace).unwrap();
            let (queue, commands) =
                RequestQueue::bounded(handle.identity(), NonZeroUsize::new(16).unwrap());
            state.replace_workspace_handle(
                &workspace,
                Arc::new(PendingCommands {
                    handle,
                    queue,
                    completions: Mutex::default(),
                }),
            );
            let state = Arc::new(state);
            let runtime = runtime();
            let tasks = IpcTasks::new(runtime.handle().clone());
            let (send, replies) = mpsc::channel();
            let (done, _exited) = mpsc::channel();
            let (writer, join) =
                Writer::spawn_test_lane(Box::new(CaptureFrames(send)), Limits::default(), done);
            let arguments = serde_json::to_value(WireCommandRequest {
                schema: WIRE_SCHEMA_VERSION,
                workspace: WireWorkspaceKey::from(&workspace),
                command: WireCommand::CreateSession {
                    workspace: WireWorkspaceKey::from(&workspace),
                },
                permission_grant: None,
                recovery_grant: None,
            })
            .unwrap();
            let submit = |operation| admit(&state, &tasks, ORIGIN, operation, writer.clone());
            let cancel = |sequence, target| {
                request(
                    &state,
                    sequence,
                    OPERATION_REQUEST_CANCEL,
                    serde_json::to_value(WireRequestCancelRequest {
                        schema: WIRE_SCHEMA_VERSION,
                        sequence: target,
                    })
                    .unwrap(),
                )
            };

            const PARKED: usize = BUSINESS_THREADS + 1;
            let mut pending = Vec::new();
            for sequence in 1..=PARKED as u64 {
                let operation = request(&state, sequence, OPERATION_COMMAND, arguments.clone());
                submit(operation.clone());
                pending.push(
                    commands
                        .recv_timeout(WAIT)
                        .expect("another command must be admitted before the first completes")
                        .completion,
                );
                if sequence == 1 {
                    submit(operation); // Attach, never admit a second backend mutation.
                }
            }

            submit(request(
                &state,
                100,
                OPERATION_BACKEND_INFO,
                serde_json::Value::Null,
            ));
            let reply = receive(&replies);
            assert_eq!(reply.id.sequence, 100);
            assert!(matches!(reply.outcome, Outcome::Completed { .. }));

            let mut stale_version = state.registry_snapshot().unwrap().version.unwrap();
            stale_version.revision = stale_version.revision.wrapping_add(1);
            let archive = |seq| {
                request(
                    &state,
                    seq,
                    OPERATION_SET_WORKSPACE_ARCHIVED,
                    serde_json::to_value(WireSetWorkspaceArchived {
                        schema: WIRE_SCHEMA_VERSION,
                        service: state.bootstrap().service,
                        workspace: WireWorkspaceKey::from(&workspace),
                        version: stale_version.clone(),
                        archived: true,
                    })
                    .unwrap(),
                )
            };
            submit(archive(101));
            let reply = receive(&replies);
            assert_eq!(reply.id.sequence, 101);
            let Outcome::Failed { error } = reply.outcome else {
                panic!("archive must stay fenced")
            };
            assert_eq!(
                WireErrorCode::from_name(&error.code),
                Some(WireErrorCode::Busy)
            );

            submit(cancel(102, 1));
            let mut cancelled_replies = 0;
            let mut cancel_receipts = 0;
            for _ in 0..3 {
                let reply = receive(&replies);
                match (reply.id.sequence, reply.outcome) {
                    (1, Outcome::Cancelled) => cancelled_replies += 1,
                    (102, Outcome::Completed { body }) => {
                        cancel_receipts += 1;
                        let cancel: WireCancelReply = serde_json::from_value(body).unwrap();
                        assert_eq!(cancel.sequence, 1);
                        assert_eq!(
                            cancel.cancellation,
                            WireCancellation::CancelledBeforeExecution
                        );
                    }
                    reply => panic!("unexpected cancellation reply: {reply:?}"),
                }
            }
            assert_eq!((cancelled_replies, cancel_receipts), (2, 1));
            assert!(!pending.remove(0).begin_execution().unwrap());

            let early_sequence = PARKED as u64 + 1;
            submit(cancel(103, early_sequence));
            let reply = receive(&replies);
            assert_eq!(reply.id.sequence, 103);
            let Outcome::Completed { body } = reply.outcome else {
                panic!("expected early cancel receipt")
            };
            assert_eq!(
                serde_json::from_value::<WireCancelReply>(body)
                    .unwrap()
                    .cancellation,
                WireCancellation::OutcomeUncertain
            );
            submit(request(
                &state,
                early_sequence,
                OPERATION_COMMAND,
                arguments,
            ));
            let early = commands.recv_timeout(WAIT).unwrap().completion;
            let reply = receive(&replies);
            assert_eq!(reply.id.sequence, early_sequence);
            assert!(matches!(reply.outcome, Outcome::Cancelled));
            assert!(!early.begin_execution().unwrap());

            for (index, completion) in pending.into_iter().enumerate() {
                assert!(completion.begin_execution().unwrap());
                assert!(
                    completion
                        .complete(Ok(CommandResult::Applied {
                            revision: index as u64 + 1
                        }))
                        .unwrap()
                );
            }
            let mut seen = std::collections::BTreeSet::new();
            for _ in 1..PARKED {
                let reply = receive(&replies);
                assert!(
                    seen.insert(reply.id.sequence),
                    "original receipt delivered twice"
                );
                let Outcome::Completed { body } = reply.outcome else {
                    panic!("expected original command receipt")
                };
                assert_eq!(
                    serde_json::from_value::<WireCommandResult>(body).unwrap(),
                    WireCommandResult::Applied {
                        revision: reply.id.sequence - 1
                    }
                );
            }
            assert_eq!(seen, (2..=PARKED as u64).collect());
            assert!(commands.try_recv().is_err(), "duplicate must not execute");
            submit(archive(104));
            let reply = receive(&replies);
            assert_eq!(reply.id.sequence, 104);
            let Outcome::Failed { error } = reply.outcome else {
                panic!("archive must check the registry revision")
            };
            assert_eq!(
                WireErrorCode::from_name(&error.code),
                Some(WireErrorCode::StaleRevision)
            );
            state.shutdown().unwrap();
            writer.close(CloseReason::EndOfStream);
            join.join().unwrap();
        }
    }

    struct PendingQueries {
        handle: octarium_api::BackendHandle,
        queue: RequestQueue<Query, QueryResult>,
    }

    impl Backend for PendingQueries {
        fn identity(&self) -> ServiceId {
            self.handle.identity()
        }
        fn capabilities(&self) -> Capabilities {
            self.handle.capabilities()
        }
        fn query(&self, query: Query) -> Result<RequestHandle<QueryResult>, BackendError> {
            self.queue.submit(query)
        }
        fn history_page_query(
            &self,
            query: Query,
            owner: octarium_api::backend::HistoryPageOwner,
        ) -> Result<RequestHandle<QueryResult>, BackendError> {
            assert!(owner.is_open());
            self.queue.submit(query)
        }
        fn command(&self, _: Command) -> Result<RequestHandle<CommandResult>, BackendError> {
            panic!("unexpected command")
        }
        fn snapshot_subscribe(
            &self,
            _: Vec<ResourceKey>,
            _: Option<Wake>,
        ) -> Result<SnapshotSubscription, BackendError> {
            panic!("unexpected subscription")
        }
        fn cancel(&self, _: &BackendRequestId) -> Result<Cancellation, BackendError> {
            panic!("unexpected cancellation")
        }
    }

    fn acquired_workspace() -> (tempfile::TempDir, DaemonState, WorkspaceKey) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let (dir, state, workspace) =
            fixture_with_dependencies(dir, root, crate::agents::fixture_dependencies());
        let deadline = Instant::now() + WAIT;
        state.register_close_owner(ORIGIN);
        let mut poll = state.acquire(ORIGIN, &workspace);
        loop {
            match poll {
                WireWorkspacePoll::Ready { .. } => break,
                WireWorkspacePoll::Pending { ticket } => {
                    assert!(Instant::now() < deadline, "fixture acquisition timed out");
                    std::thread::sleep(Duration::from_millis(2));
                    poll = state.poll(ORIGIN, ticket);
                }
                other => panic!("fixture acquisition failed: {other:?}"),
            }
        }
        (dir, state, workspace)
    }

    fn fixture() -> (
        tempfile::TempDir,
        Arc<DaemonState>,
        WorkspaceKey,
        RequestReceiver<Query, QueryResult>,
    ) {
        let (dir, state, workspace) = acquired_workspace();
        state.register_close_owner(ORIGIN);
        let handle = state.handle(ORIGIN, &workspace).unwrap();
        let (queue, received) =
            RequestQueue::bounded(handle.identity(), NonZeroUsize::new(16).unwrap());
        state.replace_workspace_handle(&workspace, Arc::new(PendingQueries { handle, queue }));
        (dir, Arc::new(state), workspace, received)
    }

    fn request(
        state: &DaemonState,
        sequence: u64,
        name: &str,
        arguments: serde_json::Value,
    ) -> OperationRequest {
        OperationRequest {
            id: RequestId::new(
                state.info().backend_id.clone(),
                state.info().epoch,
                sequence,
            ),
            name: OperationName::new(name).unwrap(),
            arguments,
        }
    }

    fn receive(receiver: &mpsc::Receiver<Vec<u8>>) -> OperationResult {
        let frame = receiver.recv_timeout(WAIT).expect("operation must reply");
        let (_, payload) = decode_payload(&frame, &Limits::default()).unwrap();
        deserialize(payload).unwrap()
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(IPC_BLOCKING_THREADS)
            .enable_time()
            .build()
            .unwrap()
    }

    #[test]
    fn pending_queries_and_duplicates_do_not_occupy_business_workers() {
        let (_dir, state, workspace, received) = fixture();
        let runtime = runtime();
        let tasks = IpcTasks::new(runtime.handle().clone());
        let (send, replies) = mpsc::sync_channel(32);
        let writer = Writer::for_test(send, Limits::default());
        let arguments = serde_json::to_value(WireQueryRequest {
            schema: WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(&workspace),
            query: WireQuery::Agents,
        })
        .unwrap();
        // Admit more receipts than there are query blocking workers, without
        // completing any of them. A blocking receipt wait would stall this loop.
        const PENDING: usize = QUERY_THREADS + 1;
        let mut pending = Vec::new();
        for sequence in 1..=PENDING as u64 {
            let operation = request(&state, sequence, OPERATION_QUERY, arguments.clone());
            admit(&state, &tasks, ORIGIN, operation.clone(), writer.clone());
            pending.push(
                received
                    .recv_timeout(WAIT)
                    .expect("backend query admission")
                    .completion,
            );
            admit(&state, &tasks, ORIGIN, operation, writer.clone());
        }

        let probe = request(&state, 100, OPERATION_BACKEND_INFO, serde_json::Value::Null);
        admit(&state, &tasks, ORIGIN, probe, writer);
        let reply = receive(&replies);
        assert_eq!(reply.id.sequence, 100);
        assert!(matches!(reply.outcome, Outcome::Completed { .. }));

        for completion in pending {
            assert!(completion.begin_execution().unwrap());
            assert!(
                completion
                    .complete(Ok(QueryResult::Agents(Vec::new())))
                    .unwrap()
            );
        }
        let mut counts = [0; PENDING];
        for _ in 0..2 * PENDING {
            let reply = receive(&replies);
            let Outcome::Completed { body } = reply.outcome else {
                panic!("query did not complete")
            };
            assert!(
                matches!(serde_json::from_value::<WireQueryResult>(body).unwrap(), WireQueryResult::Agents(agents) if agents.is_empty())
            );
            counts[(reply.id.sequence - 1) as usize] += 1;
        }
        assert_eq!(counts, [2; PENDING]);
        assert!(received.try_recv().is_err(), "duplicates never re-execute");
        state.shutdown().unwrap();
    }

    #[test]
    fn history_page_has_only_one_body_and_retains_a_refusal_to_replay() {
        let (_dir, state, workspace, received) = fixture();
        let runtime = runtime();
        let tasks = IpcTasks::new(runtime.handle().clone());
        let (send, replies) = mpsc::sync_channel(8);
        let limits = Limits::default();
        let writer = Writer::for_test(send, limits);
        let session = SessionKey {
            workspace: workspace.clone(),
            session: octarium_domain::SessionId("history-fixture".into()),
        };
        let operation = request(
            &state,
            1,
            OPERATION_QUERY,
            serde_json::to_value(WireQueryRequest {
                schema: WIRE_SCHEMA_VERSION,
                workspace: WireWorkspaceKey::from(&workspace),
                query: WireQuery::SessionHistoryPage {
                    session: WireSessionKey::from(&session),
                    before: None,
                    anchor: None,
                    strict_anchor: false,
                },
            })
            .unwrap(),
        );
        admit(&state, &tasks, ORIGIN, operation.clone(), writer.clone());
        let completion = received.recv_timeout(WAIT).unwrap().completion;
        admit(&state, &tasks, ORIGIN, operation.clone(), writer.clone());
        assert!(completion.begin_execution().unwrap());
        assert!(
            completion
                .complete(Ok(QueryResult::SessionHistoryPage(Arc::new(
                    SessionHistoryPage {
                        session,
                        service: completion.id().service.clone(),
                        incarnation: 1,
                        view: "test-view".into(),
                        entries: Vec::new(),
                        next_older: None,
                        continuity: None,
                        source_bytes: 0,
                        scanned_bytes: 0,
                    }
                ))))
                .unwrap()
        );

        let mut body = Vec::new();
        loop {
            let frame = replies.recv_timeout(WAIT).unwrap();
            let (header, payload) = decode_payload(&frame, &limits).unwrap();
            assert_eq!(header.kind, FrameKind::HistoryData);
            let fragment = HistoryData::decode(payload).unwrap();
            assert_eq!(fragment.sequence, 1);
            assert_eq!(fragment.offset, body.len() as u64);
            if fragment.bytes.is_empty() {
                break;
            }
            body.extend_from_slice(fragment.bytes);
        }
        assert!(matches!(
            deserialize::<WireQueryResult>(&body).unwrap(),
            WireQueryResult::SessionHistoryPage(_)
        ));
        state.quiesce(WAIT);
        assert!(matches!(
            state.ledger().outcome(ORIGIN, &operation.id),
            Some(Retained::Completed(_, WorkKind::HistoryPage))
        ));
        assert!(
            replies.try_recv().is_err(),
            "no reply for the pending duplicate"
        );
        // The request ID owns the lane; a duplicate cannot force a priority receipt
        // by presenting the same ID as a command.
        let duplicate = OperationRequest {
            name: OperationName::new(octarium_wire::catalog::OPERATION_COMMAND).unwrap(),
            ..operation
        };
        admit(&state, &tasks, ORIGIN, duplicate, writer);
        let Outcome::Failed { error } = receive(&replies).outcome else {
            panic!("history must not replay")
        };
        assert_eq!(error.code, "result_not_retained");
        assert!(received.try_recv().is_err(), "history must not re-execute");
        state.shutdown().unwrap();
    }

    #[test]
    fn exact_history_is_delivered_once_and_never_replayed() {
        let (_dir, state, workspace, received) = fixture();
        let runtime = runtime();
        let tasks = IpcTasks::new(runtime.handle().clone());
        let (send, replies) = mpsc::sync_channel(8);
        let writer = Writer::for_test(send, Limits::default());
        let session = SessionKey {
            workspace: workspace.clone(),
            session: octarium_domain::SessionId("history-fixture".into()),
        };
        let operation = request(
            &state,
            1,
            OPERATION_QUERY,
            serde_json::to_value(WireQueryRequest {
                schema: WIRE_SCHEMA_VERSION,
                workspace: WireWorkspaceKey::from(&workspace),
                query: WireQuery::History {
                    session: WireSessionKey::from(&session),
                    since: None,
                },
            })
            .unwrap(),
        );
        admit(&state, &tasks, ORIGIN, operation.clone(), writer.clone());
        let completion = received.recv_timeout(WAIT).unwrap().completion;
        admit(&state, &tasks, ORIGIN, operation.clone(), writer.clone());
        assert!(completion.begin_execution().unwrap());
        assert!(
            completion
                .complete(Ok(QueryResult::History(
                    octarium_domain::session::history::HistoryBatch {
                        entries: Vec::new(),
                        leaf_id: None,
                        usage: None,
                        hooks: Vec::new(),
                        hook_retention: None,
                    }
                )))
                .unwrap()
        );

        // A non-paged exact history is one ordinary result envelope, not chunks.
        let frame = replies.recv_timeout(WAIT).unwrap();
        let (header, payload) = decode_payload(&frame, &Limits::default()).unwrap();
        assert_eq!(header.kind, FrameKind::Result);
        let value: serde_json::Value = deserialize(payload).unwrap();
        assert_eq!(value["outcome"]["status"], "completed");
        assert_eq!(value["outcome"]["body"]["kind"], "history");
        state.quiesce(WAIT);
        assert!(matches!(
            state.ledger().outcome(ORIGIN, &operation.id),
            Some(Retained::Completed(_, WorkKind::HistoryPage))
        ));
        assert!(
            replies.try_recv().is_err(),
            "no reply for the pending duplicate"
        );
        let duplicate = OperationRequest {
            name: OperationName::new(octarium_wire::catalog::OPERATION_COMMAND).unwrap(),
            ..operation
        };
        admit(&state, &tasks, ORIGIN, duplicate, writer);
        let Outcome::Failed { error } = receive(&replies).outcome else {
            panic!("exact history must not replay")
        };
        assert_eq!(error.code, "result_not_retained");
        assert!(received.try_recv().is_err(), "history must not re-execute");
        state.shutdown().unwrap();
    }

    #[test]
    fn history_around_streams_across_chunks_and_never_replays() {
        let (_dir, state, workspace, received) = fixture();
        let runtime = runtime();
        let tasks = IpcTasks::new(runtime.handle().clone());
        let session = SessionKey {
            workspace: workspace.clone(),
            session: octarium_domain::SessionId("history-fixture".into()),
        };
        let (send, replies) = mpsc::sync_channel(16);
        let limits = Limits {
            max_control_frame: 1024,
            max_chunked_bytes: 1024,
            ..Limits::default()
        };
        let writer = Writer::for_test(send, limits);
        let operation = request(
            &state,
            1,
            OPERATION_QUERY,
            serde_json::to_value(WireQueryRequest {
                schema: WIRE_SCHEMA_VERSION,
                workspace: WireWorkspaceKey::from(&workspace),
                query: WireQuery::SessionHistoryAround {
                    target: WireMessageKey {
                        session: WireSessionKey::from(&session),
                        source_epoch: 1,
                        native_session: "fixture".into(),
                        entry_id: "entry".into(),
                    },
                },
            })
            .unwrap(),
        );
        admit(&state, &tasks, ORIGIN, operation.clone(), writer.clone());
        let completion = received.recv_timeout(WAIT).unwrap().completion;
        let raw = serde_json::json!({"type": "custom", "data": "x".repeat(2048)});
        let page = Arc::new(SessionHistoryPage {
            session: session.clone(),
            service: completion.id().service.clone(),
            incarnation: 1,
            view: "test-view".into(),
            entries: vec![octarium_domain::session::history::SessionEntry {
                meta: octarium_domain::session::history::EntryMeta::new(None, None, None, raw),
                kind: octarium_domain::session::history::SessionEntryKind::CustomState {
                    custom_type: None,
                },
            }],
            next_older: None,
            continuity: None,
            source_bytes: 2048,
            scanned_bytes: 2048,
        });
        assert!(completion.begin_execution().unwrap());
        assert!(
            completion
                .complete(Ok(QueryResult::SessionHistoryPage(page)))
                .unwrap()
        );
        let mut body = Vec::new();
        loop {
            let frame = replies.recv_timeout(WAIT).unwrap();
            let (header, payload) = decode_payload(&frame, &limits).unwrap();
            assert_eq!(header.kind, FrameKind::HistoryData);
            let fragment = HistoryData::decode(payload).unwrap();
            assert_eq!(fragment.sequence, 1);
            assert_eq!(fragment.offset, body.len() as u64);
            if fragment.bytes.is_empty() {
                break;
            }
            body.extend_from_slice(fragment.bytes);
        }
        assert!(matches!(
            deserialize::<WireQueryResult>(&body).unwrap(),
            WireQueryResult::SessionHistoryPage(_)
        ));
        state.quiesce(WAIT);
        admit(&state, &tasks, ORIGIN, operation, writer);
        let Outcome::Failed { error } = receive(&replies).outcome else {
            panic!("history must not replay")
        };
        assert_eq!(error.code, "result_not_retained");
        assert!(received.try_recv().is_err(), "history must not re-execute");

        // Non-paged history above the negotiated ceiling still fails oversized and does not replay.
        let (send, replies) = mpsc::sync_channel(8);
        let writer = Writer::for_test(send, limits);
        let operation = request(
            &state,
            2,
            OPERATION_QUERY,
            serde_json::to_value(WireQueryRequest {
                schema: WIRE_SCHEMA_VERSION,
                workspace: WireWorkspaceKey::from(&workspace),
                query: WireQuery::History {
                    session: WireSessionKey::from(&session),
                    since: None,
                },
            })
            .unwrap(),
        );
        admit(&state, &tasks, ORIGIN, operation.clone(), writer.clone());
        let completion = received.recv_timeout(WAIT).unwrap().completion;
        let raw = serde_json::json!({"type": "custom", "data": "x".repeat(2048)});
        assert!(completion.begin_execution().unwrap());
        assert!(
            completion
                .complete(Ok(QueryResult::History(
                    octarium_domain::session::history::HistoryBatch {
                        entries: vec![octarium_domain::session::history::SessionEntry {
                            meta: octarium_domain::session::history::EntryMeta::new(
                                None, None, None, raw,
                            ),
                            kind:
                                octarium_domain::session::history::SessionEntryKind::CustomState {
                                    custom_type: None,
                                },
                        }],
                        leaf_id: None,
                        usage: None,
                        hooks: Vec::new(),
                        hook_retention: None,
                    }
                )))
                .unwrap()
        );
        let Outcome::Failed { error } = receive(&replies).outcome else {
            panic!("non-paged oversized history must fail")
        };
        assert_eq!(error.code, "oversized");
        state.quiesce(WAIT);
        admit(&state, &tasks, ORIGIN, operation, writer);
        let Outcome::Failed { error } = receive(&replies).outcome else {
            panic!("oversized history must not replay")
        };
        assert_eq!(error.code, "oversized");
        assert!(received.try_recv().is_err(), "history must not re-execute");
        state.shutdown().unwrap();
    }

    #[test]
    fn disconnected_query_still_completes_without_recreating_its_ledger_entry() {
        let (_dir, state, workspace, received) = fixture();
        let runtime = runtime();
        let tasks = IpcTasks::new(runtime.handle().clone());
        let (send, replies) = mpsc::sync_channel(8);
        let writer = Writer::for_test(send, Limits::default());
        let operation = request(
            &state,
            1,
            OPERATION_QUERY,
            serde_json::to_value(WireQueryRequest {
                schema: WIRE_SCHEMA_VERSION,
                workspace: WireWorkspaceKey::from(&workspace),
                query: WireQuery::Agents,
            })
            .unwrap(),
        );
        admit(&state, &tasks, ORIGIN, operation.clone(), writer.clone());
        let completion = received.recv_timeout(WAIT).unwrap().completion;
        admit(&state, &tasks, ORIGIN, operation.clone(), writer.clone());
        state.release_origin(ORIGIN);
        writer.close(CloseReason::EndOfStream);

        assert!(completion.begin_execution().unwrap());
        assert!(
            completion
                .complete(Ok(QueryResult::Agents(Vec::new())))
                .unwrap()
        );
        state.quiesce(WAIT);
        assert!(state.ledger().outcome(ORIGIN, &operation.id).is_none());
        state.shutdown().unwrap();
        // The abandoned duplicate may try to send Unknown before close wins;
        // no successful original reply should follow EOF.
        while let Ok(frame) = replies.try_recv() {
            let (_, payload) = decode_payload(&frame, &Limits::default()).unwrap();
            assert!(matches!(
                deserialize::<OperationResult>(payload).unwrap().outcome,
                Outcome::Unknown { .. }
            ));
        }
    }

    #[tokio::test]
    async fn duplicate_wait_distinguishes_delivery_from_timeout_or_abandon() {
        let (send, receive) = oneshot::channel();
        send.send(serde_json::json!(42)).unwrap();
        assert_eq!(
            wait_for_attach(receive, WAIT).await,
            Some(serde_json::json!(42))
        );

        let (send, receive) = oneshot::channel();
        drop(send);
        assert_eq!(wait_for_attach(receive, WAIT).await, None);

        let (send, receive) = oneshot::channel();
        assert_eq!(wait_for_attach(receive, Duration::ZERO).await, None);
        assert!(send.is_closed());
    }
}
