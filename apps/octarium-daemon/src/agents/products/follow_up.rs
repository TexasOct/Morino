//! Host-managed follow-ups for native runtimes that accept only one turn at a time.
//! Keep the unsent payload until native admission. Backend owns queue item IDs,
//! recovery and dispatch authority, just as it does for ACP.
use std::{any::Any, collections::HashMap, time::Duration};

use octarium_agent_protocol::{
    AgentCapabilities, AgentCommandError, AgentEnvelope, AgentEvent, AgentLaunchRequest,
    AgentResponse, AgentRuntimeHost, AgentStartError, AgentStartResult, AgentStatus,
    AgentStopOutcome, AgentWake, Capability, ClearedQueue, ExtensionReply, ObservationOrigin,
    PreparedStart, PromptDelivery, QueueCustody, QueueDispatchGate, QueueDispatchHold,
    QueueDispatchPolicy, Receipt, ResponsePayload, SessionIntent, StartPreparation,
    SubagentObserver,
    custody::inputs::{Inputs, Pending},
    observation::ObservationProducer,
};
use octarium_domain::{
    SessionId,
    session::{
        event::SessionEvent,
        permission::PermissionConsumer,
        queue::{QueuePauseReason, QueueState},
    },
};
use octarium_logging::{LogContext, Logger};

pub(super) fn capabilities(base: AgentCapabilities) -> AgentCapabilities {
    base.with(Capability::QueueFollowUp)
        .with(Capability::QueueControl)
        .with(Capability::QueueResume)
}

pub(super) fn capabilities_with_steering(base: AgentCapabilities) -> AgentCapabilities {
    capabilities(base).with(Capability::QueueSteering)
}

pub(super) fn wrap(
    native: impl AgentRuntimeHost + 'static,
    validate: fn(&SessionIntent) -> Result<(), AgentCommandError>,
    failed: fn(&serde_json::Value) -> bool,
) -> Box<dyn AgentRuntimeHost> {
    wrap_inner(native, validate, failed, false)
}

pub(super) fn wrap_with_steering(
    native: impl AgentRuntimeHost + 'static,
    validate: fn(&SessionIntent) -> Result<(), AgentCommandError>,
    failed: fn(&serde_json::Value) -> bool,
) -> Box<dyn AgentRuntimeHost> {
    wrap_inner(native, validate, failed, true)
}

fn wrap_inner(
    native: impl AgentRuntimeHost + 'static,
    validate: fn(&SessionIntent) -> Result<(), AgentCommandError>,
    failed: fn(&serde_json::Value) -> bool,
    supports_steering: bool,
) -> Box<dyn AgentRuntimeHost> {
    Box::new(Host {
        native: Box::new(native),
        validate,
        failed,
        supports_steering,
        wake: None,
        runs: HashMap::new(),
    })
}

struct Host {
    native: Box<dyn AgentRuntimeHost>,
    validate: fn(&SessionIntent) -> Result<(), AgentCommandError>,
    failed: fn(&serde_json::Value) -> bool,
    supports_steering: bool,
    wake: Option<AgentWake>,
    runs: HashMap<SessionId, Run>,
}

#[derive(Default)]
struct Run {
    generation: u64,
    // `.0` is the confirmed settings revision; `.1` marks a Steer-lane item.
    inputs: Inputs<(Option<u64>, bool)>,
    revision: Option<u64>,
    active: bool,
    accepting: Option<Receipt>,
    stopping: bool,
    drained: bool,
    reservations: usize,
    sequence: u64,
    events: Vec<AgentEvent>,
    producer: ObservationProducer,
}

impl Run {
    fn publish(&mut self) {
        let mut steering = Vec::new();
        let mut follow_up = Vec::new();
        for entry in self.inputs.entries() {
            if entry.revision.1 {
                steering.push(entry.text.clone());
            } else {
                follow_up.push(entry.text.clone());
            }
        }
        self.events
            .push(AgentEvent::Session(SessionEvent::QueueUpdate {
                steering,
                follow_up,
            }));
    }

    fn pause(&mut self, reason: Option<QueuePauseReason>) {
        if self.inputs.pause == reason {
            return;
        }
        self.inputs.pause = reason;
        self.events
            .push(AgentEvent::QueueStateChanged(QueueState::new(reason)));
    }

    fn busy(&self) -> bool {
        self.active || self.accepting.is_some()
    }

