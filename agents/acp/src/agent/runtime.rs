use std::{
    collections::VecDeque,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use octarium_agent_protocol::{observation::ObservationProducer, *};
use octarium_domain::{
    SessionId,
    session::{
        event::SessionEvent,
        history::{HistoryBatch, SessionEntry},
        queue::{QueuePauseReason, QueueState},
    },
};
use octarium_logging::LogContext;

use crate::{
    AcpStream, ConfigurationError, ConnectionError, Event, SessionOptions, StreamEvent,
    protocol::{AcpAgentConfig, v1::schema as acp},
};

const CAPACITY: usize = 4096;
const LAUNCH_CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(15);
// A single Closed observation can settle 16 permission cards and 16 pending
// decisions, then publish lifecycle evidence. Keep that burst together; the
// stream retains all later observations until the next semantic poll.
const DRAIN_HEADROOM: usize = 64;
#[cfg(test)]
mod tests;

/// One conversation owns its ACP process, source and terminal drain.
pub(super) struct SessionHost {
    catalog: super::catalog::Catalog,
    runtime: Option<tokio::runtime::Handle>,
    run: Option<Run>,
    retired: Option<AgentStopOutcome>,
    retained_native: Option<(SessionId, NativeSessionIdentity)>,
    next_generation: u64,
    wake: Option<AgentWake>,
    identity: Option<(SessionId, LogContext)>,
    permission_consumer: octarium_domain::session::permission::PermissionConsumer,
}
struct Run {
    local: SessionId,
    generation: u64,
    native: NativeSessionIdentity,
    stream: AcpStream,
    producer: ObservationProducer,
    queue: VecDeque<AgentEnvelope>,
    history: crate::storage::Store,
    history_failed: bool,
    history_leaf: Option<String>,
    history_usage: Option<octarium_domain::session::usage::UsageSnapshot>,
    /// Immutable Load-seeded IDs. The first accepted snapshot/input closes this
    /// one-way window; later imported continuations are ordinary replacements.
    bootstrap_history: Option<std::collections::HashSet<String>>,
    streaming: bool,
    stopping: bool,
    exited: bool,
    receipt: u64,
    controls: super::controls::Controls,
    configuration: Option<(u64, Receipt, SessionOperation)>,
    pending_auto_approve: Option<u64>,
    /// Model/thinking the launch asked for, applied after `session/new` answered
    /// them: ACP names no such option before that reply, so they cannot ride it.
    launch: VecDeque<LaunchStep>,
    /// The outstanding setter and the revision at which it was sent.
    launch_configuration: Option<(u64, LaunchStep, u64)>,
    /// An empty setter reply requires a session configuration update.
    launch_update: Option<LaunchStep>,
    mode_confirmation: Option<(u64, u64)>,
    permissions: Vec<octarium_domain::session::permission::PermissionRequest>,
    decisions: std::collections::HashMap<u64, Receipt>,
    abort_response: Option<(usize, AgentEnvelope)>,
    inputs: super::queue::Inputs,
    active: Option<u64>,
    cancel_state: Option<TurnCancelState>,
    custody: usize,
    drained_after_join: bool,
    published_queue_state: Option<QueueState>,
}

/// Explicit turn cancellation state, kept distinct from local Abort command acceptance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TurnCancelState {
    CancelRequested { receipt: u64 },
    CancelDispatched { receipt: u64 },
    TurnCancelled { receipt: u64 },
    TurnCompleted { receipt: u64 },
    CancellationUnknown { receipt: u64 },
}

/// A connected ACP conversation that has not been installed on a host yet.
pub(super) struct PreparedAcp {
    run: Run,
}

/// One launch selection to apply to the connected session, in ACP's order: the
/// thinking list belongs to the model that answered `session/new`.
enum LaunchStep {
    Model(ModelIdentity),
    Thinking(ThinkingLevel),
}
/// ACP's order: the thinking list belongs to the model `session/new` selected.
fn launch_steps(selection: &Selection) -> VecDeque<LaunchStep> {
    let mut steps = VecDeque::new();
    if let Some(model) = &selection.model {
        steps.push_back(LaunchStep::Model(model.clone()));
    }
    if let Some(level) = &selection.thinking {
        steps.push_back(LaunchStep::Thinking(level.clone()));
    }
    steps
}

impl Run {
    fn emit(&mut self, kind: AgentEvent) {
        assert!(
            self.queue.len() < CAPACITY,
            "ACP runtime output capacity invariant"
        );
        self.queue.push_back(AgentEnvelope {
            session_id: self.local.clone(),
            generation: self.generation,
            observation: self.producer.observe(ObservationOrigin::Output),
            kind,
        });
    }
    /// Apply the launch selection now that `session/new` named the options. One
    /// configuration command at a time: ACP holds custody until it answers.
    fn advance_launch(&mut self) {
        while self.launch_configuration.is_none() && self.launch_update.is_none() {
            let Some(step) = self.launch.pop_front() else {
                return;
            };
            if self.launch_step_is_current(&step) {
                continue;
            }
            let command = match &step {
                LaunchStep::Model(model) => self.controls.model_change(model),
                LaunchStep::Thinking(level) => self.controls.thinking_change(level),
            };
            let Some((id, value)) = command else {
                // The agent does not advertise this choice: keep the one it has
                // rather than force a value the session never offered.
                self.launch.clear();
                self.launch_refused("the agent does not advertise this choice");
                return;
            };
            match self.stream.set_config_option(id, value) {
                Ok(issued) => {
                    self.launch_configuration =
                        Some((issued, step, self.controls.facts().revision));
                }
                Err(error) => {
                    self.launch.clear();
                    self.launch_refused(&error.to_string());
                    return;
                }
            }
        }
    }

    fn launch_step_is_current(&self, step: &LaunchStep) -> bool {
        match step {
            LaunchStep::Model(requested) => self.controls.model().is_some_and(|model| {
                model.provider == requested.provider && model.id == requested.id
            }),
            LaunchStep::Thinking(level) => self.controls.thinking().as_ref() == Some(level),
        }
    }

    /// Settle launch choices during preparation, before the runtime can accept
    /// input. Process each received batch before issuing the next setter so
    /// configuration notifications ordered around a reply are visible first.
    fn finish_launch(&mut self) -> Result<(), AgentStartError> {
        if self.launch.is_empty() {
            return Ok(());
        }
        let (tx, rx) = mpsc::sync_channel(1);
        self.stream.set_event_ready_wake(Some(Arc::new(move || {
            let _ = tx.try_send(());
        })));
        let deadline = Instant::now() + LAUNCH_CONFIRMATION_TIMEOUT;
        loop {
            if !self.drain() || self.stopping || self.exited {
                return Err(launch_start_error("ACP stream could not finish startup"));
            }
            self.advance_launch();
            if self.launch.is_empty()
                && self.launch_configuration.is_none()
                && self.launch_update.is_none()
            {
                return Ok(());
            }
            if rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .is_err()
            {
                if self.launch_configuration.is_some() {
                    return Err(launch_start_error("ACP launch setter did not reply"));
                }
                self.launch.clear();
                self.launch_update = None;
                self.launch_refused("the agent did not confirm the new configuration");
                return Ok(());
            }
        }
    }

