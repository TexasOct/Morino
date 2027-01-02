//! The business reader owns frame order and origin lifetime. The writer task
//! alone owns frame delivery.
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use anyhow::{Context, Result};
use morino_protocol::{
    CHUNK_REASSEMBLY_TIMEOUT, ChunkAssembler, ErrorBody, FrameHeader, FrameKind, HEADER_BYTES,
    OperationRequest, OperationResult, Outcome, RequestId, decode_payload, deserialize,
    encode_payload,
};
use morino_transport::{Session, Transport, TransportError};
use morino_wire::{
    self as wire,
    catalog::{OPERATION_COMMAND, OPERATION_QUERY, OPERATION_REGISTRY_COMMAND},
    error::{WireBackendError, WireErrorCode},
    git::OPERATION_GIT_CANCEL,
    observe::OPERATION_VERIFY_VIEWPORT_SOURCE,
    pty::{
        OPERATION_PTY_OUTPUT_ATTACH, OPERATION_PTY_OUTPUT_ATTACH_WITH_STATUS, WirePtyOutputAttach,
    },
};
use serde_json::Value;
use tokio::sync::watch;

use super::{
    NEXT_ORIGIN,
    command::CommandJob,
    intent_ledger::{IntentAdmission, IntentKey, sha256_fingerprint},
    ledger::{Admission, WorkKind},
    query::QueryJob,
    tasks::IpcTasks,
    upload,
    writer::{CloseReason, Writer},
};
use crate::{
    backend::state::DaemonState,
    ipc::{dispatch, outcome, streams::StreamRegistry, unix::UnixHalf},
};

/// Serve one completed handshake until the peer closes the lane.
pub(crate) async fn serve(
    reader: UnixHalf,
    output: UnixHalf,
    cancel: Box<dyn Transport>,
    (session, policy): (Session, crate::ipc::auth::AdmissionPolicy),
    state: Arc<DaemonState>,
    tasks: IpcTasks,
    mut stop: watch::Receiver<bool>,
) -> Result<()> {
    let origin = NEXT_ORIGIN.fetch_add(1, Ordering::Relaxed);
    let presence = state.register_origin_presence(origin);
    let (writer, mut send) = Writer::start_with_presence(output, cancel, session.limits, presence);
    let origin = Arc::new(Origin {
        state,
        streams: StreamRegistry::new(),
        id: origin,
    });
    let paired_device_id = match &policy {
        crate::ipc::auth::AdmissionPolicy::PairedDevice(id) => Some(id.clone()),
        _ => None,
    };
    let routing = Routing {
        origin,
        session,
        can_manage_host: matches!(policy, crate::ipc::auth::AdmissionPolicy::LocalToken(_)),
        can_manage_pairing: matches!(
            policy,
            crate::ipc::auth::AdmissionPolicy::LocalToken(_)
                | crate::ipc::auth::AdmissionPolicy::PairedDevice(_)
        ),
        paired_device_id,
        authenticated: !matches!(policy, crate::ipc::auth::AdmissionPolicy::RemoteNoAuth),
        tasks: tasks.clone(),
        writer: writer.clone(),
    };
    // Close before releasing the origin if the connection task is aborted.
    let _close_on_drop = CloseOnDrop(writer.clone());
    let mut sender_joined = false;
    let served = {
        let reading = routing.read(reader);
        tokio::pin!(reading);
        tokio::select! {
            biased;
            () = async { let _ = stop.wait_for(|stop| *stop).await; } => {
                writer.close(CloseReason::DaemonShutdown);
                reading.await
            }
            result = &mut send => {
                sender_joined = true;
                if result.is_err() {
                    writer.close(CloseReason::WriterGone);
                }
                reading.await
            }
            result = &mut reading => result,
        }
    };
    writer.close(if served.is_ok() {
        CloseReason::EndOfStream
    } else {
        CloseReason::Protocol
    });
    if !sender_joined {
        let _ = send.await;
    }
    tasks
        .origin(move || drop(routing))
        .await
        .context("releasing a business origin")?;
    served
}

struct CloseOnDrop(Writer);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close(CloseReason::EndOfStream);
    }
}

struct Origin {
    state: Arc<DaemonState>,
    streams: StreamRegistry,
    id: u64,
}

// Only the reader and its ordered routing turns own this guard. Accepted
// backend work has its own lifetime and cannot keep the connection registered.
// Even if the reader is aborted, the last in-progress turn releases the origin.
impl Drop for Origin {
    fn drop(&mut self) {
        self.state.release_origin(self.id);
        self.streams.shutdown();
    }
}

