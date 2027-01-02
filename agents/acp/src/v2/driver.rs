//! ACP v2 session client driven by `Client.protocol_connector()`.
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use agent_client_protocol::{
    Agent, Client, ConnectTo, schema::ProtocolVersion, v1::schema as v1, v2::schema as v2,
};
use morino_agent_protocol::process_host::{AGENT_HANDOFF_SCHEMA, AgentHandoffMeta};
use morino_domain::session::permission::{PermissionConsumer, PermissionDecision};

use super::{
    client_initialize_v2,
    translate::{
        V2UpdateTranslator, translate_config_options, translate_config_value_to_v2,
        translate_content_blocks_to_v2, translate_initialize_response,
        translate_new_session_response, translate_resume_session_response, translate_stop_reason,
    },
};
use crate::{
    connection::{Event, SessionOptions},
    driver::{
        Cancellations, Command, Shared, StartupFailureKind, StartupResponse,
        classify_startup_error, configuration_error,
    },
    permissions::{Permissions, Registered},
    process::Process,
    storage::ReplayCapture,
};

#[derive(Default)]
struct V2TurnEntry {
    id: u64,
    accepted: bool,
}

/// Correlates ACP v2 `session/prompt` acceptance (`messageId`) with
/// asynchronous `StateUpdate::Idle` completion (including when `Idle` races
/// ahead of `PromptResponse`).
#[derive(Default)]
pub(crate) struct V2TurnTracker {
    entries: Vec<V2TurnEntry>,
    pending_idle: Option<Option<v2::StopReason>>,
}

impl V2TurnTracker {
    fn register(&mut self, id: u64) {
        self.entries.push(V2TurnEntry {
            id,
            accepted: false,
        });
    }

    fn mark_accepted(&mut self, id: u64) -> Option<Vec<(u64, Option<v2::StopReason>)>> {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.accepted = true;
        }
        if let Some(stop_reason) = self.pending_idle.take() {
            let drained = std::mem::take(&mut self.entries);
            return Some(
                drained
                    .into_iter()
                    .map(|entry| (entry.id, stop_reason.clone()))
                    .collect(),
            );
        }
        None
    }

    fn mark_rejected(&mut self, id: u64) {
        self.entries.retain(|entry| entry.id != id);
        if self.entries.is_empty() {
            self.pending_idle = None;
        }
    }

    fn on_state_update(&mut self, state: &v2::StateUpdate) -> Vec<(u64, Option<v2::StopReason>)> {
        let v2::StateUpdate::Idle(idle) = state else {
            return Vec::new();
        };
        if self.entries.is_empty() {
            return Vec::new();
        }
        let all_accepted = self.entries.iter().all(|entry| entry.accepted);
        if !all_accepted {
            self.pending_idle = Some(idle.stop_reason.clone());
            return Vec::new();
        }
        let stop_reason = idle.stop_reason.clone();
        std::mem::take(&mut self.entries)
            .into_iter()
            .map(|entry| (entry.id, stop_reason.clone()))
            .collect()
    }
}

pub(crate) struct V2SessionClient {
    pub options: SessionOptions,
    pub requests: async_channel::Receiver<Command>,
    pub cancelling: async_channel::Receiver<()>,
    pub graceful_rx: async_channel::Receiver<()>,
    pub ready: mpsc::SyncSender<Result<StartupResponse, crate::driver::StartupFailure>>,
    pub shared: Shared,
    pub startup_activity_ms: Arc<AtomicU64>,
    pub started_at: Instant,
    pub startup_kind: Arc<Mutex<Option<StartupFailureKind>>>,
    pub meta_process: Arc<Mutex<Option<Process>>>,
    pub close_process: Arc<Mutex<Option<Process>>>,
    pub agent_key_for_meta: String,
    pub local_session_for_meta: String,
    pub workspace_for_meta: std::path::PathBuf,
    pub permissions: Permissions,
    pub permission_consumer: PermissionConsumer,
    pub expected_session: Arc<Mutex<Option<v1::SessionId>>>,
    pub replay: Arc<Mutex<Option<ReplayCapture>>>,
}