    /// Adopt one authoritative configuration snapshot and publish its selection.
    fn adopt_configuration(
        &mut self,
        options: Vec<acp::SessionConfigOption>,
        enable_auto_approve: bool,
    ) {
        let revision = self.controls.facts().revision;
        let auto_before = self.controls.auto_approve_active();
        self.controls.settle(options);
        if enable_auto_approve {
            self.controls.set_auto_approve(true);
        }
        let auto_after = self.controls.auto_approve_active();
        if auto_before != auto_after || enable_auto_approve {
            let _ = self.stream.set_auto_approve(auto_after);
        }
        if revision != self.controls.facts().revision {
            let retired = self.stream.invalidate_usage();
            if let SessionEvent::UsageUpdated(usage) = &retired {
                self.history_usage = Some(usage.clone());
            }
            self.emit(AgentEvent::Session(retired));
        }
        self.emit(AgentEvent::SelectionChanged(Box::new(self.selection())));
    }

    fn launch_refused(&mut self, detail: &str) {
        self.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
            code: "acp_launch_selection_refused".into(),
            detail: format!("Launch model/thinking was not applied: {detail}"),
        }));
    }

    fn retain_history_entry(&mut self, entry: SessionEntry, imported: bool) {
        if self.history_failed {
            return;
        }
        let retained = (|| {
            let id = entry
                .meta
                .id
                .as_deref()
                .ok_or("ACP history entry has no identity")?;
            let previous = self.history.entry(id)?;
            if previous.as_ref() != Some(&entry) {
                self.history.put_entry(&entry)?;
            }
            Ok::<_, String>(previous)
        })();
        let existing = match retained {
            Ok(existing) => existing,
            Err(detail) => {
                // Drain terminal receipts normally, but never repeat one
                // storage fault for every later entry in the same batch.
                self.history_failed = true;
                self.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                    code: "acp_history_storage".into(),
                    detail,
                }));
                self.stopping = true;
                let _ = self.stream.shutdown(Duration::ZERO);
                return;
            }
        };
        if let Some(previous) = existing {
            if previous != entry {
                let bootstrap = imported
                    && self.bootstrap_history.as_ref().is_some_and(|ids| {
                        entry.meta.id.as_ref().is_some_and(|id| ids.contains(id))
                    });
                self.emit(if bootstrap {
                    AgentEvent::HistoryBootstrapEntryUpdated(Box::new(entry))
                } else {
                    AgentEvent::HistoryEntryUpdated(Box::new(entry))
                });
            }
            return;
        }
        self.history_leaf = entry.meta.id.clone();
        self.emit(AgentEvent::Session(SessionEvent::EntryAppended { entry }));
    }

    fn drain(&mut self) -> bool {
        self.stream.begin_batch();
        while self.queue.len() + DRAIN_HEADROOM <= CAPACITY {
            let Some(event) = self.stream.next_in_batch() else {
                return true;
            };
            match event {
                StreamEvent::ImportedHistoryEntry(entry) => {
                    self.retain_history_entry(*entry, true);
                }
                StreamEvent::Session(event) => {
                    if let SessionEvent::EntryAppended { entry } = event {
                        self.retain_history_entry(entry, false);
                        continue;
                    }
                    if let SessionEvent::UsageUpdated(usage) = &event {
                        self.history_usage = Some(usage.clone());
                    }
                    match event {
                        SessionEvent::AgentStart => self.streaming = true,
                        SessionEvent::AgentSettled => self.streaming = false,
                        _ => {}
                    }
                    self.emit(AgentEvent::Session(event));
                }
                StreamEvent::Source(Event::SessionStarted(response)) => {
                    self.controls.started(*response);
                    self.emit(AgentEvent::SelectionChanged(Box::new(self.selection())));
                    self.publish_queue_state();
                }
                StreamEvent::Source(Event::Update(update)) => {
                    let revision = self.controls.facts().revision;
                    let command_revision = self.controls.commands().revision;
                    let auto_before = self.controls.auto_approve_active();
                    self.controls.update(&update.update);
                    let auto_after = self.controls.auto_approve_active();
                    if auto_before != auto_after {
                        let _ = self.stream.set_auto_approve(auto_after);
                    }
                    if command_revision != self.controls.commands().revision {
                        self.emit(AgentEvent::CommandsChanged(self.controls.commands()));
                        if let Some(detail) = self.controls.command_error().map(str::to_owned) {
                            self.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                                code: "acp_command_inventory_refused".into(),
                                detail,
                            }));
                        }
                    }
                    if revision != self.controls.facts().revision {
                        let retired = self.stream.invalidate_usage();
                        if let SessionEvent::UsageUpdated(usage) = &retired {
                            self.history_usage = Some(usage.clone());
                        }
                        self.emit(AgentEvent::Session(retired));
                        self.emit(AgentEvent::SelectionChanged(Box::new(self.selection())));
                    }
                    if matches!(update.update, acp::SessionUpdate::ConfigOptionUpdate(_))
                        && self
                            .launch_update
                            .as_ref()
                            .is_some_and(|step| self.launch_step_is_current(step))
                    {
                        self.launch_update = None;
                    }
                }
                StreamEvent::Source(Event::ConfigurationFinished { id, result }) => {
                    if self
                        .launch_configuration
                        .as_ref()
                        .is_some_and(|(expected, _, _)| *expected == id)
                    {
                        let (_, step, revision) = self
                            .launch_configuration
                            .take()
                            .expect("matching launch setter");
                        match result {
                            Ok(response) => {
                                if response.config_options.is_empty()
                                    && !(revision != self.controls.facts().revision
                                        && self.launch_step_is_current(&step))
                                {
                                    self.launch_update = Some(step);
                                } else {
                                    self.adopt_configuration(response.config_options, false);
                                    if !self.launch_step_is_current(&step) {
                                        self.launch.clear();
                                        self.launch_refused(
                                            "the agent returned a different selection",
                                        );
                                    }
                                }
                            }
                            Err(error) => {
                                self.launch.clear();
                                let detail = match error {
                                    ConfigurationError::Rejected { message, .. }
                                    | ConfigurationError::Unknown { message } => message,
                                };
                                self.launch_refused(&detail);
                            }
                        }
                        continue;
                    }
                    let Some((expected, _, _)) = &self.configuration else {
                        continue;
                    };
                    if *expected != id {
                        continue;
                    }
                    let (_, receipt, operation) =
                        self.configuration.take().expect("matched configuration");
                    let enable_auto = self
                        .pending_auto_approve
                        .take()
                        .is_some_and(|pending| pending == id);
                    match result {
                        Ok(response) => {
                            self.adopt_configuration(response.config_options, enable_auto);
                            let payload = if operation == SessionOperation::SetModel {
                                ResponsePayload::Model(self.controls.model().ok_or_else(|| {
                                    "Agent omitted effective model after configuration".into()
                                }))
                            } else {
                                ResponsePayload::Ack
                            };
                            self.response(&receipt, operation, payload);
                        }
                        Err(error) => self.configuration_failed(receipt, operation, error),
                    }
                }
                StreamEvent::Source(Event::ModeFinished { id, mode, result }) => {
                    if !self
                        .configuration
                        .as_ref()
                        .is_some_and(|(expected, _, _)| *expected == id)
                    {
                        continue;
                    }
                    let (_, receipt, operation) = self.configuration.take().expect("matched mode");
                    let enable_auto = self
                        .pending_auto_approve
                        .take()
                        .is_some_and(|pending| pending == id);
                    let confirmed =
                        self.mode_confirmation
                            .take()
                            .is_some_and(|(request, after)| {
                                request == id && self.controls.confirms_mode(after, &mode)
                            });
                    match result {
                        Ok(()) if confirmed => {
                            if enable_auto {
                                self.controls.set_auto_approve(true);
                                let _ = self.stream.set_auto_approve(true);
                                self.emit(AgentEvent::SelectionChanged(Box::new(self.selection())));
                            } else {
                                let _ = self
                                    .stream
                                    .set_auto_approve(self.controls.auto_approve_active());
                            }
                            self.response(&receipt, operation, ResponsePayload::Ack);
                        }
                        Ok(()) => self.configuration_failed(receipt, operation, ConfigurationError::Unknown {
                            message: "Agent acknowledged the mode change without a matching current-mode observation".into(),
                        }),
                        Err(error) => self.configuration_failed(receipt, operation, error),
                    }
                }
                StreamEvent::Source(Event::PromptFinished { id, result }) => {
                    if self.active == Some(id) {
                        let was_cancelling = matches!(
                            self.cancel_state,
                            Some(
                                TurnCancelState::CancelRequested { receipt }
                                    | TurnCancelState::CancelDispatched { receipt }
                            ) if receipt == id
                        );
                        self.active = None;
                        match result {
                            Ok(response) if response.stop_reason == acp::StopReason::EndTurn => {
                                if was_cancelling {
                                    self.cancel_state =
                                        Some(TurnCancelState::TurnCompleted { receipt: id });
                                }
                            }
                            Ok(response) if response.stop_reason == acp::StopReason::Cancelled => {
                                self.cancel_state =
                                    Some(TurnCancelState::TurnCancelled { receipt: id });
                                self.pause_inputs(QueuePauseReason::Cancelled);
                            }
                            Ok(_) => {
                                if was_cancelling {
                                    self.cancel_state =
                                        Some(TurnCancelState::TurnCompleted { receipt: id });
                                }
                                self.pause_inputs(QueuePauseReason::TurnFailed);
                            }
                            Err(_) => {
                                if was_cancelling {
                                    self.cancel_state =
                                        Some(TurnCancelState::CancellationUnknown { receipt: id });
                                    self.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                                        code: "acp_cancellation_unknown".into(),
                                        detail: "ACP prompt ended with transport error while cancellation was in flight".into(),
                                    }));
                                }
                                self.pause_inputs(QueuePauseReason::TurnFailed);
                            }
                        }
                    }
                }
                StreamEvent::Source(Event::PermissionRequested(request)) => {
                    self.permissions.push(request.clone());
                    self.emit(AgentEvent::PermissionRequested(request));
                }
                StreamEvent::Source(Event::PermissionSettled { request, timed_out }) => {
                    self.permissions.retain(|pending| pending.id != request);
                    self.emit(AgentEvent::PermissionSettled { request, timed_out });
                }
                StreamEvent::Source(Event::PermissionDecisionFinished { id, accepted }) => {
                    if let Some(receipt) = self.decisions.remove(&id) {
                        self.emit(AgentEvent::Response(Box::new(AgentResponse {
                            id: Some(receipt.0),
                            command: Some(SessionOperation::DecidePermission),
                            success: accepted,
                            error: (!accepted)
                                .then(|| "Permission request is no longer pending".into()),
                            payload: if accepted {
                                ResponsePayload::Ack
                            } else {
                                ResponsePayload::Other
                            },
                            selection_metadata: None,
                            output: None,
                        })));
                    }
                }
                StreamEvent::Source(Event::ForeignSession { .. }) => {
                    self.emit(AgentEvent::ForeignSession)
                }
                StreamEvent::Source(Event::PermissionDenied { .. }) => {
                    self.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                        code: "acp_permission_denied".into(),
                        detail: "ACP permission request was denied".into(),
                    }))
                }
                StreamEvent::Ignored(error) => {
                    self.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                        code: "acp_projection_ignored".into(),
                        detail: error.to_string(),
                    }))
                }
                StreamEvent::Refused(error) => {
                    self.pause_inputs(QueuePauseReason::InputRefused);
                    self.stopping = true;
                    self.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                        code: "acp_projection_refused".into(),
                        detail: error.to_string(),
                    }))
                }
                StreamEvent::Source(Event::Closed(result)) => {
                    self.pause_inputs(QueuePauseReason::Stopped);
                    self.inputs.gate.set_authority(None, false);
                    let permissions = std::mem::take(&mut self.permissions);
                    for permission in permissions {
                        self.emit(AgentEvent::PermissionSettled {
                            request: permission.id,
                            timed_out: false,
                        });
                    }
                    let decisions = std::mem::take(&mut self.decisions);
                    for (_, receipt) in decisions {
                        self.configuration_failed(
                            receipt,
                            SessionOperation::DecidePermission,
                            ConfigurationError::Unknown {
                                message: "ACP closed before permission decision completion".into(),
                            },
                        );
                    }
                    self.stopping = true;
                    if let Some(active_id) = self.active.take()
                        && matches!(
                            self.cancel_state,
                            Some(
                                TurnCancelState::CancelRequested { receipt }
                                    | TurnCancelState::CancelDispatched { receipt }
                            ) if receipt == active_id
                        )
                    {
                        self.cancel_state =
                            Some(TurnCancelState::CancellationUnknown { receipt: active_id });
                        self.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                            code: "acp_cancellation_unknown".into(),
                            detail: "ACP connection closed before turn cancellation settled".into(),
                        }));
                    }
                    if self.stream.backpressure_exceeded() {
                        self.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                            code: "acp_backpressure_exceeded".into(),
                            detail:
                                "ACP connection closed after exceeding bounded event backpressure"
                                    .into(),
                        }));
                    } else if let Err(detail) = result {
                        self.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                            code: "acp_connection_closed".into(),
                            detail,
                        }));
                    }
                    if let Some(code) = self.stream.physical_exit() {
                        self.exited = true;
                        self.emit(AgentEvent::Exited { code });
                    }
                }
            }
        }
        // Finishing the last source can itself consume the headroom. Probing
        // this snapshot's empty tail neither imports another batch nor spends
        // output capacity, and avoids requiring a nonexistent next peer wake.
        if !self.stream.batch_pending() {
            let tail = self.stream.next_in_batch();
            debug_assert!(tail.is_none());
            true
        } else {
            false
        }
    }
    fn prompt_content(
        &self,
        text: &str,
        images: &[octarium_domain::session::PromptImage],
    ) -> Result<(Vec<acp::ContentBlock>, Vec<acp::ContentBlock>), AgentCommandError> {
        use octarium_domain::session::prompt::targeted_command;
        if text.trim().is_empty() && images.is_empty() {
            return Err(AgentCommandError::InvalidCommand);
        }
        self.stream
            .input_policy()
            .validate(text, images)
            .map_err(|error| AgentCommandError::Rejected {
                code: Some("acp_prompt_refused".into()),
                message: format!("{error:?}"),
            })?;
        let wire_text = if let Some(target) =
            targeted_command(text).map_err(|_| AgentCommandError::InvalidCommand)?
        {
            if target.target() != octarium_domain::session::prompt::CommandTarget::Agent {
                return Err(AgentCommandError::InvalidCommand);
            }
            let inventory = self.controls.commands();
            if inventory.revision.is_none()
                || !inventory
                    .commands
                    .iter()
                    .any(|command| command.name == target.name())
            {
                return Err(AgentCommandError::Rejected {
                    code: Some("command_not_available".into()),
                    message: "Targeted command is not in the current Agent inventory".into(),
                });
            }
            target.native_text()
        } else {
            text.to_owned()
        };
        let mut original = vec![acp::ContentBlock::Text(acp::TextContent::new(text))];
        original.extend(images.iter().map(|image| {
            acp::ContentBlock::Image(acp::ImageContent::new(
                image.data.to_string(),
                image.mime_type.clone(),
            ))
        }));
        let mut wire = original.clone();
        wire[0] = acp::ContentBlock::Text(acp::TextContent::new(wire_text));
        Ok((wire, original))
    }

    fn enqueue(
        &mut self,
        text: String,
        images: Vec<octarium_domain::session::PromptImage>,
        revision: u64,
        original: Option<&Receipt>,
    ) -> Result<Receipt, AgentCommandError> {
        if self.queue.len() + 2 > CAPACITY {
            return Err(AgentCommandError::Backpressure {
                session_id: self.local.clone(),
                capacity: CAPACITY,
            });
        }
        // Validate before taking custody, without starting projection/history.
        self.prompt_content(&text, &images)?;
        let bytes = text
            .len()
            .saturating_add(images.iter().fold(0usize, |size, image| {
                size.saturating_add(image.mime_type.len())
                    .saturating_add(image.data.len())
                    .saturating_add(image.display_name.as_ref().map_or(0, String::len))
            }));
        self.receipt += 1;
        let receipt = Receipt::new(format!("acp-{}-{}", self.generation, self.receipt));
        self.inputs.push(
            super::queue::Pending {
                receipt: receipt.clone(),
                text,
                images,
                revision,
                bytes,
            },
            original,
            &self.local,
        )?;
        self.bootstrap_history = None;
        self.response(
            &receipt,
            SessionOperation::Prompt,
            ResponsePayload::Prompt { queued: true },
        );
        self.queue_update();
        Ok(receipt)
    }

    fn pause_inputs(&mut self, reason: QueuePauseReason) {
        self.inputs.pause = Some(reason);
        self.publish_queue_state();
    }

    fn publish_queue_state(&mut self) {
        let state = QueueState::new(self.inputs.pause);
        if self.published_queue_state != Some(state) && self.queue.len() < CAPACITY {
            self.published_queue_state = Some(state);
            self.emit(AgentEvent::QueueStateChanged(state));
        }
    }

    fn queue_update(&mut self) {
        self.emit(AgentEvent::Session(SessionEvent::QueueUpdate {
            steering: vec![],
            follow_up: self.inputs.captions(),
        }));
    }

    fn dispatch_next(&mut self) -> bool {
        if self.stopping
            || self.exited
            || self.active.is_some()
            || self.configuration.is_some()
            || self.inputs.pause.is_some()
            || self.inputs.held()
            || self.queue.len() + 16 > CAPACITY
        {
            return false;
        }
        let Some(head) = self.inputs.head() else {
            return false;
        };
        let revision = self.controls.facts().revision;
        if head.revision != revision {
            self.pause_inputs(QueuePauseReason::SettingsChanged);
            return false;
        }
        let content = self.prompt_content(&head.text, &head.images);
        let (wire, original) = match content {
            Ok(content) => content,
            Err(error) => {
                self.pause_inputs(QueuePauseReason::InputRefused);
                self.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                    code: "acp_queue_paused".into(),
                    detail: format!("Queued input is no longer eligible: {error:?}"),
                }));
                return false;
            }
        };
        let gate = self.inputs.gate.clone();
        let Some(result) =
            gate.with_ready(revision, || self.stream.prompt_without_wake(wire, original))
        else {
            return false;
        };
        match result {
            Ok(id) => {
                let pending = self.inputs.dispatched();
                self.active = Some(id);
                self.cancel_state = None;
                self.streaming = true;
                self.emit(AgentEvent::PromptDispatched {
                    receipt: pending.receipt,
                });
                self.queue_update();
                true
            }
            Err(error) => {
                self.pause_inputs(QueuePauseReason::InputRefused);
                self.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                    code: "acp_queue_paused".into(),
                    detail: error.to_string(),
                }));
                false
            }
        }
    }

    fn selection(&self) -> SessionSelection {
        SessionSelection {
            session_id: self.native.session_id.0.clone(),
            is_streaming: Some(self.streaming),
            is_compacting: Some(false),
            model: self.controls.model(),
            thinking_level: self.controls.thinking(),
            settings: Some(self.controls.facts().with_input(self.stream.input_policy())),
            ..SessionSelection::default()
        }
    }

    fn configuration_failed(
        &mut self,
        receipt: Receipt,
        operation: SessionOperation,
        error: ConfigurationError,
    ) {
        let (payload, message) = match error {
            ConfigurationError::Rejected { message, .. } => (ResponsePayload::Other, message),
            ConfigurationError::Unknown { message } => (ResponsePayload::UnknownOutcome, message),
        };
        self.emit(AgentEvent::Response(Box::new(AgentResponse {
            id: Some(receipt.0),
            command: Some(operation),
            success: false,
            error: Some(message),
            payload,
            selection_metadata: None,
            output: None,
        })));
    }

    fn response(&mut self, receipt: &Receipt, command: SessionOperation, payload: ResponsePayload) {
        self.emit(AgentEvent::Response(Box::new(AgentResponse {
            id: Some(receipt.0.clone()),
            command: Some(command),
            success: true,
            error: None,
            payload,
            selection_metadata: None,
            output: None,
        })));
    }
}
impl SessionHost {
    #[cfg(test)]
    pub(super) fn new(product: super::Product, config: AcpAgentConfig) -> Self {
        let catalog = super::catalog::Catalog::new(product, config.clone());
        Self::with_catalog(config, catalog)
    }
    pub(super) fn with_catalog(_config: AcpAgentConfig, catalog: super::catalog::Catalog) -> Self {
        Self {
            catalog,
            runtime: None,
            run: None,
            retired: None,
            retained_native: None,
            next_generation: 1,
            wake: None,
            identity: None,
            permission_consumer: Default::default(),
        }
    }