#[derive(Clone)]
struct Routing {
    origin: Arc<Origin>,
    session: Session,
    can_manage_host: bool,
    can_manage_pairing: bool,
    paired_device_id: Option<String>,
    authenticated: bool,
    tasks: IpcTasks,
    writer: Writer,
}

impl Routing {
    async fn read(&self, mut lane: UnixHalf) -> Result<()> {
        let origin = self.origin.clone();
        let writer = self.writer.clone();
        let (can_manage_host, can_manage_pairing) = (self.can_manage_host, self.can_manage_pairing);
        let wire_schema = self.session.wire_schema;
        let paired_device_id = self.paired_device_id.clone();
        self.tasks
            .origin(move || {
                if !writer.is_closed() {
                    origin.state.register_close_owner(origin.id);
                    origin.state.register_origin_capabilities(
                        origin.id,
                        can_manage_host,
                        can_manage_pairing,
                    );
                    origin
                        .state
                        .register_origin_wire_schema(origin.id, wire_schema);
                    if let Some(device_id) = paired_device_id {
                        origin.state.register_origin_device(origin.id, device_id);
                    }
                    origin.state.files.register_origin(origin.id);
                }
            })
            .await
            .context("registering a business origin")?;
        let mut chunks =
            ChunkAssembler::for_connection(8, CHUNK_REASSEMBLY_TIMEOUT, &self.session.limits);
        loop {
            // No timer wakeup for an idle connection without partial uploads.
            let frame = tokio::select! {
                () = self.writer.terminated() => return Ok(()),
                result = lane.receive() => match result {
                    Ok(frame) => frame,
                    Err(TransportError::Closed) => return Ok(()),
                    Err(error) => {
                        self.writer.close_with(CloseReason::ReadTransport, Some(&error));
                        return Err(error).context("receiving a frame");
                    }
                },
                () = tokio::time::sleep(Duration::from_millis(200)), if !chunks.is_empty() => {
                    chunks = self.route(chunks, None).await?;
                    continue;
                }
            };
            if self.writer.is_closed() {
                return Ok(());
            }
            // The buffered decoder can produce multiple ready frames without an
            // I/O await. Yield cooperatively even for a stream of small Pings.
            tokio::task::consume_budget().await;
            let (header, payload) = decode_payload(&frame, &self.session.limits)?;
            if header.kind == FrameKind::Ping {
                let reply = encode_payload(
                    FrameKind::Pong,
                    header.channel,
                    payload,
                    &self.session.limits,
                )?;
                if !self.writer.enqueue_pong_async(reply).await && !self.writer.is_closed() {
                    crate::logging::heartbeat_delayed();
                }
                if chunks.is_empty() {
                    continue;
                }
                chunks = self.route(chunks, None).await?;
            } else {
                chunks = self.route(chunks, Some((header, frame))).await?;
            }
        }
    }

    async fn route(
        &self,
        mut chunks: ChunkAssembler,
        frame: Option<(FrameHeader, Vec<u8>)>,
    ) -> Result<ChunkAssembler> {
        let routing = self.clone();
        let (chunks, stream) = self
            .tasks
            .route(move || -> Result<_> {
                let mut stream = None;
                if !routing.writer.is_closed() {
                    let immediate = routing.writer.without_wait();
                    upload::expire_uploads(&mut chunks, &immediate);
                    if let Some((header, frame)) = frame
                        && !immediate.is_closed()
                    {
                        stream = routing.route_frame(
                            &mut chunks,
                            header,
                            &frame[HEADER_BYTES..],
                            &immediate,
                        )?;
                    }
                }
                Ok((chunks, stream))
            })
            .await
            .context("routing a business frame")??;
        if let Some(request) = stream {
            let routing = self.clone();
            self.tasks
                .stream_setup(move || {
                    if !routing.writer.is_closed() {
                        let origin = &routing.origin;
                        let result = origin.streams.route(
                            &origin.state,
                            origin.id,
                            request,
                            &routing.writer,
                            &routing.session.limits,
                            routing.session.wire_schema,
                        );
                        debug_assert!(result.is_none(), "stream routing classification disagrees");
                    }
                })
                .await
                .context("routing stream control")?;
        }
        Ok(chunks)
    }