fn emit_subagents_changed(shared: &Shared) {
    if !shared.subagents_notified.swap(true, Ordering::AcqRel) {
        let _ = shared.emit(Event::SubagentsChanged, 0);
    }
}

fn record_or_emit_update(
    updates: &Shared,
    replay_updates: &Mutex<Option<ReplayCapture>>,
    replay_done: &AtomicBool,
    started_at: Instant,
    startup_activity_ms: &AtomicU64,
    notification: v1::SessionNotification,
) -> impl std::future::Future<Output = Result<(), agent_client_protocol::Error>> + Send {
    let updates = updates.clone();
    let replay_result = (|| -> Result<Option<usize>, agent_client_protocol::Error> {
        if !replay_done.load(Ordering::Acquire) {
            let mut replay = replay_updates.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(history) = replay.as_mut() {
                history
                    .push(&notification)
                    .map_err(|detail| updates.fail(&detail))?;
                let elapsed = started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
                startup_activity_ms.store(elapsed, Ordering::Release);
                return Ok(None);
            }
        }
        let bytes = serde_json::to_vec(&notification)
            .map_err(|_| updates.fail("ACP v2 update cannot be serialized"))?
            .len();
        Ok(Some(bytes))
    })();
    async move {
        let Some(bytes) = replay_result? else {
            return Ok(());
        };
        updates
            .emit_async(
                Event::Update(Box::new(notification)),
                bytes,
                Duration::from_millis(500),
            )
            .await
    }
}