    pub(super) fn with_runtime(mut self, runtime: tokio::runtime::Handle) -> Self {
        self.runtime = Some(runtime);
        self
    }
    /// Retire only joined, semantically drained sources with no remaining
    /// response custody or dispatch hold. A small tombstone rejects reuse of
    /// the old conversation without retaining its history and tool buffers.
    fn retire_drained(&mut self) {
        let Some(run) = self.run.as_ref().filter(|run| run_is_drained(run)) else {
            return;
        };
        let Some(code) = run.stream.physical_exit() else {
            return;
        };
        self.retired = Some(AgentStopOutcome::Forced {
            session_id: run.local.clone(),
            generation: run.generation,
            code,
        });
        self.run = None;
        self.identity = None;
    }
    fn announce(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}
impl SessionHost {
    /// Connect without mutating this host. The returned stream owns the process
    /// until it is installed here or dropped.
    pub(super) fn prepare(
        &self,
        request: &AgentLaunchRequest,
    ) -> Result<PreparedAcp, AgentStartError> {
        if self.run.as_ref().is_some_and(|run| !run_is_drained(run)) {
            return Err(AgentStartError::InvalidResume {
                detail: "Previous ACP runtime still owns its conversation or terminal drain".into(),
            });
        }
        let resume = request
            .resume
            .as_ref()
            .map(|native| {
                let (workspace, remote) = self.catalog.decode(native).map_err(|error| {
                    AgentStartError::InvalidResume {
                        detail: error.to_string(),
                    }
                })?;
                if !super::catalog::same_workspace(&workspace, &request.workspace) {
                    return Err(AgentStartError::InvalidResume {
                        detail: "ACP resume workspace changed".into(),
                    });
                }
                Ok((workspace, acp::SessionId::new(remote)))
            })
            .transpose()?;
        if let Some((local, native)) = &self.retained_native
            && (local != &request.session || request.resume.as_ref() != Some(&native.locator))
        {
            return Err(AgentStartError::InvalidResume {
                detail: "An existing ACP conversation requires its exact native locator".into(),
            });
        }
        // ACP names model and thinking options only in `session/new`, so a launch
        // selection is applied to the connected session before its first turn
        // instead of being refused. Transcript markers stay the adapter's own
        // recorded selection and never reach the agent as a launch choice.
        let selection = Selection::from(&request.selection);
        let mut producer = ObservationProducer::default();
        if let Some((local, context)) = &self.identity
            && local == &request.session
        {
            producer = producer.with_session_identity(context);
        }
        let workspace = resume.as_ref().map_or_else(
            || {
                request
                    .workspace
                    .canonicalize()
                    .unwrap_or_else(|_| request.workspace.clone())
            },
            |(workspace, _)| workspace.clone(),
        );
        let mut options = SessionOptions::new(workspace.clone())
            .with_permission_consumer(self.permission_consumer.clone());
        options.history_scope = Some(self.catalog.history_scope());
        if let Some((_, remote)) = resume {
            options = options.resuming(remote);
        }
        let config =
            self.catalog
                .process_config()
                .map_err(|error| AgentStartError::InvalidResume {
                    detail: error.to_string(),
                })?;
        let scope = format!("acp-{}", producer.owner_key());
        let mut stream = match &self.runtime {
            Some(runtime) => AcpStream::connect_on_classified(config, options, scope, runtime),
            None => AcpStream::connect_classified(config, options, scope),
        }
        .map_err(|(error, kind)| {
            use crate::driver::StartupFailureKind;
            match kind {
                StartupFailureKind::ResumeUnsupported | StartupFailureKind::ResumeFailed => {
                    return AgentStartError::InvalidResume {
                        detail: error.to_string(),
                    };
                }
                StartupFailureKind::AuthenticationRequired => {
                    return AgentStartError::Transport {
                        detail: error.to_string(),
                        phase: "acp_initialize",
                        reason: "auth_required",
                    };
                }
                StartupFailureKind::TransportClosed => {
                    return AgentStartError::Transport {
                        detail: error.to_string(),
                        phase: "acp_initialize",
                        reason: "transport_closed",
                    };
                }
                _ => {}
            }
            match error {
                crate::StreamError::Connection(ConnectionError::InvalidWorkspace) => {
                    AgentStartError::InvalidResume {
                        detail: ConnectionError::InvalidWorkspace.to_string(),
                    }
                }
                crate::StreamError::Connection(ConnectionError::StartupTimeout) => {
                    AgentStartError::Transport {
                        detail: ConnectionError::StartupTimeout.to_string(),
                        phase: "acp_initialize",
                        reason: "timeout",
                    }
                }
                crate::StreamError::Connection(ConnectionError::Backpressure) => {
                    AgentStartError::Transport {
                        detail: ConnectionError::Backpressure.to_string(),
                        phase: "acp_initialize",
                        reason: "backpressure",
                    }
                }
                crate::StreamError::Connection(ConnectionError::Closed) => {
                    AgentStartError::Transport {
                        detail: ConnectionError::Closed.to_string(),
                        phase: "acp_initialize",
                        reason: "transport_closed",
                    }
                }
                other => AgentStartError::Transport {
                    detail: other.to_string(),
                    phase: "acp_initialize",
                    reason: "connection_failed",
                },
            }
        })?;
        let remote = stream.session_id().to_string();
        let native = self
            .catalog
            .identity(&workspace, &remote)
            .map_err(|error| AgentStartError::InvalidResume {
                detail: error.to_string(),
            })?;
        if request
            .resume
            .as_ref()
            .is_some_and(|expected| expected != &native.locator)
        {
            return Err(AgentStartError::InvalidResume {
                detail: "ACP load changed native identity".into(),
            });
        }
        let history = stream.take_history();
        let retained_history = crate::storage::Store::default();
        retained_history
            .put_entries(&history.entries)
            .map_err(|detail| AgentStartError::Transport {
                detail,
                phase: "acp_load",
                reason: "history_storage",
            })?;
        let mut run = Run {
            local: request.session.clone(),
            generation: 0,
            native,
            stream,
            producer,
            queue: VecDeque::new(),
            bootstrap_history: request.resume.as_ref().map(|_| {
                history
                    .entries
                    .iter()
                    .filter_map(|entry| entry.meta.id.clone())
                    .collect()
            }),
            history: retained_history,
            history_failed: false,
            history_leaf: history.leaf_id,
            history_usage: history.usage,
            streaming: false,
            stopping: false,
            exited: false,
            receipt: 0,
            controls: super::controls::Controls::new(self.catalog.product_key())
                .with_auto_approve(self.catalog.auto_approve_mode()),
            configuration: None,
            pending_auto_approve: None,
            launch: launch_steps(&selection),
            launch_configuration: None,
            launch_update: None,
            mode_confirmation: None,
            permissions: Vec::new(),
            decisions: std::collections::HashMap::new(),
            abort_response: None,
            inputs: {
                let mut inputs = super::queue::Inputs::default();
                inputs.set_wake(self.wake.clone());
                inputs
            },
            active: None,
            cancel_state: None,
            custody: 0,
            drained_after_join: false,
            published_queue_state: None,
        };
        run.finish_launch()?;
        Ok(PreparedAcp { run })
    }