    fn submit(
        &mut self,
        id: &SessionId,
        intent: SessionIntent,
        original: Option<&Receipt>,
    ) -> Result<Receipt, AgentCommandError> {
        if self.events.len() >= 64 {
            return Err(AgentCommandError::Backpressure {
                session_id: id.clone(),
                capacity: 64,
            });
        }
        let control = self.inputs.held() && self.reservations != 0;
        if original.is_some() && !control {
            return Err(AgentCommandError::InvalidCommand);
        }
        let operation = intent.operation();
        self.sequence += 1;
        let receipt = Receipt::new(format!("follow-up-{}-{}", self.generation, self.sequence));
        let payload = match intent {
            SessionIntent::Prompt {
                text,
                images,
                delivery: delivery @ (PromptDelivery::FollowUp | PromptDelivery::Steer),
            } => {
                let is_steer = delivery == PromptDelivery::Steer;
                let revision = match original {
                    Some(old) => {
                        self.inputs
                            .replay_revision(old, &text, &images)
                            .ok_or(AgentCommandError::InvalidCommand)?
                            .0
                    }
                    None => self.revision,
                };
                self.inputs.push(
                    Pending::new(receipt.clone(), text, images, (revision, is_steer)),
                    original,
                    id,
                )?;
                ResponsePayload::Prompt { queued: true }
            }
            SessionIntent::ClearQueue if control && original.is_none() => {
                let mut steering = Vec::new();
                let mut follow_up = Vec::new();
                for entry in self.inputs.entries() {
                    if entry.revision.1 {
                        steering.push(entry.text.clone());
                    } else {
                        follow_up.push(entry.text.clone());
                    }
                }
                let _ = self.inputs.clear();
                ResponsePayload::ClearedQueue(ClearedQueue {
                    steering,
                    follow_up,
                })
            }
            SessionIntent::ResumeQueue if control && original.is_none() => {
                let next_rev = self.revision;
                self.inputs
                    .gate
                    .clone()
                    .with_selection(next_rev, || {
                        self.inputs
                            .resume_with(|(_, is_steer)| (next_rev, is_steer))
                    })
                    .ok_or(AgentCommandError::InvalidCommand)?;
                self.pause(None);
                ResponsePayload::Ack
            }
            _ => return Err(AgentCommandError::InvalidCommand),
        };
        self.events
            .push(AgentEvent::Response(Box::new(AgentResponse {
                id: Some(receipt.0.clone()),
                command: Some(operation),
                success: true,
                error: None,
                payload,
                selection_metadata: None,
                output: None,
            })));
        self.publish();
        self.inputs.announce();
        Ok(receipt)
    }

    fn observe(&mut self, event: &AgentEvent, failed: fn(&serde_json::Value) -> bool) {
        match event {
            AgentEvent::Response(response)
                if self
                    .accepting
                    .as_ref()
                    .is_some_and(|r| response.id.as_deref() == Some(r.as_str())) =>
            {
                self.accepting = None;
                if !response.success {
                    self.active = false;
                    self.pause(Some(QueuePauseReason::InputRefused));
                }
            }
            AgentEvent::Response(response) => {
                if let ResponsePayload::Selection(Ok(selection)) = &response.payload {
                    self.observe_selection(selection.settings.as_ref().map(|s| s.revision));
                }
            }
            AgentEvent::SelectionChanged(selection) => {
                self.observe_selection(selection.settings.as_ref().map(|s| s.revision));
            }
            AgentEvent::Session(SessionEvent::AgentStart) => self.active = true,
            AgentEvent::Session(SessionEvent::TurnEnd { raw })
                if failed(raw) && self.inputs.pause.is_none() =>
            {
                self.pause(Some(QueuePauseReason::TurnFailed))
            }
            AgentEvent::Session(SessionEvent::AgentSettled) => self.active = false,
            AgentEvent::Exited { .. } => self.stopping = true,
            _ => {}
        }
    }

    fn observe_selection(&mut self, revision: Option<u64>) {
        self.revision = revision;
    }