impl ConnectTo<Agent> for V2SessionClient {
    async fn connect_to(
        self,
        agent: impl ConnectTo<Client>,
    ) -> Result<(), agent_client_protocol::Error> {
        let Self {
            options,
            requests,
            cancelling,
            graceful_rx,
            ready,
            shared,
            startup_activity_ms,
            started_at,
            startup_kind,
            meta_process,
            close_process,
            agent_key_for_meta,
            local_session_for_meta,
            workspace_for_meta,
            permissions,
            permission_consumer,
            expected_session,
            replay,
        } = self;
        let translator = Arc::new(Mutex::new(V2UpdateTranslator::default()));
        let turns = Arc::new(Mutex::new(V2TurnTracker::default()));
        let replay_done = Arc::new(AtomicBool::new(false));

        let notif_shared = shared.clone();
        let notif_expected = Arc::clone(&expected_session);
        let notif_replay = Arc::clone(&replay);
        let notif_replay_done = Arc::clone(&replay_done);
        let notif_translator = Arc::clone(&translator);
        let notif_turns = Arc::clone(&turns);
        let notif_permissions = permissions.clone();
        let notif_activity = Arc::clone(&startup_activity_ms);

        let perm_shared = shared.clone();
        let perm_expected = Arc::clone(&expected_session);
        let perm_translator = Arc::clone(&translator);
        let perm_replay = Arc::clone(&replay);
        let perm_replay_done = Arc::clone(&replay_done);
        let perm_activity = Arc::clone(&startup_activity_ms);
        let perm_registry = permissions.clone();
        let perm_consumer = permission_consumer.clone();

        let startup_kind_driver = Arc::clone(&startup_kind);
        let startup_kind_resume = Arc::clone(&startup_kind);
        let startup_kind_new = Arc::clone(&startup_kind);

        Client
            .v2()
            .name("morino")
            .on_receive_notification(
                async move |notification: v2::UpdateSessionNotification, _cx| {
                    let parent = notif_expected
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    let notif_session = notification.session_id.0.as_ref();
                    let is_parent = parent
                        .as_ref()
                        .is_some_and(|expected| expected.0.as_ref() == notif_session);

                    if let v2::SessionUpdate::SubagentUpdate(ref subagent) = notification.update {
                        let parent_id = if is_parent {
                            parent.as_ref().map(|p| p.0.as_ref()).unwrap_or(notif_session)
                        } else {
                            notif_session
                        };
                        let tracked = is_parent
                            || notif_shared
                                .subagents
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .is_tracked(notif_session);
                        if tracked {
                            let changed = notif_shared
                                .subagents
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .on_subagent_update(parent_id, is_parent, subagent);
                            if changed {
                                emit_subagents_changed(&notif_shared);
                            }
                            return Ok(());
                        }
                    }

                    if !is_parent && parent.is_some() {
                        let tracked = notif_shared
                            .subagents
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .is_tracked(notif_session);
                        if tracked {
                            let changed = notif_shared
                                .subagents
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .on_child_notification(notif_session, &notification.update);
                            if changed {
                                emit_subagents_changed(&notif_shared);
                            }
                            return Ok(());
                        }
                        return notif_shared
                            .emit_async(
                                Event::ForeignSession {
                                    session: v1::SessionId::new(notif_session.to_owned()),
                                },
                                0,
                                Duration::from_millis(500),
                            )
                            .await;
                    }

                    match notification.update {
                        v2::SessionUpdate::ReplayComplete(_) => {
                            notif_replay_done.store(true, Ordering::Release);
                            Ok(())
                        }
                        v2::SessionUpdate::StateUpdate(state) => {
                            let settled = notif_turns
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .on_state_update(&state);
                            if !settled.is_empty() {
                                notif_translator
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .reset_turn_messages();
                            }
                            for (id, stop_reason) in settled {
                                if notif_shared.is_last_in_flight_prompt(id) {
                                    notif_permissions.cancel_all(&notif_shared);
                                }
                                notif_shared.emit(
                                    Event::PromptFinished {
                                        id,
                                        result: translate_stop_reason(stop_reason),
                                    },
                                    0,
                                )?;
                            }
                            Ok(())
                        }
                        other => {
                            let target_session = parent
                                .unwrap_or_else(|| v1::SessionId::new(notif_session.to_owned()));
                            let mapped = notif_translator
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .translate(&target_session, other);
                            for item in mapped {
                                record_or_emit_update(
                                    &notif_shared,
                                    &notif_replay,
                                    &notif_replay_done,
                                    started_at,
                                    &notif_activity,
                                    item,
                                )
                                .await?;
                            }
                            Ok(())
                        }
                    }
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: v2::RequestPermissionRequest, responder, cx| {
                    let parent = perm_expected
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    let req_session = request.session_id.0.as_ref();
                    let is_parent = parent
                        .as_ref()
                        .is_some_and(|expected| expected.0.as_ref() == req_session);
                    let is_tracked_child = !is_parent
                        && perm_shared
                            .subagents
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .is_tracked(req_session);
                    if !is_parent && !is_tracked_child {
                        return responder.respond(v2::RequestPermissionResponse::new(
                            v2::RequestPermissionOutcome::Cancelled(
                                v2::CancelledPermissionOutcome::new(),
                            ),
                        ));
                    }
                    if is_parent
                        && let Some(v2::RequestPermissionSubject::ToolCall(subject)) =
                            &request.subject
                        && let Some(parent_id) = parent.as_ref()
                    {
                        let mapped = perm_translator
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .translate_tool_subject(parent_id, subject.tool_call.clone());
                        for item in mapped {
                            record_or_emit_update(
                                &perm_shared,
                                &perm_replay,
                                &perm_replay_done,
                                started_at,
                                &perm_activity,
                                item,
                            )
                            .await?;
                        }
                    }
                    if perm_shared.auto_approve.load(Ordering::Acquire)
                        && !perm_shared.failed.load(Ordering::Acquire)
                        && let Some(option_id) = Permissions::auto_approve_option_v2(&request)
                    {
                        return responder.respond(v2::RequestPermissionResponse::new(
                            v2::RequestPermissionOutcome::Selected(
                                v2::SelectedPermissionOutcome::new(option_id),
                            ),
                        ));
                    }
                    let Some(Registered {
                        request,
                        cancellation,
                        done,
                        deadline,
                    }) = perm_registry.insert_v2(
                        request,
                        responder,
                        perm_consumer.clone(),
                        &perm_shared,
                    )?
                    else {
                        return Ok(());
                    };
                    let token = request.id.clone();
                    if let Err(error) = perm_shared
                        .emit_async(
                            Event::PermissionRequested(request),
                            0,
                            Duration::from_millis(500),
                        )
                        .await
                    {
                        let _ = perm_registry.settle(
                            &token,
                            PermissionDecision::Cancel,
                            &perm_shared,
                        );
                        return Err(error);
                    }
                    let registry = perm_registry.clone();
                    let events = perm_shared.clone();
                    cx.spawn(async move {
                        futures_lite::future::race(
                            async {
                                let _ = done.recv().await;
                            },
                            async {
                                futures_lite::future::race(cancellation.cancelled(), async {
                                    async_io::Timer::at(deadline).await;
                                })
                                .await;
                                let _ = registry.settle(
                                    &token,
                                    PermissionDecision::Cancel,
                                    &events,
                                );
                            },
                        )
                        .await;
                        Ok(())
                    })
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_close(async |_cx| {
                Err(agent_client_protocol::Error::internal_error()
                    .data("ACP agent closed its output"))
            })
            .connect_with(agent, async move |cx| {
                let initialized_v2 = futures_lite::future::race(
                    async {
                        match cx.send_initialize(client_initialize_v2("morino")).block_task().await {
                            Ok(agent_client_protocol::v2::InitializeOutcome::Initialized(resp)) => {
                                Ok(*resp)
                            }
                            Ok(agent_client_protocol::v2::InitializeOutcome::LowerVersion(_)) => {
                                Err(agent_client_protocol::Error::internal_error()
                                    .data("ACP v2 client received lower protocol version"))
                            }
                            Err(error) => {
                                *startup_kind_driver
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) =
                                    Some(classify_startup_error(&error, false));
                                Err(error)
                            }
                            Ok(_) => Err(agent_client_protocol::Error::internal_error()
                                .data("unexpected ACP initialize outcome")),
                        }
                    },
                    async {
                        let _ = graceful_rx.recv().await;
                        Err(agent_client_protocol::Error::internal_error()
                            .data("ACP connection stopped during startup"))
                    },
                )
                .await?;
                let initialized = translate_initialize_response(initialized_v2);
                let mcp_servers = if initialized.agent_capabilities.mcp_capabilities.http {
                    v2_http_mcp_servers(&options.mcp_servers)
                } else {
                    Vec::new()
                };
                let (response, history, resumed_without_replay) =
                    if let Some(session) = options.resume {
                        *expected_session.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(session.clone());
                        let mut resume_req = v2::ResumeSessionRequest::new(
                            session.0.to_string(),
                            options.workspace.clone(),
                        )
                        .replay_from(v2::ReplayFrom::Start(v2::ReplayFromStart::new()));
                        if !mcp_servers.is_empty() {
                            resume_req = resume_req.mcp_servers(mcp_servers.clone());
                        }
                        let first_attempt = futures_lite::future::race(
                            async { cx.send_request(resume_req).block_task().await },
                            async {
                                let _ = graceful_rx.recv().await;
                                Err(agent_client_protocol::Error::internal_error()
                                    .data("ACP connection stopped during startup"))
                            },
                        )
                        .await;
                        let (resumed, without_replay) = match first_attempt {
                            Ok(resumed) => (resumed, false),
                            Err(error)
                                if error.code == agent_client_protocol::ErrorCode::INVALID_PARAMS =>
                            {
                                *replay.lock().unwrap_or_else(|e| e.into_inner()) = None;
                                let mut fallback = v2::ResumeSessionRequest::new(
                                    session.0.to_string(),
                                    options.workspace.clone(),
                                );
                                if !mcp_servers.is_empty() {
                                    fallback = fallback.mcp_servers(mcp_servers.clone());
                                }
                                let resumed = futures_lite::future::race(
                                    async { cx.send_request(fallback).block_task().await },
                                    async {
                                        let _ = graceful_rx.recv().await;
                                        Err(agent_client_protocol::Error::internal_error()
                                            .data("ACP connection stopped during startup"))
                                    },
                                )
                                .await
                                .inspect_err(|err| {
                                    *startup_kind_resume
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner()) =
                                        Some(classify_startup_error(err, true));
                                })?;
                                (resumed, true)
                            }
                            Err(error) => {
                                *startup_kind_resume
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) =
                                    Some(classify_startup_error(&error, true));
                                return Err(error);
                            }
                        };
                        let history = replay
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take()
                            .unwrap_or_default();
                        let (response, commands) =
                            translate_resume_session_response(session.clone(), resumed);
                        shared.emit(Event::SessionStarted(Box::new(response.clone())), 0)?;
                        if let Some(commands) = commands {
                            shared.emit(
                                Event::Update(Box::new(v1::SessionNotification::new(
                                    session,
                                    v1::SessionUpdate::AvailableCommandsUpdate(commands),
                                ))),
                                0,
                            )?;
                        }
                        (response, history, without_replay)
                    } else {
                        let mut new_req = v2::NewSessionRequest::new(options.workspace.clone());
                        if !mcp_servers.is_empty() {
                            new_req = new_req.mcp_servers(mcp_servers.clone());
                        }
                        let created = futures_lite::future::race(
                            async { cx.send_request(new_req).block_task().await },
                            async {
                                let _ = graceful_rx.recv().await;
                                Err(agent_client_protocol::Error::internal_error()
                                    .data("ACP connection stopped during startup"))
                            },
                        )
                        .await
                        .inspect_err(|error| {
                            *startup_kind_new
                                .lock()
                                .unwrap_or_else(|e| e.into_inner()) =
                                Some(classify_startup_error(error, false));
                        })?;
                        let (response, commands) = translate_new_session_response(created);
                        *expected_session.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(response.session_id.clone());
                        shared.emit(Event::SessionStarted(Box::new(response.clone())), 0)?;
                        if let Some(commands) = commands {
                            shared.emit(
                                Event::Update(Box::new(v1::SessionNotification::new(
                                    response.session_id.clone(),
                                    v1::SessionUpdate::AvailableCommandsUpdate(commands),
                                ))),
                                0,
                            )?;
                        }
                        (response, ReplayCapture::default(), false)
                    };

                if let Ok(guard) = meta_process.lock()
                    && let Some(proc) = guard.as_ref()
                    && let (Ok(init_json), Ok(session_json)) = (
                        serde_json::to_value(&initialized),
                        serde_json::to_value(&response),
                    )
                {
                    proc.update_meta(AgentHandoffMeta {
                        schema: AGENT_HANDOFF_SCHEMA,
                        agent_key: agent_key_for_meta.clone(),
                        session_id: local_session_for_meta.clone(),
                        workspace: workspace_for_meta.clone(),
                        native_session_id: response.session_id.0.to_string(),
                        agent_state: serde_json::json!({
                            "protocolVersion": 2,
                            "init": init_json,
                            "session": session_json,
                        }),
                    });
                }

                let session_id = response.session_id.clone();
                let v2_session_id = v2::SessionId::new(session_id.0.to_string());
                ready
                    .send(Ok((
                        initialized,
                        response,
                        history,
                        resumed_without_replay,
                        false,
                        ProtocolVersion::V2,
                    )))
                    .map_err(agent_client_protocol::Error::into_internal_error)?;

                let mut cancellations = Cancellations::default();
                loop {
                    if cancelling.try_recv().is_ok() {
                        let target = shared.cancel_requested.swap(0, Ordering::AcqRel);
                        if cancellations.request(target, shared.pending.load(Ordering::Acquire)) {
                            permissions.cancel_all(&shared);
                            cx.send_notification(v2::CancelSessionNotification::new(
                                v2_session_id.clone(),
                            ))?;
                        }
                    }
                    if graceful_rx.try_recv().is_ok() {
                        permissions.cancel_all(&shared);
                        let is_handoff = close_process
                            .lock()
                            .ok()
                            .and_then(|guard| guard.as_ref().map(Process::is_handoff))
                            .unwrap_or(false);
                        if !is_handoff {
                            let _ = futures_lite::future::race(
                                async {
                                    let _ = cx
                                        .send_request(v2::CloseSessionRequest::new(
                                            v2_session_id.clone(),
                                        ))
                                        .block_task()
                                        .await;
                                },
                                async {
                                    async_io::Timer::after(Duration::from_millis(500)).await;
                                },
                            )
                            .await;
                        }
                        break;
                    }
                    enum LoopInput {
                        Request(Option<Command>),
                        Cancel,
                        Stop,
                    }
                    let input = if graceful_rx.try_recv().is_ok() {
                        LoopInput::Stop
                    } else if let Ok(command) = requests.try_recv() {
                        LoopInput::Request(Some(command))
                    } else {
                        futures_lite::future::yield_now().await;
                        futures_lite::future::race(
                            async {
                                let _ = graceful_rx.recv().await;
                                LoopInput::Stop
                            },
                            futures_lite::future::race(
                                async { LoopInput::Request(requests.recv().await.ok()) },
                                async {
                                    let _ = cancelling.recv().await;
                                    LoopInput::Cancel
                                },
                            ),
                        )
                        .await
                    };
                    let command = match input {
                        LoopInput::Stop | LoopInput::Request(None) => {
                            permissions.cancel_all(&shared);
                            if !shared.failed.load(Ordering::Acquire) {
                                let _ = futures_lite::future::race(
                                    async {
                                        let _ = cx
                                            .send_request(v2::CloseSessionRequest::new(
                                                v2_session_id.clone(),
                                            ))
                                            .block_task()
                                            .await;
                                    },
                                    async {
                                        async_io::Timer::after(Duration::from_millis(500)).await;
                                    },
                                )
                                .await;
                            }
                            break;
                        }
                        LoopInput::Cancel => {
                            let target = shared.cancel_requested.swap(0, Ordering::AcqRel);
                            if cancellations.request(target, shared.pending.load(Ordering::Acquire))
                            {
                                permissions.cancel_all(&shared);
                                cx.send_notification(v2::CancelSessionNotification::new(
                                    v2_session_id.clone(),
                                ))?;
                            }
                            futures_lite::future::yield_now().await;
                            continue;
                        }
                        LoopInput::Request(Some(command)) => command,
                    };
                    match command {
                        Command::Prompt { id, content } => {
                            turns.lock().unwrap_or_else(|e| e.into_inner()).register(id);
                            let completed = shared.clone();
                            let turn_permissions = permissions.clone();
                            let turn_tracker = Arc::clone(&turns);
                            let prompt_v2 = translate_content_blocks_to_v2(content);
                            cx.prepare_request(v2::PromptRequest::new(
                                v2_session_id.clone(),
                                prompt_v2,
                            ))
                            .on_receiving_result(move |result| async move {
                                match result {
                                    Ok(_) => {
                                        let settled = turn_tracker
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .mark_accepted(id);
                                        if let Some(entries) = settled {
                                            for (settled_id, stop_reason) in entries {
                                                if completed.is_last_in_flight_prompt(settled_id) {
                                                    turn_permissions.cancel_all(&completed);
                                                }
                                                completed.emit(
                                                    Event::PromptFinished {
                                                        id: settled_id,
                                                        result: translate_stop_reason(stop_reason),
                                                    },
                                                    0,
                                                )?;
                                            }
                                        }
                                    }
                                    Err(error) => {
                                        turn_tracker
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .mark_rejected(id);
                                        if completed.is_last_in_flight_prompt(id) {
                                            turn_permissions.cancel_all(&completed);
                                        }
                                        completed.emit(
                                            Event::PromptFinished {
                                                id,
                                                result: Err(error.to_string()),
                                            },
                                            0,
                                        )?;
                                    }
                                }
                                Ok(())
                            })?;
                            if cancellations
                                .published(id, shared.pending.load(Ordering::Acquire))
                            {
                                permissions.cancel_all(&shared);
                                cx.send_notification(v2::CancelSessionNotification::new(
                                    v2_session_id.clone(),
                                ))?;
                            }
                        }
                        Command::SetConfiguration {
                            id,
                            config_id,
                            value,
                        } => {
                            let completed = shared.clone();
                            cx.prepare_request(v2::SetSessionConfigOptionRequest::new(
                                v2_session_id.clone(),
                                config_id.0.to_string(),
                                translate_config_value_to_v2(value),
                            ))
                            .on_receiving_result(move |result| async move {
                                let mapped = result
                                    .map(|resp| {
                                        v1::SetSessionConfigOptionResponse::new(
                                            translate_config_options(resp.config_options),
                                        )
                                        .meta(resp.meta)
                                    })
                                    .map_err(configuration_error);
                                completed.emit(
                                    Event::ConfigurationFinished { id, result: mapped },
                                    0,
                                )
                            })?;
                        }
                        Command::SetMode { id, mode } => {
                            shared.emit(
                                Event::ModeFinished {
                                    id,
                                    mode,
                                    result: Err(crate::connection::ConfigurationError::Rejected {
                                        code: agent_client_protocol::ErrorCode::METHOD_NOT_FOUND
                                            .into(),
                                        message: "ACP v2 uses session config options instead of session/set_mode".into(),
                                    }),
                                },
                                0,
                            )?;
                        }
                        Command::DecidePermission {
                            id,
                            request,
                            decision,
                        } => {
                            let accepted = permissions.settle(&request, decision, &shared)?;
                            shared.emit(Event::PermissionDecisionFinished { id, accepted }, 0)?;
                        }
                        Command::ApprovePendingPermissions => {
                            permissions.approve_all_pending(&shared);
                        }
                    }
                    futures_lite::future::yield_now().await;
                }
                Ok(())
            })
            .await
    }
}