    /// Install a connection produced by `prepare` and publish its generation.
    pub(super) fn install(
        &mut self,
        request: AgentLaunchRequest,
        prepared: PreparedAcp,
    ) -> Result<AgentStartResult, AgentStartError> {
        self.retire_drained();
        if self.run.as_ref().is_some_and(|run| !run_is_drained(run)) {
            return Err(AgentStartError::InvalidResume {
                detail: "Previous ACP runtime still owns its conversation or terminal drain".into(),
            });
        }
        let PreparedAcp { mut run } = prepared;
        if run.local != request.session {
            return Err(AgentStartError::InvalidResume {
                detail: "Prepared ACP connection belongs to another session".into(),
            });
        }
        if let Some((local, native)) = &self.retained_native
            && (local != &request.session || request.resume.as_ref() != Some(&native.locator))
        {
            return Err(AgentStartError::InvalidResume {
                detail: "An existing ACP conversation requires its exact native locator".into(),
            });
        }
        if request
            .resume
            .as_ref()
            .is_some_and(|expected| expected != &run.native.locator)
        {
            return Err(AgentStartError::InvalidResume {
                detail: "ACP load changed native identity".into(),
            });
        }
        let generation = self.next_generation;
        self.next_generation = generation.checked_add(1).ok_or(AgentStartError::Capacity {
            capacity: usize::MAX,
        })?;
        run.generation = generation;
        for envelope in &mut run.queue {
            envelope.generation = generation;
        }
        run.stream.set_event_ready_wake(self.wake.clone());
        run.inputs.set_wake(self.wake.clone());
        let native = run.native.clone();
        let load_supported = run.stream.supports_load_session();
        let resume_supported = run.stream.supports_resume_session();
        let history_replay = load_supported && !run.stream.resumed_without_replay();
        self.retained_native = Some((request.session, native.clone()));
        self.retired = None;
        self.run = Some(run);
        self.announce();
        Ok(
            AgentStartResult::new(generation, native).with_negotiated_recovery(
                SessionRecoverySupport {
                    exact_native_load: load_supported || resume_supported,
                    history_replay,
                    live_reattach: false,
                },
            ),
        )
    }