    fn dispatch(&mut self, id: &SessionId, native: &mut dyn AgentRuntimeHost) {
        if self.stopping || self.inputs.held() || self.inputs.pause.is_some() {
            return;
        }
        let Some(head) = self.inputs.head() else {
            return;
        };
        let (head_revision, is_steer) = head.revision;
        if is_steer {
            if self.accepting.is_some() {
                return;
            }
        } else if self.busy() {
            return;
        }
        if head_revision != self.revision {
            self.pause(Some(QueuePauseReason::SettingsChanged));
            return;
        }
        let delivery = if is_steer && self.active {
            PromptDelivery::Steer
        } else {
            PromptDelivery::Now
        };
        let intent = SessionIntent::Prompt {
            text: head.text.clone(),
            images: head.images.clone(),
            delivery,
        };
        let result = self
            .inputs
            .gate
            .with_selection(head_revision, || native.send(id, intent));
        match result {
            Some(Ok(receipt)) => {
                self.accepting = Some(receipt);
                if delivery == PromptDelivery::Now {
                    self.active = true;
                }
                self.events.push(AgentEvent::PromptDispatched {
                    receipt: self.inputs.dispatched().receipt,
                });
                self.publish();
            }
            Some(Err(_)) => self.pause(Some(QueuePauseReason::InputRefused)),
            None => {}
        }
    }

    fn drain(&mut self, id: &SessionId, out: &mut Vec<AgentEnvelope>) {
        out.extend(self.events.drain(..).map(|kind| AgentEnvelope {
            session_id: id.clone(),
            generation: self.generation,
            observation: self.producer.observe(ObservationOrigin::Synthetic),
            kind,
        }));
    }
}

impl Host {
    fn run(&mut self, id: &SessionId, generation: u64) -> Option<&mut Run> {
        self.runs.get_mut(id).filter(|r| r.generation == generation)
    }

    fn ensure_startable(&self, id: &SessionId) -> Result<(), AgentStartError> {
        if let Some(run) = self
            .runs
            .get(id)
            .filter(|r| r.reservations != 0 || !r.events.is_empty())
        {
            return Err(AgentStartError::Stopping {
                session_id: id.clone(),
                generation: run.generation,
            });
        }
        Ok(())
    }

    fn finish_start(
        &mut self,
        id: SessionId,
        started: AgentStartResult,
    ) -> Result<AgentStartResult, AgentStartError> {
        if self.run(&id, started.generation).is_some() {
            return Ok(started);
        }
        let mut run = Run {
            generation: started.generation,
            ..Default::default()
        };
        run.inputs.set_wake(self.wake.clone());
        run.pause(None);
        self.runs.insert(id, run);
        if let Some(wake) = &self.wake {
            wake();
        }
        Ok(started)
    }
}

