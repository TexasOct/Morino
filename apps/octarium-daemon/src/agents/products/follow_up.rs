//! Host-managed follow-ups for native runtimes that accept only one turn at a time.
//! Keep the unsent payload until native admission. Backend owns queue item IDs,
//! recovery and dispatch authority, just as it does for ACP.
use std::{collections::HashMap, time::Duration};

use octarium_agent_protocol::{
    custody::inputs::{Inputs, Pending},
    observation::ObservationProducer,
    *,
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

#[cfg(test)]
mod tests;

pub(super) fn capabilities(base: AgentCapabilities) -> AgentCapabilities {
    base.with(Capability::QueueFollowUp)
        .with(Capability::QueueControl)
        .with(Capability::QueueResume)
}

pub(super) fn wrap(
    native: impl AgentRuntimeHost + 'static,
    validate: fn(&SessionIntent) -> Result<(), AgentCommandError>,
    failed: fn(&serde_json::Value) -> bool,
) -> Box<dyn AgentRuntimeHost> {
    Box::new(Host {
        native: Box::new(native),
        validate,
        failed,
        wake: None,
        runs: HashMap::new(),
    })
}

struct Host {
    native: Box<dyn AgentRuntimeHost>,
    validate: fn(&SessionIntent) -> Result<(), AgentCommandError>,
    failed: fn(&serde_json::Value) -> bool,
    wake: Option<AgentWake>,
    runs: HashMap<SessionId, Run>,
}

#[derive(Default)]
struct Run {
    generation: u64,
    inputs: Inputs<Option<u64>>,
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
        self.events
            .push(AgentEvent::Session(SessionEvent::QueueUpdate {
                steering: vec![],
                follow_up: self.inputs.captions(),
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
                delivery: PromptDelivery::FollowUp,
            } => {
                let revision = match original {
                    Some(old) => self
                        .inputs
                        .replay_revision(old, &text, &images)
                        .ok_or(AgentCommandError::InvalidCommand)?,
                    None => self.revision,
                };
                self.inputs.push(
                    Pending::new(receipt.clone(), text, images, revision),
                    original,
                    id,
                )?;
                ResponsePayload::Prompt { queued: true }
            }
            SessionIntent::ClearQueue if control && original.is_none() => {
                ResponsePayload::ClearedQueue(ClearedQueue {
                    steering: vec![],
                    follow_up: self.inputs.clear(),
                })
            }
            SessionIntent::ResumeQueue if control && original.is_none() && !self.busy() => {
                self.inputs
                    .gate
                    .clone()
                    .with_selection(self.revision, || self.inputs.resume(self.revision))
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
        if self.stopping || self.busy() || self.inputs.held() || self.inputs.pause.is_some() {
            return;
        }
        let Some(head) = self.inputs.head() else {
            return;
        };
        if head.revision != self.revision {
            self.pause(Some(QueuePauseReason::SettingsChanged));
            return;
        }
        let intent = SessionIntent::Prompt {
            text: head.text.clone(),
            images: head.images.clone(),
            delivery: PromptDelivery::Now,
        };
        let result = self
            .inputs
            .gate
            .with_selection(head.revision, || native.send(id, intent));
        match result {
            Some(Ok(receipt)) => {
                self.accepting = Some(receipt);
                self.active = true;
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
        if let Some(run) = self
            .runs
            .get(&id)
            .filter(|r| r.reservations != 0 || !r.events.is_empty())
        {
            return Err(AgentStartError::Stopping {
                session_id: id,
                generation: run.generation,
            });
        }
        let started = self.native.start(request)?;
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