    #[cfg(test)]
    pub(crate) fn turn_cancel_state(&self, session: &SessionId) -> Option<TurnCancelState> {
        self.run
            .as_ref()
            .filter(|run| &run.local == session)
            .and_then(|run| run.cancel_state)
    }
}

impl AgentRuntimeHost for SessionHost {
    fn set_permission_consumer(
        &mut self,
        consumer: octarium_domain::session::permission::PermissionConsumer,
    ) {
        self.permission_consumer = consumer;
    }
    fn bind_session_identity(&mut self, session: &SessionId, context: LogContext) {
        self.identity = Some((session.clone(), context));
    }
    fn set_event_ready_wake(&mut self, wake: Option<AgentWake>) {
        self.wake = wake.clone();
        if let Some(run) = &mut self.run {
            run.inputs.set_wake(wake.clone());
            run.stream.set_event_ready_wake(wake);
        }
        if self.run.as_ref().is_some_and(|r| !r.queue.is_empty()) {
            self.announce();
        }
    }
    fn has_pending_cleanup(&self) -> bool {
        self.run.as_ref().is_some_and(|run| {
            (run.stopping || run.exited || run.stream.physical_exit().is_some())
                && !run_is_drained(run)
        })
    }
    fn has_pending_exit(&self, session: &SessionId, generation: u64) -> bool {
        self.run.as_ref().is_some_and(|run| {
            &run.local == session
                && run.generation == generation
                && !run_is_drained(run)
                && (run.stopping
                    || run.stream.physical_exit().is_some()
                    || run
                        .queue
                        .iter()
                        .any(|event| matches!(event.kind, AgentEvent::Exited { .. })))
        })
    }
    fn status(&self, session: &SessionId) -> AgentStatus {
        match &self.run {
            Some(run) if &run.local == session => {
                if run_is_drained(run) {
                    AgentStatus::NotRunning
                } else if run.stopping || run.exited || run.stream.physical_exit().is_some() {
                    AgentStatus::Stopping {
                        generation: run.generation,
                    }
                } else {
                    AgentStatus::Running {
                        generation: run.generation,
                    }
                }
            }
            _ => AgentStatus::NotRunning,
        }
    }
    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        let prepared = self.prepare(&request)?;
        self.install(request, prepared)
    }