fn v2_http_mcp_servers(servers: &[morino_agent_protocol::BuiltinMcpServer]) -> Vec<v2::McpServer> {
    servers
        .iter()
        .map(|server| {
            v2::McpServer::Http(
                v2::McpServerHttp::new(server.name.clone(), server.url.clone()).headers(vec![
                    v2::HttpHeader::new("Authorization", format!("Bearer {}", server.bearer_token)),
                ]),
            )
        })
        .collect()
}

#[cfg(test)]
mod mcp_tests {
    use super::{v2, v2_http_mcp_servers};

    #[test]
    fn v2_http_mcp_servers_include_bearer_header() {
        let encoded = v2_http_mcp_servers(&[morino_agent_protocol::BuiltinMcpServer {
            name: "morino".into(),
            url: "http://127.0.0.1:43210/mcp".into(),
            bearer_token: "tok-v2".into(),
        }]);
        assert_eq!(encoded.len(), 1);
        match &encoded[0] {
            v2::McpServer::Http(http) => {
                assert_eq!(http.name, "morino");
                assert_eq!(http.url, "http://127.0.0.1:43210/mcp");
                assert_eq!(http.headers.len(), 1);
                assert_eq!(http.headers[0].name, "Authorization");
                assert_eq!(http.headers[0].value, "Bearer tok-v2");
            }
            other => panic!("expected v2 Http MCP server, got {other:?}"),
        }
    }
}