    fn route_frame(
        &self,
        chunks: &mut ChunkAssembler,
        header: FrameHeader,
        payload: &[u8],
        immediate: &Writer,
    ) -> Result<Option<OperationRequest>> {
        let request = match header.kind {
            FrameKind::Request => Some(deserialize(payload)?),
            FrameKind::Chunk => {
                upload::handle_chunk(payload, chunks, &self.session.limits, immediate)?
            }
            FrameKind::Cancel => {
                upload::handle_cancel(payload, chunks)?;
                None
            }
            kind => {
                eprintln!(
                    "ignoring {kind:?} from {} on channel {}",
                    self.session.server.backend_id,
                    header.channel.get()
                );
                None
            }
        };
        if let Some(request) = request.filter(|_| !immediate.is_closed()) {
            if !self.authenticated
                && matches!(
                    request.name.as_str(),
                    wire::workspace::browser_links::OPERATION
                        | wire::notifications::OPERATION_NOTIFICATIONS_COMMAND
                        | wire::notifications::OPERATION_OBSERVE_NOTIFICATIONS
                        | wire::host_paths::OPERATION_HOST_BROWSE_DIRECTORIES
                        | wire::host_paths::OPERATION_HOST_CREATE_DIRECTORY
                        | wire::host_paths::OPERATION_HOST_CLONE_REPOSITORY
                )
            {
                immediate.send_failed(
                    request.id,
                    WireBackendError::new(
                        WireErrorCode::Denied,
                        "this action requires an authenticated connection",
                    ),
                );
                return Ok(None);
            }
            if !self.can_manage_host
                && matches!(
                    request.name.as_str(),
                    wire::registry::OPERATION_SET_PROJECT_ARCHIVED
                        | wire::registry::OPERATION_SET_HOST_NAME
                        | wire::local_tls::OPERATION_LOCAL_TLS_SETTINGS
                        | wire::local_tls::OPERATION_LOCAL_TLS_ENROLL
                )
            {
                immediate.send_failed(
                    request.id,
                    WireBackendError::new(
                        WireErrorCode::Rejected,
                        "this action requires an authenticated local connection",
                    ),
                );
                return Ok(None);
            }
            if !self.can_manage_pairing
                && matches!(
                    request.name.as_str(),
                    wire::pairing::OPERATION_PAIRING_BEGIN
                        | wire::pairing::OPERATION_PAIRING_STATUS
                        | wire::pairing::OPERATION_PAIRING_DECIDE
                        | wire::pairing::OPERATION_PAIRING_CANCEL
                        | wire::pairing::OPERATION_PAIRING_REVOKE
                        | wire::pairing::OPERATION_TRANSPORTS_GET
                        | wire::pairing::OPERATION_TRANSPORT_DIRECT_SET
                        | wire::pairing::OPERATION_TRANSPORT_UPSERT
                        | wire::pairing::OPERATION_TRANSPORT_UPDATE
                        | wire::pairing::OPERATION_TRANSPORT_REMOVE
                        | wire::pairing::OPERATION_DEVICE_ROUTES_GET
                        | wire::pairing::OPERATION_DEVICE_ROUTES_OBSERVE
                        | wire::host_update::OPERATION_HOST_UPDATE_STATUS
                        | wire::host_update::OPERATION_HOST_UPDATE_CHECK
                        | wire::host_update::OPERATION_HOST_UPDATE_APPLY
                        | wire::host_update::OPERATION_HOST_UPDATE_SET_CHANNEL
                        | wire::host_update::OPERATION_HOST_UPDATE_OBSERVE
                        | wire::host_agents::OPERATION_HOST_AGENTS_GET
                        | wire::host_agents::OPERATION_HOST_AGENTS_OBSERVE
                        | wire::host_agents::OPERATION_HOST_SESSION_AGENT_UPSERT
                        | wire::host_agents::OPERATION_HOST_SESSION_AGENT_REMOVE
                        | wire::host_agents::OPERATION_HOST_SESSION_AGENT_PROBE
                        | wire::host_agents::OPERATION_HOST_AGENT_PRESET_UPSERT
                        | wire::host_agents::OPERATION_HOST_AGENT_PRESET_REMOVE
                        | wire::host_agents::OPERATION_HOST_TERMINAL_AGENT_UPSERT
                        | wire::host_agents::OPERATION_HOST_TERMINAL_AGENT_REMOVE
                        | wire::host_agents::OPERATION_HOST_TERMINAL_AGENT_REORDER
                        | wire::host_agents::OPERATION_HOST_TERMINAL_AGENT_PROBE
                        | wire::host_agents::OPERATION_HOST_NAMING_UPDATE
                )
            {
                immediate.send_failed(
                    request.id,
                    WireBackendError::new(
                        WireErrorCode::Rejected,
                        "pairing and host transport management requires an authenticated local or paired device connection",
                    ),
                );
                return Ok(None);
            }
            if matches!(
                request.name.as_str(),
                wire::pairing::OPERATION_DEVICE_ROUTES_GET
                    | wire::pairing::OPERATION_DEVICE_ROUTES_OBSERVE
            ) && self.origin.state.paired_device_id(self.origin.id).is_none()
            {
                immediate.send_failed(
                    request.id,
                    WireBackendError::new(
                        WireErrorCode::Rejected,
                        "device routes require a paired device connection",
                    ),
                );
                return Ok(None);
            }
            upload::discard_cancelled_upload(&request, chunks);
            if matches!(
                request.name.as_str(),
                wire::lifecycle::OPERATION_SUBSCRIBE
                    | wire::lifecycle::OPERATION_UNSUBSCRIBE
                    | wire::observe::OPERATION_OBSERVE_SESSION_DETAIL
                    | wire::observe::OPERATION_OBSERVE_MEMBERS
                    | wire::notifications::OPERATION_OBSERVE_NOTIFICATIONS
                    | wire::surface::OPERATION_OBSERVE_SURFACE
                    | wire::observe::OPERATION_OBSERVE_GIT_OVERVIEW
                    | wire::files::OPERATION_FILES_TREE
                    | wire::pairing::OPERATION_DEVICE_ROUTES_OBSERVE
                    | wire::host_update::OPERATION_HOST_UPDATE_OBSERVE
                    | wire::host_agents::OPERATION_HOST_AGENTS_OBSERVE
            ) {
                return Ok(Some(request));
            }
            admit(
                &self.origin.state,
                &self.tasks,
                self.origin.id,
                request,
                self.writer.clone(),
            );
        }
        Ok(None)
    }
}