    fn send(
        &mut self,
        session: &SessionId,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        let run = self
            .run
            .as_mut()
            .filter(|r| &r.local == session)
            .ok_or_else(|| AgentCommandError::NotRunning {
                session_id: session.clone(),
            })?;
        let drained = run.drain();
        if run.stopping || run.exited {
            return Err(AgentCommandError::Stopping {
                session_id: session.clone(),
            });
        }
        if matches!(intent, SessionIntent::Abort) {
            if run.abort_response.is_some() {
                return Err(AgentCommandError::Backpressure {
                    session_id: session.clone(),
                    capacity: 1,
                });
            }
            // Preserve the reserved Abort response even at ordinary pressure.
            // Cancel acceptance acknowledges transport dispatch without closing
            // the live turn or cancelling future turns.
            run.inputs.pause = Some(QueuePauseReason::Cancelled);
            let already_cancelling = run.active.is_some_and(|active_id| {
                matches!(
                    run.cancel_state,
                    Some(
                        TurnCancelState::CancelRequested { receipt }
                            | TurnCancelState::CancelDispatched { receipt }
                    ) if receipt == active_id
                )
            });
            if !already_cancelling {
                if let Some(active_id) = run.active {
                    run.cancel_state =
                        Some(TurnCancelState::CancelRequested { receipt: active_id });
                }
                run.stream
                    .cancel()
                    .map_err(|error| command_error(error, session))?;
                if let Some(active_id) = run.active {
                    run.cancel_state =
                        Some(TurnCancelState::CancelDispatched { receipt: active_id });
                }
            }
            run.receipt += 1;
            let receipt = Receipt::new(format!("acp-{}-{}", run.generation, run.receipt));
            // One reserved response, never blocked by ordinary output pressure.
            run.abort_response = Some((
                run.queue.len(),
                AgentEnvelope {
                    session_id: run.local.clone(),
                    generation: run.generation,
                    observation: run.producer.observe(ObservationOrigin::Output),
                    kind: AgentEvent::Response(Box::new(AgentResponse {
                        id: Some(receipt.0.clone()),
                        command: Some(SessionOperation::Abort),
                        success: true,
                        error: None,
                        payload: ResponsePayload::Ack,
                        selection_metadata: None,
                        output: None,
                    })),
                },
            ));
            self.announce();
            return Ok(receipt);
        }
        if !drained || run.queue.len() + 4 > CAPACITY {
            return Err(AgentCommandError::Backpressure {
                session_id: session.clone(),
                capacity: CAPACITY,
            });
        }
        intent.validate_command_target(octarium_agent_protocol::AgentCapabilities::full())?;
        let operation = intent.operation();
        run.receipt += 1;
        let receipt = Receipt::new(format!("acp-{}-{}", run.generation, run.receipt));
        let payload = match intent {
            SessionIntent::Prompt {
                text,
                images,
                delivery: PromptDelivery::Now,
            } => {
                if !run.inputs.is_empty() || run.active.is_some() || run.inputs.held() {
                    return Err(AgentCommandError::Rejected {
                        code: Some("queue_owned".into()),
                        message: "Pending input must be resolved before an immediate prompt".into(),
                    });
                }
                let (wire, content) = run.prompt_content(&text, &images)?;
                let id = run
                    .stream
                    .prompt_with_original(wire, content)
                    .map_err(|error| stream_prompt_error(error, session))?;
                run.bootstrap_history = None;
                run.active = Some(id);
                run.cancel_state = None;
                run.streaming = true;
                ResponsePayload::Prompt { queued: false }
            }
            SessionIntent::Prompt {
                text,
                images,
                delivery: PromptDelivery::FollowUp,
            } => {
                let revision = run.controls.facts().revision;
                let receipt = run.enqueue(text, images, revision, None)?;
                self.announce();
                return Ok(receipt);
            }
            SessionIntent::ClearQueue => {
                if !run.inputs.held() || run.custody == 0 {
                    return Err(AgentCommandError::InvalidCommand);
                }
                let follow_up = run.inputs.clear();
                run.queue_update();
                ResponsePayload::ClearedQueue(ClearedQueue {
                    steering: vec![],
                    follow_up,
                })
            }
            SessionIntent::ResumeQueue => {
                if !run.inputs.held()
                    || run.custody == 0
                    || run.active.is_some()
                    || run.configuration.is_some()
                {
                    return Err(AgentCommandError::InvalidCommand);
                }
                let revision = run.controls.facts().revision;
                let mut invalid = false;
                // Validate the whole rebuilt inventory before rebinding any item.
                for pending in run.inputs.entries() {
                    if run.prompt_content(&pending.text, &pending.images).is_err() {
                        invalid = true;
                        break;
                    }
                }
                let gate = run.inputs.gate.clone();
                if invalid
                    || gate
                        .with_ready(revision, || run.inputs.resume(revision))
                        .is_none()
                {
                    return Err(AgentCommandError::Rejected {
                        code: Some("queue_not_ready".into()),
                        message: "Queue or current settings are not eligible for resume".into(),
                    });
                }
                run.publish_queue_state();
                ResponsePayload::Ack
            }
            SessionIntent::DecidePermission { request, decision } => {
                if run.decisions.len() >= crate::permissions::CAPACITY
                    || !run
                        .permissions
                        .iter()
                        .any(|pending| pending.id == request && pending.accepts(&decision))
                {
                    return Err(AgentCommandError::InvalidCommand);
                }
                let id = run
                    .stream
                    .decide_permission(request, decision)
                    .map_err(|error| command_error(error, session))?;
                run.decisions.insert(id, receipt.clone());
                return Ok(receipt);
            }
            SessionIntent::Abort => unreachable!("reserved cancellation admission"),
            SessionIntent::ReadSelection => ResponsePayload::Selection(Ok(run.selection())),
            SessionIntent::ReadHistory { anchor } => {
                let after = match &anchor {
                    HistoryAnchor::Head => None,
                    HistoryAnchor::After(id) => Some(id.as_str()),
                };
                let entries = run
                    .history
                    .entries(after)
                    .map_err(|detail| AgentCommandError::Rejected {
                        code: Some("acp_history_storage".into()),
                        message: detail,
                    })?
                    .ok_or(AgentCommandError::InvalidCommand)?;
                run.bootstrap_history = None;
                ResponsePayload::History(Some(HistoryBatch {
                    entries,
                    leaf_id: run.history_leaf.clone(),
                    usage: run.history_usage.clone(),
                    hooks: Vec::new(),
                    hook_retention: None,
                }))
            }
            SessionIntent::ReadModels => ResponsePayload::Models(Ok(run.controls.models())),
            SessionIntent::ReadThinkingLevels => {
                ResponsePayload::ThinkingLevels(Ok(run.controls.levels()))
            }
            SessionIntent::DiscoverCommands => {
                let commands = run.controls.commands();
                if commands.revision.is_none() {
                    run.emit(AgentEvent::Response(Box::new(AgentResponse {
                        id: Some(receipt.0.clone()),
                        command: Some(operation),
                        success: false,
                        error: Some("Agent has not advertised a command inventory".into()),
                        payload: ResponsePayload::Commands(Err(
                            "command inventory is not yet observed".into(),
                        )),
                        selection_metadata: None,
                        output: None,
                    })));
                    self.announce();
                    return Ok(receipt);
                }
                ResponsePayload::Commands(Ok(commands))
            }
            SessionIntent::SetOption(change) => {
                use super::controls::{OptionChange, RemoteModeChange};
                let change = run
                    .controls
                    .option_change(&change)
                    .ok_or(AgentCommandError::InvalidCommand)?;
                let issue_remote = |run: &Run, remote: RemoteModeChange| match remote {
                    RemoteModeChange::Configuration(id, value) => {
                        (run.stream.set_config_option(id, value), None)
                    }
                    RemoteModeChange::Mode(mode) => (
                        run.stream.set_mode(mode),
                        Some(run.controls.mode_observation()),
                    ),
                };
                match change {
                    OptionChange::Configuration(id, value) => {
                        let id = run
                            .stream
                            .set_config_option(id, value)
                            .map_err(|error| command_error(error, session))?;
                        run.configuration = Some((id, receipt.clone(), operation));
                        return Ok(receipt);
                    }
                    OptionChange::Mode(mode) => {
                        let mode_after = run.controls.mode_observation();
                        let id = run
                            .stream
                            .set_mode(mode)
                            .map_err(|error| command_error(error, session))?;
                        run.mode_confirmation = Some((id, mode_after));
                        run.configuration = Some((id, receipt.clone(), operation));
                        return Ok(receipt);
                    }
                    OptionChange::EnterAutoApprove { remote } => {
                        if run.configuration.is_some() || run.launch_configuration.is_some() {
                            return Err(command_error(ConnectionError::Busy, session));
                        }
                        if let Some(remote) = remote {
                            let (result, mode_after) = issue_remote(run, remote);
                            let id = result.map_err(|error| command_error(error, session))?;
                            run.mode_confirmation = mode_after.map(|after| (id, after));
                            run.configuration = Some((id, receipt.clone(), operation));
                            run.pending_auto_approve = Some(id);
                            return Ok(receipt);
                        }
                        run.stream
                            .set_auto_approve(true)
                            .map_err(|error| command_error(error, session))?;
                        run.controls.set_auto_approve(true);
                        run.emit(AgentEvent::SelectionChanged(Box::new(run.selection())));
                        ResponsePayload::Ack
                    }
                    OptionChange::ExitAutoApprove {
                        remote,
                        already_at_remote,
                    } => {
                        if run.configuration.is_some() || run.launch_configuration.is_some() {
                            return Err(command_error(ConnectionError::Busy, session));
                        }
                        // Fail-safe toward prompting immediately even if the
                        // downstream remote mode transition fails.
                        let _ = run.stream.set_auto_approve(false);
                        run.controls.set_auto_approve(false);
                        run.emit(AgentEvent::SelectionChanged(Box::new(run.selection())));
                        if !already_at_remote && let Some(remote) = remote {
                            let (result, mode_after) = issue_remote(run, remote);
                            let id = match result {
                                Ok(id) => id,
                                Err(error) => {
                                    self.announce();
                                    return Err(command_error(error, session));
                                }
                            };
                            run.mode_confirmation = mode_after.map(|after| (id, after));
                            run.configuration = Some((id, receipt.clone(), operation));
                            self.announce();
                            return Ok(receipt);
                        }
                        ResponsePayload::Ack
                    }
                }
            }
            SessionIntent::SetModel { model } => {
                let (id, value) = run
                    .controls
                    .model_change(&model)
                    .ok_or(AgentCommandError::InvalidCommand)?;
                let id = run
                    .stream
                    .set_config_option(id, value)
                    .map_err(|error| command_error(error, session))?;
                run.configuration = Some((id, receipt.clone(), operation));
                return Ok(receipt);
            }
            SessionIntent::SetThinking { level } => {
                let (id, value) = run
                    .controls
                    .thinking_change(&level)
                    .ok_or(AgentCommandError::InvalidCommand)?;
                let id = run
                    .stream
                    .set_config_option(id, value)
                    .map_err(|error| command_error(error, session))?;
                run.configuration = Some((id, receipt.clone(), operation));
                return Ok(receipt);
            }
            unsupported => {
                return Err(unsupported
                    .required_capability()
                    .map(|capability| AgentCommandError::Unsupported { capability })
                    .unwrap_or(AgentCommandError::InvalidCommand));
            }
        };
        run.response(&receipt, operation, payload);
        self.announce();
        Ok(receipt)
    }
    fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
        Some(self)
    }

    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        Err(AgentCommandError::Unsupported {
            capability: Capability::ExtensionUi,
        })
    }
    fn stop(&mut self, session: &SessionId, timeout: Duration) -> AgentStopOutcome {
        let Some(run) = self.run.as_mut().filter(|r| &r.local == session) else {
            return self.retired.as_ref().filter(|outcome| {
                matches!(outcome, AgentStopOutcome::Forced { session_id, .. } if session_id == session)
            }).cloned().unwrap_or_else(|| AgentStopOutcome::NotRunning {
                session_id: session.clone(),
            });
        };
        run.stopping = true;
        run.pause_inputs(QueuePauseReason::Stopped);
        run.inputs.gate.set_authority(None, false);
        let result = run.stream.shutdown(timeout);
        run.drain();
        let outcome = match (result, run.stream.physical_exit()) {
            (Ok(()), Some(code)) => AgentStopOutcome::Forced {
                session_id: session.clone(),
                generation: run.generation,
                code,
            },
            _ => AgentStopOutcome::TimedOut {
                session_id: session.clone(),
                generation: run.generation,
            },
        };
        self.announce();
        outcome
    }
    fn take_history_response(
        &mut self,
        session: &SessionId,
        generation: u64,
        request: &str,
    ) -> Option<AgentEnvelope> {
        let run = self.run.as_mut()?;
        if run.local != *session
            || run.generation != generation
            || run
                .abort_response
                .as_ref()
                .is_some_and(|(preceding, _)| *preceding == 0)
            || !run
                .queue
                .front()?
                .is_history_response(session, generation, request)
        {
            return None;
        }
        let reply = run.queue.pop_front()?;
        if let Some((preceding, _)) = &mut run.abort_response {
            *preceding -= 1;
        }
        Some(reply)
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        // The preceding batch has already been handed to the owner. Never drop
        // this poll's newly extracted terminal events before returning them.
        self.retire_drained();
        let events = self
            .run
            .as_mut()
            .map(|run| {
                // Output pressure must not strand an eligible FIFO. Return
                // already-retained envelopes first, then resume this exact
                // stream snapshot with room for its control/terminal burst.
                let mut events: Vec<_> = run.queue.drain(..).collect();
                if let Some((preceding, event)) = run.abort_response.take() {
                    // No queue removal occurs between send and poll. Preserve
                    // producer order without exposing transport sequence fields.
                    events.insert(preceding.min(events.len()), event);
                }
                run.publish_queue_state();
                let mut drained = run.drain();
                // Free ordinary output before trying the bounded dispatch
                // commitment, even if the final source used all headroom.
                events.extend(run.queue.drain(..));
                if drained {
                    for _ in 0..super::queue::INPUTS {
                        if !run.dispatch_next() {
                            break;
                        }
                        drained = run.drain();
                        events.extend(run.queue.drain(..));
                        if !drained {
                            break;
                        }
                    }
                }
                let final_snapshot_drained = if run.stopping || run.stream.physical_exit().is_some()
                {
                    let _ = run.stream.shutdown(Duration::ZERO);
                    // Finish any earlier snapshot, then capture once more after
                    // join. Only that final capture can prove producer drain.
                    run.drain() && run.stream.producers_joined() && run.drain()
                } else {
                    false
                };
                events.extend(run.queue.drain(..));
                // Retained stream output is bounded and owns its next wake;
                // never require an unrelated peer event to finish this batch.
                if !drained || run.stream.batch_pending() {
                    run.inputs.announce();
                }
                run.drained_after_join = final_snapshot_drained && !run.stream.batch_pending();
                events
            })
            .unwrap_or_default();
        events
    }
}
impl QueueCustody for SessionHost {
    fn dispatch_policy(&mut self, _: &SessionId, _: u64) -> QueueDispatchPolicy {
        QueueDispatchPolicy::HostManaged
    }
    fn hold_dispatch(&mut self, session: &SessionId, generation: u64) -> Option<QueueDispatchHold> {
        self.run
            .as_ref()
            .filter(|run| &run.local == session && generation == run.generation && !run.stopping)
            .map(|run| run.inputs.hold())
    }
    fn dispatch_gate(&mut self, session: &SessionId, generation: u64) -> Option<QueueDispatchGate> {
        self.run
            .as_ref()
            .filter(|run| &run.local == session && generation == run.generation && !run.stopping)
            .map(|run| run.inputs.gate.clone())
    }
    fn replay(
        &mut self,
        session: &SessionId,
        generation: u64,
        original: &Receipt,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        let run = self
            .run
            .as_mut()
            .filter(|run| &run.local == session && generation == run.generation && !run.stopping)
            .ok_or_else(|| AgentCommandError::NotRunning {
                session_id: session.clone(),
            })?;
        if !run.inputs.held() || run.custody == 0 {
            return Err(AgentCommandError::InvalidCommand);
        }
        let drained = run.drain();
        if run.stopping || run.exited {
            return Err(AgentCommandError::Stopping {
                session_id: session.clone(),
            });
        }
        if !drained {
            return Err(AgentCommandError::Backpressure {
                session_id: session.clone(),
                capacity: CAPACITY,
            });
        }
        let SessionIntent::Prompt {
            text,
            images,
            delivery: PromptDelivery::FollowUp,
        } = intent
        else {
            return Err(AgentCommandError::InvalidCommand);
        };
        let revision = run
            .inputs
            .replay_revision(original, &text, &images)
            .ok_or(AgentCommandError::InvalidCommand)?;
        let receipt = run.enqueue(text, images, revision, Some(original))?;
        self.announce();
        Ok(receipt)
    }
    fn reserve(&mut self, session: &SessionId, generation: u64) -> bool {
        let Some(run) = self.run.as_mut().filter(|run| {
            &run.local == session
                && generation == run.generation
                && !run.stopping
                && run.custody < 256
        }) else {
            return false;
        };
        run.custody += 1;
        true
    }
    fn drained(&mut self, session: &SessionId, generation: u64) -> bool {
        self.run.as_ref().is_some_and(|run| {
            &run.local == session
                && generation == run.generation
                && run.custody != 0
                && run.drained_after_join
                && run.stream.producers_joined()
                && run.queue.is_empty()
                && run.abort_response.is_none()
        })
    }
    fn release(&mut self, session: &SessionId, generation: u64) {
        if let Some(run) = self
            .run
            .as_mut()
            .filter(|run| &run.local == session && generation == run.generation)
        {
            run.custody = run.custody.saturating_sub(1);
        }
        self.retire_drained();
    }
}

