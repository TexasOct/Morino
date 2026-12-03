use std::{num::NonZeroUsize, sync::mpsc, time::Instant};

use octarium_api::{
    Backend, BackendError, Cancellation, Capabilities, Command, CommandResult, Query, QueryResult,
    RequestHandle, ServiceId, SessionHistoryPage, SessionKey, SnapshotSubscription, WorkspaceKey,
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
    catalog::{OPERATION_QUERY, WireQuery, WireQueryRequest, WireQueryResult, WireWorkspacePoll},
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

mod commands;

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
fn history_around_keeps_only_status_or_the_actual_delivery_error() {
    let (_dir, state, workspace, received) = fixture();
    let runtime = runtime();
    let tasks = IpcTasks::new(runtime.handle().clone());
    let session = SessionKey {
        workspace: workspace.clone(),
        session: octarium_domain::SessionId("history-fixture".into()),
    };
    for (seq, oversized) in [(1, false), (2, true)] {
        let (send, replies) = mpsc::sync_channel(8);
        let limits = if oversized {
            Limits {
                max_control_frame: 1024,
                max_chunked_bytes: 1024,
                ..Limits::default()
            }
        } else {
            Limits::default()
        };
        let writer = Writer::for_test(send, limits);
        let operation = request(
            &state,
            seq,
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
        let first = receive(&replies).outcome;
        state.quiesce(WAIT);
        let replay_code = if oversized {
            let Outcome::Failed { error } = first else {
                panic!("history above the negotiated ceiling must be refused");
            };
            assert_eq!(error.code, "oversized");
            "oversized"
        } else {
            let Outcome::Completed { body } = first else {
                panic!("the original request must get its history");
            };
            assert!(matches!(
                serde_json::from_value(body).unwrap(),
                WireQueryResult::SessionHistoryPage(_)
            ));
            "result_not_retained"
        };
        admit(&state, &tasks, ORIGIN, operation, writer);
        let Outcome::Failed { error } = receive(&replies).outcome else {
            panic!("history must not replay")
        };
        assert_eq!(error.code, replay_code);
        assert!(received.try_recv().is_err(), "history must not re-execute");
    }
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