impl AgentRuntimeHost for Host {
    fn set_logger(&mut self, logger: Option<Logger>) {
        self.native.set_logger(logger)
    }
    fn bind_session_identity(&mut self, id: &SessionId, context: LogContext) {
        self.native.bind_session_identity(id, context)
    }
    fn set_event_ready_wake(&mut self, wake: Option<AgentWake>) {
        self.native.set_event_ready_wake(wake.clone());
        for run in self.runs.values_mut() {
            run.inputs.set_wake(wake.clone());
        }
        self.wake = wake;
    }
    fn set_permission_consumer(&mut self, c: PermissionConsumer) {
        self.native.set_permission_consumer(c)
    }
    fn status(&self, id: &SessionId) -> AgentStatus {
        self.native.status(id)
    }
    fn has_pending_cleanup(&self) -> bool {
        self.runs.values().any(|run| !run.events.is_empty()) || self.native.has_pending_cleanup()
    }
    fn has_pending_exit(&self, id: &SessionId, generation: u64) -> bool {
        self.native.has_pending_exit(id, generation)
    }
    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        let id = request.session.clone();
        self.ensure_startable(&id)?;
        let started = self.native.start(request)?;
        self.finish_start(id, started)
    }
    fn prepare_start(
        &self,
        request: &AgentLaunchRequest,
        preparation: StartPreparation,
    ) -> Option<Result<Box<dyn Any + Send>, AgentStartError>> {
        self.native.prepare_start(request, preparation)
    }
    fn install_start(
        &mut self,
        request: AgentLaunchRequest,
        prepared: PreparedStart,
    ) -> Result<AgentStartResult, AgentStartError> {
        let id = request.session.clone();
        self.ensure_startable(&id)?;
        let started = self.native.install_start(request, prepared)?;
        self.finish_start(id, started)
    }
    fn send(
        &mut self,
        id: &SessionId,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        let Some(run) = self.runs.get_mut(id).filter(|run| {
            !run.stopping
                && self.native.status(id)
                    == (AgentStatus::Running {
                        generation: run.generation,
                    })
        }) else {
            return Err(AgentCommandError::NotRunning {
                session_id: id.clone(),
            });
        };
        match &intent {
            SessionIntent::Prompt {
                delivery: PromptDelivery::FollowUp,
                ..
            }
            | SessionIntent::ClearQueue
            | SessionIntent::ResumeQueue => {
                intent.validate_command_target(AgentCapabilities::none())?;
                (self.validate)(&intent)?;
                run.submit(id, intent, None)
            }
            SessionIntent::Prompt {
                delivery: PromptDelivery::Steer,
                ..
            } => {
                if !self.supports_steering {
                    return Err(AgentCommandError::InvalidCommand);
                }
                intent.validate_command_target(AgentCapabilities::none())?;
                (self.validate)(&intent)?;
                if run.active
                    && run.accepting.is_none()
                    && !run.inputs.held()
                    && run.inputs.pause.is_none()
                    && run.inputs.is_empty()
                {
                    let receipt = self.native.send(id, intent)?;
                    run.accepting = Some(receipt.clone());
                    Ok(receipt)
                } else {
                    run.submit(id, intent, None)
                }
            }
            SessionIntent::Prompt {
                delivery: PromptDelivery::Now,
                ..
            } => {
                if run.busy() || run.inputs.held() || !run.inputs.is_empty() {
                    return Err(AgentCommandError::InvalidCommand);
                }
                let receipt = self.native.send(id, intent)?;
                run.active = true;
                run.accepting = Some(receipt.clone());
                if run.inputs.pause.is_some() {
                    run.pause(None);
                    run.inputs.announce();
                }
                Ok(receipt)
            }
            SessionIntent::SetModel { .. }
            | SessionIntent::SetThinking { .. }
            | SessionIntent::SetOption(_)
                if !run.inputs.is_empty() =>
            {
                let receipt = self.native.send(id, intent)?;
                Ok(receipt)
            }
            SessionIntent::Abort => {
                let receipt = self.native.send(id, intent)?;
                run.pause(Some(QueuePauseReason::Cancelled));
                run.inputs.announce();
                Ok(receipt)
            }
            _ => self.native.send(id, intent),
        }
    }
    fn stop(&mut self, id: &SessionId, timeout: Duration) -> AgentStopOutcome {
        if let Some(run) = self.runs.get_mut(id) {
            run.stopping = true;
            run.inputs.gate.set_authority(None, false);
        }
        self.native.stop(id, timeout)
    }
    fn poll(&mut self) -> Vec<AgentEnvelope> {
        let mut events = Vec::new();
        for (id, run) in &mut self.runs {
            run.drain(id, &mut events);
        }
        for event in self.native.poll() {
            if let Some(run) = self
                .runs
                .get_mut(&event.session_id)
                .filter(|r| r.generation == event.generation)
            {
                run.observe(&event.kind, self.failed);
            }
            events.push(event);
        }
        self.runs.retain(|id, run| {
            if self.native.status(id)
                == (AgentStatus::Running {
                    generation: run.generation,
                })
            {
                run.dispatch(id, self.native.as_mut());
            } else {
                run.stopping = true;
                run.drained = self.native.status(id) == AgentStatus::NotRunning
                    && !self.native.has_pending_exit(id, run.generation);
            }
            run.drain(id, &mut events);
            !run.drained || run.reservations > 0
        });
        events
    }
    fn extension_response_typed(
        &mut self,
        id: &SessionId,
        reply: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        self.native.extension_response_typed(id, reply)
    }
    fn take_history_response(
        &mut self,
        id: &SessionId,
        generation: u64,
        request: &str,
    ) -> Option<AgentEnvelope> {
        if !self.run(id, generation)?.events.is_empty() {
            return None;
        }
        self.native.take_history_response(id, generation, request)
    }
    fn subagents(&mut self) -> Option<&mut dyn SubagentObserver> {
        self.native.subagents()
    }
    fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
        Some(self)
    }
}