fn work_kind(name: &str) -> WorkKind {
    match name {
        OPERATION_QUERY => WorkKind::Query,
        OPERATION_COMMAND
        | OPERATION_REGISTRY_COMMAND
        | wire::notifications::OPERATION_NOTIFICATIONS_COMMAND => WorkKind::Command,
        _ => WorkKind::Control,
    }
}

pub(super) fn admit(
    state: &Arc<DaemonState>,
    tasks: &IpcTasks,
    origin: u64,
    request: OperationRequest,
    writer: Writer,
) {
    let immediate = writer.without_wait();
    let id = request.id.clone();
    if id.backend != state.info().backend_id || id.epoch != state.info().epoch {
        immediate.send_result(OperationResult::new(
            id,
            outcome::failed(WireBackendError::new(
                WireErrorCode::StaleEpoch,
                "this request names another backend or daemon epoch; reconnect before retrying",
            )),
        ));
        return;
    }
    let program_status = request.name.as_str() == OPERATION_PTY_OUTPUT_ATTACH_WITH_STATUS;
    if program_status || request.name.as_str() == OPERATION_PTY_OUTPUT_ATTACH {
        let outcome = match serde_json::from_value::<WirePtyOutputAttach>(request.arguments) {
            Ok(payload) => match state.attach_pty_output(origin, &id, payload, program_status) {
                Ok(grant) => Outcome::completed(
                    serde_json::to_value(grant).expect("output grant serializes"),
                ),
                Err(error) => outcome::failed(error),
            },
            Err(_) => outcome::failed(WireBackendError::invalid("invalid PTY output attach")),
        };
        // The original response is the only serialization of this secret.
        immediate.send_receipt(OperationResult::new(id, outcome));
        return;
    }
    // Independent mutation acknowledgements can overtake large query results.
    // Subscription and workspace bootstrap ordering stays on the normal FIFO.
    let deliver: fn(&Writer, OperationResult) = match request.name.as_str() {
        OPERATION_COMMAND | OPERATION_GIT_CANCEL => Writer::send_receipt,
        _ => Writer::send_result,
    };
    let history = dispatch::session::is_history_query(&request);
    let verify_viewport = request.name.as_str() == OPERATION_VERIFY_VIEWPORT_SOURCE;
    let kind = if history {
        WorkKind::HistoryPage
    } else if verify_viewport {
        WorkKind::ViewportVerification
    } else {
        work_kind(request.name.as_str())
    };
    match state.ledger().begin(origin, &id, kind) {
        Admission::HistoryInProgress => {
            // One reply on this lane settles the sequence. An attached reply
            // with the same ID could otherwise preempt the page in progress.
        }
        Admission::TransientCompleted => immediate.send_failed(
            id,
            WireBackendError::new(
                WireErrorCode::ResultNotRetained,
                "transient result is not retained",
            ),
        ),
        Admission::Completed(outcome, kind) => {
            // A duplicate cannot change the lane of an original history reply
            // by supplying a different operation name.
            if matches!(kind, WorkKind::HistoryPage) {
                immediate.send_result(replay(id, outcome));
            } else {
                deliver(&immediate, replay(id, outcome));
            }
        }
        Admission::Attached(receiver) => {
            let reply_writer = writer.clone();
            let reply_id = id.clone();
            if !tasks.attach(receiver, move |outcome| {
                let result = match outcome {
                    Some(outcome) => replay(reply_id, outcome),
                    None => OperationResult::new(
                        reply_id,
                        Outcome::unknown(
                            "the original operation is still running; its outcome is not yet known",
                        ),
                    ),
                };
                deliver(&reply_writer, result);
            }) {
                immediate.send_result(OperationResult::new(
                    id,
                    Outcome::unknown("too many duplicate waiters; retry after the operation ends"),
                ));
            }
        }
        Admission::Full => {
            immediate.send_failed(
                id,
                WireBackendError::new(
                    WireErrorCode::QueueFull,
                    "the daemon request ledger is full; retry after retained outcomes expire",
                ),
            );
        }
        Admission::Fresh if request.name.as_str() == OPERATION_GIT_CANCEL => {
            // This is a bounded in-memory flag update. Keep it out of the
            // process executor so a saturated set of Git jobs can be stopped.
            let outcome = dispatch::answer(state, origin, &request);
            let retained =
                serde_json::to_value(&outcome).expect("serializable Git cancellation outcome");
            state.ledger().finish(origin, &id, retained);
            deliver(&immediate, OperationResult::new(id, outcome));
        }
        Admission::Fresh if verify_viewport => {
            // The check is bounded metadata only. Never retain or replay a
            // positive result after the authorities used to issue it change.
            StreamRegistry::verify_viewport(state, origin, request, &immediate);
            let unavailable = outcome::failed(WireBackendError::new(
                WireErrorCode::ResultNotRetained,
                "viewport verification is not replayable",
            ));
            state.ledger().finish(
                origin,
                &id,
                serde_json::to_value(unavailable).expect("serializable result"),
            );
        }
        Admission::Fresh if request.name.as_str() == OPERATION_QUERY => {
            let job = QueryJob::new(state.clone(), writer.clone(), origin, request, history);
            if let Err(error) = tasks.query(job) {
                state.ledger().abandon(origin, &id);
                immediate.send_failed(id, error);
            }
        }
        Admission::Fresh if request.name.as_str() == OPERATION_COMMAND => {
            let mut intent_key: Option<IntentKey> = None;
            if let Some(raw_intent) = request
                .arguments
                .get("client_intent_id")
                .and_then(Value::as_str)
            {
                if !wire::lifecycle::is_valid_client_intent_id(raw_intent) {
                    let out = outcome::failed(WireBackendError::invalid("invalid client_intent_id"));
                    retain_outcome(state, origin, &id, &out);
                    deliver(&immediate, OperationResult::new(id, out));
                    return;
                }
                let workspace = request
                    .arguments
                    .get("workspace")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<wire::ids::WireWorkspaceKey>(v).ok())
                    .and_then(|k| k.to_api().ok());
                let Some(workspace) = workspace else {
                    let out = outcome::failed(WireBackendError::invalid(
                        "command with client_intent_id requires a valid workspace",
                    ));
                    retain_outcome(state, origin, &id, &out);
                    deliver(&immediate, OperationResult::new(id, out));
                    return;
                };
                let fingerprint = match sha256_fingerprint(&request.arguments["command"]) {
                    Ok(fp) => fp,
                    Err(error) => {
                        let out = outcome::failed(error);
                        retain_outcome(state, origin, &id, &out);
                        deliver(&immediate, OperationResult::new(id, out));
                        return;
                    }
                };
                let key = IntentKey {
                    principal: state.origin_principal(origin),
                    workspace,
                    kind: wire::lifecycle::WireIntentOperationKind::Command,
                    intent_id: raw_intent.to_owned(),
                };
                match state.intent_ledger().begin(key.clone(), fingerprint) {
                    IntentAdmission::Fresh => {
                        intent_key = Some(key);
                    }
                    IntentAdmission::Completed(out) => {
                        retain_outcome(state, origin, &id, &out);
                        deliver(&immediate, OperationResult::new(id, out));
                        return;
                    }
                    IntentAdmission::Attached(receiver) => {
                        let reply_writer = writer.clone();
                        let reply_state = state.clone();
                        let reply_id = id.clone();
                        if !tasks.attach(receiver, move |value| {
                            let result = match value {
                                Some(encoded) => {
                                    reply_state.ledger().finish(origin, &reply_id, encoded.clone());
                                    replay(reply_id, encoded)
                                }
                                None => OperationResult::new(
                                    reply_id,
                                    Outcome::unknown(
                                        "the original command intent is still running; its outcome is not yet known",
                                    ),
                                ),
                            };
                            deliver(&reply_writer, result);
                        }) {
                            let out = Outcome::unknown(
                                "too many duplicate waiters for this intent; check request.intent_outcome later",
                            );
                            retain_outcome(state, origin, &id, &out);
                            deliver(&immediate, OperationResult::new(id, out));
                        }
                        return;
                    }
                    IntentAdmission::Conflict => {
                        let out = outcome::failed(WireBackendError::new(
                            WireErrorCode::Conflict,
                            "client_intent_id reused with different command arguments",
                        ));
                        retain_outcome(state, origin, &id, &out);
                        deliver(&immediate, OperationResult::new(id, out));
                        return;
                    }
                    IntentAdmission::Full => {
                        let out = outcome::failed(WireBackendError::new(
                            WireErrorCode::QueueFull,
                            "the daemon intent ledger is full; retry after retained outcomes expire",
                        ));
                        retain_outcome(state, origin, &id, &out);
                        deliver(&immediate, OperationResult::new(id, out));
                        return;
                    }
                }
            }
            let abandon_key = intent_key.clone();
            let job = CommandJob {
                state: state.clone(),
                writer: writer.clone(),
                origin,
                request,
                intent_key,
            };
            if let Err(error) = tasks.command(job) {
                if let Some(key) = &abandon_key {
                    state.intent_ledger().abandon(key);
                }
                state.ledger().abandon(origin, &id);
                immediate.send_failed(id, error);
            }
        }
        Admission::Fresh => {
            let job_state = state.clone();
            let job_id = id.clone();
            let job_writer = writer.clone();
            let job = move || {
                let outcome = match catch_unwind(AssertUnwindSafe(|| {
                    dispatch::answer(&job_state, origin, &request)
                })) {
                    Ok(outcome) => outcome,
                    Err(_) => {
                        eprintln!(
                            "operation {} panicked; reporting an unknown outcome",
                            job_id.sequence
                        );
                        Outcome::unknown("the daemon operation panicked; its effects are unknown")
                    }
                };
                if request.name.as_str() == wire::workspace::browser_links::OPERATION {
                    // Do not disclose Workspace links through replay after release.
                    let unavailable = outcome::failed(WireBackendError::new(
                        WireErrorCode::ResultNotRetained,
                        "workspace links must be read again under a current lease",
                    ));
                    retain_outcome(&job_state, origin, &job_id, &unavailable);
                } else {
                    retain_outcome(&job_state, origin, &job_id, &outcome);
                }
                deliver(&job_writer, OperationResult::new(job_id, outcome));
            };
            if let Err(error) = tasks.business(state, job) {
                state.ledger().abandon(origin, &id);
                immediate.send_failed(id, error);
            }
        }
    }
}

pub(super) fn retain_outcome(state: &DaemonState, origin: u64, id: &RequestId, outcome: &Outcome) {
    let retained = serde_json::to_value(outcome).unwrap_or_else(|error| {
        eprintln!("retaining outcome for {}: {error}", id.sequence);
        serde_json::to_value(Outcome::unknown(format!(
            "the daemon could not encode its outcome: {error}"
        )))
        .unwrap_or(Value::Null)
    });
    state.ledger().finish(origin, id, retained);
}

fn replay(id: RequestId, outcome: Value) -> OperationResult {
    match serde_json::from_value::<Outcome>(outcome) {
        Ok(outcome) => OperationResult::new(id, outcome),
        Err(error) => OperationResult::new(
            id,
            Outcome::failed(ErrorBody::new(
                "decode_failed",
                format!("the retained outcome could not be decoded: {error}"),
            )),
        ),
    }
}