fn run_is_drained(run: &Run) -> bool {
    run.stopping
        && run.exited
        && run.drained_after_join
        && run.stream.producers_joined()
        && !run.stream.batch_pending()
        && run.queue.is_empty()
        && run.abort_response.is_none()
        && run.custody == 0
        && !run.inputs.held()
}

fn launch_start_error(detail: &str) -> AgentStartError {
    AgentStartError::Transport {
        detail: detail.into(),
        phase: "acp_initialize",
        reason: "launch_configuration",
    }
}

fn command_error(error: ConnectionError, session: &SessionId) -> AgentCommandError {
    match error {
        ConnectionError::Closed => AgentCommandError::Disconnected {
            session_id: session.clone(),
        },
        ConnectionError::Backpressure => AgentCommandError::Backpressure {
            session_id: session.clone(),
            capacity: 16,
        },
        _ => AgentCommandError::Rejected {
            code: Some("acp_refused".into()),
            message: error.to_string(),
        },
    }
}

fn stream_prompt_error(error: crate::StreamError, session: &SessionId) -> AgentCommandError {
    match error {
        crate::StreamError::Connection(conn) => command_error(conn, session),
        crate::StreamError::Busy => AgentCommandError::Rejected {
            code: Some("acp_prompt_refused".into()),
            message: "ACP stream already has an active prompt".into(),
        },
        crate::StreamError::Capacity => AgentCommandError::Rejected {
            code: Some("acp_prompt_refused".into()),
            message: "ACP prompt exceeds maximum payload size".into(),
        },
        crate::StreamError::InvalidContent => AgentCommandError::Rejected {
            code: Some("acp_prompt_refused".into()),
            message: "ACP prompt contains invalid content".into(),
        },
        other => AgentCommandError::Rejected {
            code: Some("acp_prompt_refused".into()),
            message: other.to_string(),
        },
    }
}