impl QueueCustody for Host {
    fn dispatch_policy(&mut self, _: &SessionId, _: u64) -> QueueDispatchPolicy {
        QueueDispatchPolicy::HostManaged
    }
    fn hold_dispatch(&mut self, id: &SessionId, generation: u64) -> Option<QueueDispatchHold> {
        self.run(id, generation)
            .filter(|r| !r.stopping)
            .map(|r| r.inputs.hold())
    }
    fn dispatch_gate(&mut self, id: &SessionId, generation: u64) -> Option<QueueDispatchGate> {
        self.run(id, generation)
            .filter(|r| !r.stopping)
            .map(|r| r.inputs.gate.clone())
    }
    fn replay(
        &mut self,
        id: &SessionId,
        generation: u64,
        original: &Receipt,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        if matches!(
            &intent,
            SessionIntent::Prompt {
                delivery: PromptDelivery::Steer,
                ..
            }
        ) && !self.supports_steering
        {
            return Err(AgentCommandError::InvalidCommand);
        }
        self.run(id, generation)
            .filter(|r| !r.stopping)
            .ok_or(AgentCommandError::InvalidCommand)?
            .submit(id, intent, Some(original))
    }
    fn reserve(&mut self, id: &SessionId, generation: u64) -> bool {
        let Some(run) = self
            .run(id, generation)
            .filter(|r| !r.stopping && r.reservations < 256)
        else {
            return false;
        };
        run.reservations += 1;
        true
    }
    fn release(&mut self, id: &SessionId, generation: u64) {
        if let Some(run) = self.run(id, generation) {
            run.reservations = run.reservations.saturating_sub(1);
            if run.drained && run.reservations == 0 {
                self.runs.remove(id);
            }
        }
    }
    fn drained(&mut self, id: &SessionId, generation: u64) -> bool {
        self.run(id, generation)
            .is_some_and(|r| r.reservations > 0 && r.drained)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        os::unix::fs::PermissionsExt as _,
        time::{Duration, Instant},
    };

    use octarium_api::snapshots::SessionSnapshot;
    use octarium_api::{
        Command, CommandResult, Query, QueryResult, RequestPoll, WorkspaceKey, commands::PromptMode,
    };
    use octarium_codex::CodexConfig;
    use octarium_domain::session::{
        PromptImage,
        conversation::TimelineItem,
        message::{ContentBlock, MessageRole},
    };
    use octarium_domain::workspace::{
        ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId,
    };
    use octarium_host::{LocalBackendHost, RuntimeDependencies, activate_for_desktop};
    use octarium_store::persistence::{DraftStore, UiMetadataStore, UiStateV3};
    #[test]
    fn codex_follow_ups_are_visible_before_dispatch_and_land_once_in_order() {
        exercise_queue("codex", "follow-up");
    }

    #[test]
    fn send_now_promotes_the_tail_follow_up_on_the_real_backend_process() {
        exercise_queue("codex", "follow-up-send-now");
    }

    #[test]
    fn claude_follow_ups_are_visible_before_dispatch_and_land_once_in_order() {
        exercise_queue("claude", "follow-up");
    }

    #[test]
    fn stop_clears_follow_ups_before_interrupt() {
        exercise_queue("codex", "active");
    }

    #[test]
    fn failed_turn_retains_queue_until_explicit_resume() {
        exercise_queue("codex", "follow-up-failed");
    }

    #[test]
    fn both_native_agents_publish_composer_permissions_and_mode_controls() {
        exercise_queue("codex", "permissions-approval");
        exercise_queue("claude", "permission");
    }

    #[test]
    fn follow_up_wrapper_forwards_prepare_start_and_install_start() {
        use octarium_agent_protocol::{
            AgentKey, AgentLaunchRequest, PreparedStart, StartPreparation,
        };
        use octarium_domain::{SessionId, session::permission::PermissionConsumer};

        let root = tempfile::tempdir().unwrap();
        let launcher = root.path().join("codex-fixture");
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../agents/codex/tests/support/app-server.mjs");
        std::fs::write(
            &launcher,
            format!("#!/bin/sh\nexec node '{}' 'normal'\n", script.display()),
        )
        .unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();

        let make_host = || {
            super::wrap(
                octarium_codex::CodexHost::new(
                    CodexConfig::new(&launcher).with_startup_timeout(Duration::from_secs(8)),
                ),
                octarium_codex::CodexHost::validate_prompt,
                |_| false,
            )
        };

        let session = SessionId::new("follow-up-prepared");
        let request = AgentLaunchRequest::new(session.clone(), root.path());
        let temp = make_host();
        let payload = temp
            .prepare_start(
                &request,
                StartPreparation {
                    permission_consumer: PermissionConsumer::default(),
                    event_ready_wake: None,
                    logger: None,
                    identity: None,
                },
            )
            .expect("follow_up wrapper must forward prepare_start")
            .expect("prepared wrapped Codex session");
        drop(temp);

        let mut wrapped = make_host();
        let prepared = PreparedStart::new(AgentKey::new("codex"), session.clone(), payload);
        let started = wrapped
            .install_start(request, prepared)
            .expect("follow_up wrapper must forward install_start");
        assert_eq!(started.generation, 1);
        assert!(wrapped.status(&session).is_running());
        assert!(wrapped.stop(&session, Duration::from_secs(1)).is_terminal());
    }

    fn exercise_queue(product: &str, mode: &str) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("workspace");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let project = ProjectId::from_persisted_path(&root).unwrap();
        let workspace = WorkspaceId::parse("queue-fixture").unwrap();
        let mut state = UiStateV3::default();
        state.project_order.push(project.clone());
        state.projects.insert(
            project.clone(),
            ProjectMetadata {
                id: project.clone(),
                display_name: "Queue fixture".into(),
                description: None,
            },
        );
        state.workspace_order.push(workspace.clone());
        state.workspaces.insert(
            workspace.clone(),
            WorkspaceDefinition {
                id: workspace.clone(),
                project_id: project,
                checkout: None,
                name: "Queue".into(),
                session_ids: vec![],
            },
        );
        state.snapshots.insert(
            workspace.clone(),
            octarium_store::workspaces::dock::WorkspaceSnapshot::for_workspace(
                workspace.clone(),
                &root,
            ),
        );
        let store = UiMetadataStore::new(directory.path().join("metadata.json"));
        store.save(&state).unwrap();
        let drafts = DraftStore::for_metadata_path(store.path());
        let adopted = activate_for_desktop(&store, &drafts).unwrap();
        let workspace = WorkspaceKey {
            backend: adopted.backend_id,
            workspace,
        };
        let launcher = directory.path().join(product);
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../agents")
            .join(product)
            .join("tests/support")
            .join(if product == "codex" {
                "app-server.mjs"
            } else {
                "claude.mjs"
            });
        std::fs::write(
            &launcher,
            format!(
                "#!/bin/sh\nexec node '{}' {mode} \"$@\"\n",
                script.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
        let registration = if product == "codex" {
            super::super::codex::registration_on(CodexConfig::new(launcher), None)
        } else {
            super::super::claude::registration_on(
                octarium_claude::ClaudeConfig::new(launcher).with_native_home(directory.path()),
            )
        };
        let dependencies = RuntimeDependencies::from_registration(registration).unwrap();
        let mut host = LocalBackendHost::open_with_runtime_dependencies(
            &store,
            &drafts,
            Some(workspace.clone()),
            None,
            dependencies,
        )
        .unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let handle = host.handle().unwrap();
            let approval = matches!(mode, "permission" | "permissions-approval");
            let _guard = approval.then(|| handle.permission_consumer(&workspace).unwrap());
            let create = retry(|| {
                handle.command(Command::CreateSession {
                    workspace: workspace.clone(),
                })
            });
            let RequestPoll::Ready(Ok(CommandResult::SessionCreated(session))) =
                create.wait_timeout(Duration::from_secs(3)).unwrap()
            else {
                panic!("create did not complete")
            };
            let until = Instant::now() + Duration::from_secs(3);
            loop {
                let query = retry(|| {
                    handle.query(Query::Settings {
                        session: session.clone(),
                    })
                });
                if let RequestPoll::Ready(Ok(QueryResult::Settings(settings))) =
                    query.wait_timeout(Duration::from_secs(2)).unwrap()
                    && settings.catalog_loaded
                {
                    break;
                }
                assert!(Instant::now() < until, "offline catalog did not settle");
                std::thread::sleep(Duration::from_millis(2));
            }
            let request = retry(|| {
                handle.command(Command::Prompt {
                    session: session.clone(),
                    text: if approval { "use a tool" } else { "first" }.into(),
                    mode: PromptMode::Prompt,
                })
            });
            let outcome = request.wait_timeout(Duration::from_secs(3)).unwrap();
            assert!(
                matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
                "{outcome:?}"
            );
            if approval {
                use octarium_domain::session::permission::PermissionDecision;
                let pending = await_snapshot(&handle, &session, |s| {
                    !s.permissions.is_empty() && s.settings.confirmed_lease.is_some()
                });
                assert_eq!(pending.permissions.len(), 1);
                let request = pending.permissions[0].clone();
                assert!(request.accepts(&PermissionDecision::Select("allow".into())));
                let lease = pending.settings.confirmed_lease.unwrap();
                let action = retry(|| {
                    handle.command(Command::DecidePermission {
                        lease: lease.clone(),
                        request: request.id.clone(),
                        decision: PermissionDecision::Select("allow".into()),
                    })
                });
                let outcome = action.wait_timeout(Duration::from_secs(4)).unwrap();
                assert!(matches!(outcome, RequestPoll::Ready(Ok(_))), "{outcome:?}");
                let finished = await_snapshot(&handle, &session, |s| {
                    s.permissions.is_empty() && !s.runtime.blocks_archive()
                });
                let control = finished
                    .settings
                    .controls
                    .options
                    .expect("Composer permission mode");
                assert!(control.enabled);
                assert!(control.choices.iter().any(|c| c.selected));
                assert!(control.choices.len() >= 3);
                let target = if product == "codex" {
                    "Read Only"
                } else {
                    "Plan"
                };
                let choice = control.choices.iter().find(|c| c.label == target).unwrap();
                let octarium_api::snapshots::SettingAction::Settings(intent) = &choice.action
                else {
                    panic!("missing mode action")
                };
                let change = retry(|| {
                    handle.command(Command::Settings {
                        session: session.clone(),
                        intent: intent.clone(),
                    })
                });
                let outcome = change.wait_timeout(Duration::from_secs(4)).unwrap();
                assert!(
                    matches!(outcome, RequestPoll::Ready(Ok(_))),
                    "{product}: {outcome:?}"
                );
                await_snapshot(&handle, &session, |s| {
                    s.settings
                        .controls
                        .options
                        .as_ref()
                        .is_some_and(|c| c.enabled && c.value == target)
                });
                return;
            }
            let active = await_snapshot(&handle, &session, |s| {
                users(s) == ["first"] && s.settings.operation.is_none()
            });
            assert!(
                active.settings.failure.is_none(),
                "{:?}",
                active.settings.failure
            );
            for text in ["with attachment", "next"] {
                let request = retry(|| {
                    handle.command(Command::PromptWithImages {
                        session: session.clone(),
                        text: text.into(),
                        mode: PromptMode::FollowUp,
                        images: if text == "next" {
                            vec![]
                        } else {
                            vec![PromptImage {
                                mime_type: "image/png".into(),
                                data: "aGVsbG8=".into(),
                                display_name: None,
                            }]
                        },
                    })
                });
                let outcome = request.wait_timeout(Duration::from_secs(3)).unwrap();
                assert!(
                    matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
                    "{outcome:?}"
                );
            }
            let queued = await_snapshot(&handle, &session, |s| {
                s.queue.len() == 2 && s.queue.iter().all(|q| q.mutable)
            });
            assert_eq!(users(&queued), ["first"]);
            let mut expected = vec!["first", "with attachment", "next"];
            if mode == "follow-up-send-now" {
                use octarium_api::commands::{QueueItemAction, QueueItemDisposition};
                let lease = queued.settings.confirmed_lease.clone().unwrap();
                let send_now = retry(|| {
                    handle.command(Command::ChangeQueueItem {
                        lease: lease.clone(),
                        item: queued.queue[1].item.clone(),
                        action: QueueItemAction::SendNow,
                    })
                });
                let outcome = send_now.wait_timeout(Duration::from_secs(5)).unwrap();
                assert!(
                    matches!(&outcome, RequestPoll::Ready(Ok(CommandResult::QueueItemChanged(r))) if r.action == QueueItemAction::SendNow && r.disposition == QueueItemDisposition::Applied && r.error.is_none()),
                    "{outcome:?}"
                );
                let steered = await_snapshot(&handle, &session, |s| {
                    users(s) == ["first", "next"]
                        && s.queue.len() == 1
                        && s.queue[0].text == "with attachment"
                        && s.queue[0].image_count == 1
                        && s.queue[0].mutable
                });
                assert_eq!(steered.queue[0].text, "with attachment");
                assert_eq!(steered.queue[0].image_count, 1);
                expected = vec!["first", "next", "with attachment"];
            }
            if mode == "active" {
                let lease = queued.settings.confirmed_lease.unwrap();
                let stop = retry(|| {
                    handle.command(Command::StopWork {
                        lease: lease.clone(),
                    })
                });
                let result = stop.wait_timeout(Duration::from_secs(5)).unwrap();
                assert!(
                    matches!(&result, RequestPoll::Ready(Ok(CommandResult::QueueControlled(r))) if r.clear.is_ok() && r.abort==Some(Ok(()))),
                    "{result:?}"
                );
                let stopped = await_snapshot(&handle, &session, |s| {
                    s.queue.is_empty() && !s.runtime.blocks_archive()
                });
                assert_eq!(users(&stopped), ["first"]);
                return;
            }
            std::fs::write(root.join("continue-turn-1"), "ok").unwrap();
            if mode == "follow-up-failed" {
                use octarium_api::commands::{QueueItemAction, QueueItemDisposition};
                use octarium_domain::session::queue::QueuePauseReason;
                let paused = await_snapshot(&handle, &session, |s| {
                    s.queue_state
                        .is_some_and(|q| q.pause == Some(QueuePauseReason::TurnFailed))
                        && !s.runtime.blocks_archive()
                });
                assert_eq!(users(&paused), ["first"]);
                assert_eq!(paused.queue.len(), 2);
                let lease = paused.settings.confirmed_lease.unwrap();
                let resume = retry(|| {
                    handle.command(Command::ChangeQueueItem {
                        lease: lease.clone(),
                        item: paused.queue[0].item.clone(),
                        action: QueueItemAction::Resume,
                    })
                });
                let outcome = resume.wait_timeout(Duration::from_secs(5)).unwrap();
                assert!(
                    matches!(&outcome,RequestPoll::Ready(Ok(CommandResult::QueueItemChanged(r))) if r.disposition==QueueItemDisposition::Applied),
                    "{outcome:?}"
                );
            }
            let complete = await_snapshot(&handle, &session, |s| {
                s.queue.is_empty() && users(s).len() >= 3 && !s.runtime.blocks_archive()
            });
            assert_eq!(users(&complete), expected);
            assert!(complete.conversation.timeline.iter().any(|item| {
                let (TimelineItem::Message(m) | TimelineItem::HistoryMessage(m)) = item else {
                    return false;
                };
                m.role == MessageRole::User && m.blocks.iter().any(|block| {
                    matches!(block, ContentBlock::Image{data:Some(data),..} if data=="aGVsbG8=")
                })
            }));
        }));
        let shutdown = host.shutdown(Duration::from_secs(3));
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
        shutdown.unwrap();
    }

    fn retry<T>(mut operation: impl FnMut() -> Result<T, octarium_api::BackendError>) -> T {
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            match operation() {
                Ok(value) => return value,
                Err(error) if error.code == octarium_api::ErrorCode::Busy => {
                    assert!(Instant::now() < until);
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(error) => panic!("admission failed: {error:?}"),
            }
        }
    }
    fn snapshot(
        handle: &octarium_api::BackendHandle,
        session: &octarium_api::SessionKey,
    ) -> Box<SessionSnapshot> {
        let query = retry(|| {
            handle.query(Query::Session {
                session: session.clone(),
            })
        });
        let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
            query.wait_timeout(Duration::from_secs(3)).unwrap()
        else {
            panic!("session unavailable")
        };
        snapshot
    }
    #[track_caller]
    fn await_snapshot(
        handle: &octarium_api::BackendHandle,
        session: &octarium_api::SessionKey,
        ready: impl Fn(&SessionSnapshot) -> bool,
    ) -> Box<SessionSnapshot> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snapshot = snapshot(handle, session);
            if ready(&snapshot) {
                return snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "queue did not settle: rows {:?}, queue {}, state {:?}, settings {:?}, runtime {:?}",
                users(&snapshot),
                snapshot.queue.len(),
                snapshot.queue_state,
                snapshot.settings.operation,
                snapshot.runtime
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn users(snapshot: &SessionSnapshot) -> Vec<String> {
        snapshot
            .conversation
            .timeline
            .iter()
            .filter_map(|item| match item {
                TimelineItem::Message(message) | TimelineItem::HistoryMessage(message)
                    if message.role == MessageRole::User =>
                {
                    Some(
                        message
                            .blocks
                            .iter()
                            .filter_map(|block| match block {
                                ContentBlock::Text(text) => Some(text.as_str()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join(""),
                    )
                }
                _ => None,
            })
            .collect()
    }
}
