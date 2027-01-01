use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use agent_client_protocol::{
    AcpAgentConfig,
    schema::ProtocolVersion,
    v1::schema::{self, ImageContent, SessionConfigOption, StopReason},
};
use morino_agent_protocol::{
    AgentCapabilities, AgentCommandError, AgentDiagnostic, AgentEnvelope, AgentEvent,
    AgentLaunchRequest, AgentResponse, AgentRuntimeHost, AgentStartError, AgentStartResult,
    AgentStatus, AgentStopOutcome, AgentWake, Capability, ClearedQueue, ExtensionReply,
    HistoryAnchor, ModelIdentity, NativeSessionIdentity, PromptDelivery, QueueCustody,
    QueueDispatchGate, QueueDispatchHold, QueueDispatchPolicy, Receipt, ResponsePayload, Selection,
    SessionIntent, SessionOperation, SessionRecoverySupport, SessionSelection, SubagentAction,
    SubagentCapabilities, SubagentObserver, ThinkingLevel,
    observation::{ObservationOrigin, ObservationProducer},
    process_host::ProcessHost,
};
use morino_domain::{
    SessionId,
    session::{
        PromptImage,
        event::SessionEvent,
        history::{HistoryBatch, SessionEntry},
        permission::{PermissionConsumer, PermissionRequest},
        prompt::CommandTarget,
        queue::{QueuePauseReason, QueueState},
        settings::SessionOptionChange,
        subagents::{
            SubagentEvent, SubagentInspectionRequest,
            observation::{ObservationEvent, ObservationFreshness},
        },
        usage::UsageSnapshot,
    },
};
use morino_logging::LogContext;
use tokio::runtime::Handle;

use super::{
    catalog::Catalog,
    controls::Controls,
    inputs::{INPUTS, Inputs, Pending},
};
use crate::{
    AcpStream, ConfigurationError, ConnectionError, Event, SessionOptions, StreamError,
    StreamEvent, storage::Store,
};

const CAPACITY: usize = 4096;
const LAUNCH_CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(15);
// A single Closed observation can settle 16 permission cards and 16 pending
// decisions, then publish lifecycle evidence. Keep that burst together; the
// stream retains all later observations until the next semantic poll.
const DRAIN_HEADROOM: usize = 64;

/// One conversation owns its ACP process, source and terminal drain.
pub(super) struct SessionHost {
    catalog: Catalog,
    runtime: Option<Handle>,
    process_host: Option<Arc<dyn ProcessHost>>,
    run: Option<Run>,
    retired: Option<AgentStopOutcome>,
    retained_native: Option<(SessionId, NativeSessionIdentity)>,
    next_generation: u64,
    wake: Option<AgentWake>,
    identity: Option<(SessionId, LogContext)>,
    permission_consumer: PermissionConsumer,
}
struct Run {
    local: SessionId,
    generation: u64,
    native: NativeSessionIdentity,
    stream: AcpStream,
    producer: ObservationProducer,
    queue: VecDeque<AgentEnvelope>,
    history: Store,
    history_failed: bool,
    history_leaf: Option<String>,
    history_usage: Option<UsageSnapshot>,
    /// Immutable Load-seeded IDs. The first accepted snapshot/input closes this
    /// one-way window; later imported continuations are ordinary replacements.
    bootstrap_history: Option<HashSet<String>>,
    streaming: bool,
    stopping: bool,
    exited: bool,
    receipt: u64,
    controls: Controls,
    configuration: Option<(u64, Receipt, SessionOperation)>,
    pending_auto_approve: Option<u64>,
    /// Model/thinking and explicit options the launch asked for, applied after
    /// `session/new` answered them: ACP names no such option before that reply,
    /// so they cannot ride it. Each batch is applied independently; a refused
    /// selection abandons only the rest of its batch so it cannot drop the
    /// explicit permission/mode batch that follows.
    launch: VecDeque<VecDeque<LaunchStep>>,
    /// The outstanding setter and the revision at which it was sent.
    launch_configuration: Option<(u64, LaunchStep, u64)>,
    /// The outstanding legacy mode setter during launch.
    launch_mode: Option<(u64, LaunchStep)>,
    /// Empty setter reply requires a session configuration update.
    launch_update: Option<LaunchStep>,
    launch_auto_approve: Option<bool>,
    launch_failure: Option<String>,
    mode_confirmation: Option<(u64, u64)>,
    permissions: Vec<PermissionRequest>,
    decisions: HashMap<u64, Receipt>,
    abort_response: Option<(usize, AgentEnvelope)>,
    supports_steering: bool,
    // `.0` is the confirmed settings revision; `.1` marks a Steer-lane item.
    inputs: Inputs<(u64, bool)>,
    active: Vec<u64>,
    cancel_state: Option<TurnCancelState>,
    custody: usize,
    drained_after_join: bool,
    published_queue_state: Option<QueueState>,
    subagent_revision: u64,
    subagent_observed: bool,
    subagent_liveness_active: Option<bool>,
    subagent_flush_scheduled: Arc<AtomicBool>,
    product_key: String,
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
#[derive(Clone)]
enum LaunchStep {
    Model(ModelIdentity),
    Thinking(ThinkingLevel),
    Option(SessionOptionChange),
}
/// ACP's order: the thinking list belongs to the model `session/new` selected,
/// then explicit draft permission/mode/provider options before the first turn.
fn launch_steps(
    selection: &Selection,
    options: &[SessionOptionChange],
) -> VecDeque<VecDeque<LaunchStep>> {
    let mut batches = VecDeque::new();
    let mut model_scoped = VecDeque::new();
    if let Some(model) = &selection.model {
        model_scoped.push_back(LaunchStep::Model(model.clone()));
    }
    if let Some(level) = &selection.thinking {
        model_scoped.push_back(LaunchStep::Thinking(level.clone()));
    }
    if !model_scoped.is_empty() {
        batches.push_back(model_scoped);
    }
    for option in options {
        batches.push_back(std::iter::once(LaunchStep::Option(option.clone())).collect());
    }
    batches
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
    fn subagent_capabilities(&self) -> SubagentCapabilities {
        if self.stream.protocol_version() == ProtocolVersion::V2 {
            SubagentCapabilities {
                refresh: true,
                inspect: true,
                steer: false,
            }
        } else {
            SubagentCapabilities::default()
        }
    }
    fn subagent_epoch(&self) -> String {
        crate::v2::subagents::subagent_epoch(&self.native.session_id.0, self.generation)
    }
    fn emit_subagents_snapshot(&mut self, freshness: ObservationFreshness) {
        let next_rev = self.subagent_revision.saturating_add(1);
        let epoch = self.subagent_epoch();
        let snapshot = self
            .stream
            .subagents_tracker()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot(
                &self.product_key,
                &self.native.session_id.0,
                &epoch,
                next_rev,
                freshness,
            );
        if let Some(snapshot) = snapshot {
            let active =
                freshness != ObservationFreshness::Disconnected && snapshot.active_executions > 0;
            self.subagent_revision = next_rev;
            self.subagent_observed = true;
            if self.queue.len() + 2 <= CAPACITY {
                self.emit(AgentEvent::Session(SessionEvent::Subagents(
                    SubagentEvent::Observation(ObservationEvent::Snapshot(Some(snapshot))),
                )));
            }
            if self.subagent_liveness_active != Some(active)
                && (active || self.subagent_liveness_active.is_some())
                && self.queue.len() + 2 <= CAPACITY
            {
                self.subagent_liveness_active = Some(active);
                self.emit(AgentEvent::Session(SessionEvent::SessionLiveness(
                    morino_domain::session::subagents::SessionLiveness {
                        active,
                        subagents_registered: true,
                    },
                )));
            }
        }
    }
    fn flush_due_subagent_inspections(
        &mut self,
        now: Instant,
        runtime: Option<&Handle>,
        wake: Option<&AgentWake>,
    ) {
        let epoch = self.subagent_epoch();
        let (inspections, next_deadline) = {
            let mut tracker = self
                .stream
                .subagents_tracker()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let inspections = tracker.take_due_inspections(
                now,
                Duration::from_millis(100),
                &self.product_key,
                &self.native.session_id.0,
                &epoch,
                self.subagent_revision,
            );
            let next_deadline = tracker.next_due_deadline(Duration::from_millis(100));
            (inspections, next_deadline)
        };
        for inspection in inspections {
            if self.queue.len() + 2 <= CAPACITY {
                self.emit(AgentEvent::Session(SessionEvent::Subagents(
                    SubagentEvent::Observation(ObservationEvent::Inspection(Some(Box::new(
                        inspection,
                    )))),
                )));
            }
        }
        if let (Some(deadline), Some(runtime), Some(wake)) = (next_deadline, runtime, wake)
            && !self.subagent_flush_scheduled.swap(true, Ordering::AcqRel)
        {
            let flag = Arc::clone(&self.subagent_flush_scheduled);
            let wake = wake.clone();
            runtime.spawn(async move {
                let wait = deadline.saturating_duration_since(Instant::now());
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
                flag.store(false, Ordering::Release);
                wake();
            });
        }
    }
    fn launch_step_is_permission(&self, step: &LaunchStep) -> bool {
        let LaunchStep::Option(change) = step else {
            return false;
        };
        change.id == "mode"
            || change.id == "morino:mode"
            || self
                .controls
                .options()
                .iter()
                .any(|option| option.id == change.id && option.category.as_deref() == Some("mode"))
    }

    fn launch_refuse(&mut self, step: &LaunchStep, detail: &str) {
        self.launch_update = None;
        if self.launch_step_is_permission(step) {
            self.launch_failure = Some(format!(
                "The requested permission option could not be applied before the first turn: {detail}"
            ));
            self.launch.clear();
        } else if let Some(batch) = self.launch.front_mut() {
            // Abandon only the rest of this batch (for example the thinking
            // level after an unadvertised model); later batches still apply.
            batch.clear();
        }
        self.launch_refused(detail);
    }

    fn launch_remaining(&self) -> bool {
        self.launch.iter().any(|batch| !batch.is_empty())
    }

    fn next_launch_step(&mut self) -> Option<LaunchStep> {
        while let Some(batch) = self.launch.front_mut() {
            if let Some(step) = batch.pop_front() {
                return Some(step);
            }
            self.launch.pop_front();
        }
        None
    }

    fn begin_launch_remote(
        &mut self,
        step: LaunchStep,
        remote: super::controls::RemoteModeChange,
    ) -> Result<(), String> {
        match remote {
            super::controls::RemoteModeChange::Configuration(id, value) => {
                let issued = self
                    .stream
                    .set_config_option(id, value)
                    .map_err(|error| error.to_string())?;
                self.launch_configuration = Some((issued, step, self.controls.facts().revision));
            }
            super::controls::RemoteModeChange::Mode(mode) => {
                let issued = self
                    .stream
                    .set_mode(mode)
                    .map_err(|error| error.to_string())?;
                self.launch_mode = Some((issued, step));
            }
        }
        Ok(())
    }

    /// Apply the launch selection now that `session/new` named the options. One
    /// configuration command at a time: ACP holds custody until it answers.
    fn advance_launch(&mut self) {
        while self.launch_configuration.is_none()
            && self.launch_mode.is_none()
            && self.launch_update.is_none()
            && self.launch_failure.is_none()
        {
            let Some(step) = self.next_launch_step() else {
                return;
            };
            if self.launch_step_is_current(&step) {
                continue;
            }
            match &step {
                LaunchStep::Model(model) => {
                    let Some((id, value)) = self.controls.model_change(model) else {
                        self.launch_refuse(&step, "the agent does not advertise this choice");
                        continue;
                    };
                    match self.stream.set_config_option(id, value) {
                        Ok(issued) => {
                            self.launch_configuration =
                                Some((issued, step, self.controls.facts().revision));
                        }
                        Err(error) => {
                            self.launch_refuse(&step, &error.to_string());
                            continue;
                        }
                    }
                }
                LaunchStep::Thinking(level) => {
                    let Some((id, value)) = self.controls.thinking_change(level) else {
                        self.launch_refuse(&step, "the agent does not advertise this choice");
                        continue;
                    };
                    match self.stream.set_config_option(id, value) {
                        Ok(issued) => {
                            self.launch_configuration =
                                Some((issued, step, self.controls.facts().revision));
                        }
                        Err(error) => {
                            self.launch_refuse(&step, &error.to_string());
                            continue;
                        }
                    }
                }
                LaunchStep::Option(change) => {
                    use super::controls::OptionChange;
                    let Some(change) = self.controls.option_change(change) else {
                        self.launch_refuse(&step, "the agent does not advertise this option");
                        continue;
                    };
                    match change {
                        OptionChange::Configuration(id, value) => {
                            match self.stream.set_config_option(id, value) {
                                Ok(issued) => {
                                    self.launch_configuration =
                                        Some((issued, step, self.controls.facts().revision));
                                }
                                Err(error) => {
                                    self.launch_refuse(&step, &error.to_string());
                                    continue;
                                }
                            }
                        }
                        OptionChange::Mode(mode) => match self.stream.set_mode(mode) {
                            Ok(issued) => self.launch_mode = Some((issued, step)),
                            Err(error) => {
                                self.launch_refuse(&step, &error.to_string());
                                continue;
                            }
                        },
                        OptionChange::EnterAutoApprove { remote } => {
                            if let Some(remote) = remote {
                                self.launch_auto_approve = Some(true);
                                if let Err(detail) = self.begin_launch_remote(step.clone(), remote)
                                {
                                    self.launch_refuse(&step, &detail);
                                    continue;
                                }
                            } else {
                                let _ = self.stream.set_auto_approve(true);
                                self.controls.set_auto_approve(true);
                                self.emit(AgentEvent::SelectionChanged(Box::new(self.selection())));
                            }
                        }
                        OptionChange::ExitAutoApprove { remote, .. } => {
                            let _ = self.stream.set_auto_approve(false);
                            self.controls.set_auto_approve(false);
                            self.emit(AgentEvent::SelectionChanged(Box::new(self.selection())));
                            if let Some(remote) = remote
                                && let Err(detail) = self.begin_launch_remote(step.clone(), remote)
                            {
                                self.launch_refuse(&step, &detail);
                                continue;
                            }
                        }
                    }
                }
            }
        }
    }

    fn launch_step_is_current(&self, step: &LaunchStep) -> bool {
        match step {
            LaunchStep::Model(requested) => self.controls.model().is_some_and(|model| {
                model.provider == requested.provider && model.id == requested.id
            }),
            LaunchStep::Thinking(level) => match self.controls.thinking().as_ref() {
                Some(current) => current == level,
                // A model that advertises no thinking option is already at the
                // catalog's `off` default: nothing to send, never a refusal.
                None => matches!(level, ThinkingLevel::Off),
            },
            LaunchStep::Option(change) => self
                .controls
                .options()
                .iter()
                .any(|option| option.id == change.id && option.current == change.value),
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
        let mut deadline = Instant::now() + LAUNCH_CONFIRMATION_TIMEOUT;
        loop {
            if !self.drain() || self.stopping || self.exited {
                return Err(launch_start_error("ACP stream could not finish startup"));
            }
            self.advance_launch();
            if let Some(failure) = self.launch_failure.take() {
                return Err(launch_start_error(&failure));
            }
            if !self.launch_remaining()
                && self.launch_configuration.is_none()
                && self.launch_mode.is_none()
                && self.launch_update.is_none()
            {
                return Ok(());
            }
            if rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .is_err()
            {
                let pending = self
                    .launch_configuration
                    .as_ref()
                    .map(|(_, step, _)| step.clone())
                    .or_else(|| self.launch_mode.as_ref().map(|(_, step)| step.clone()))
                    .or_else(|| self.launch_update.clone());
                if let Some(step) = &pending {
                    if self.launch_step_is_permission(step) {
                        return Err(launch_start_error(
                            "ACP permission launch option was not confirmed",
                        ));
                    }
                    if self.launch_configuration.is_some() {
                        return Err(launch_start_error("ACP launch setter did not reply"));
                    }
                }
                self.launch_update = None;
                self.launch_mode = None;
                if let Some(step) = pending {
                    self.launch_refuse(&step, "the agent did not confirm the new configuration");
                } else {
                    self.launch.clear();
                    self.launch_refused("the agent did not confirm the new configuration");
                }
                if self.launch_remaining() {
                    deadline = Instant::now() + LAUNCH_CONFIRMATION_TIMEOUT;
                    continue;
                }
                return Ok(());
            }
        }
    }

    /// Adopt one authoritative configuration snapshot and publish its selection.
    fn adopt_configuration(
        &mut self,
        options: Vec<SessionConfigOption>,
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
            detail: format!("Launch selection was not applied: {detail}"),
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
                        let mut inventory = self.controls.commands();
                        inventory.subagents = self.subagent_capabilities();
                        self.emit(AgentEvent::CommandsChanged(inventory));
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
                    if matches!(update.update, schema::SessionUpdate::ConfigOptionUpdate(_))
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
                                    if let Some(auto) = self.launch_auto_approve.take() {
                                        let _ = self.stream.set_auto_approve(auto);
                                        self.controls.set_auto_approve(auto);
                                    }
                                    if !self.launch_step_is_current(&step) {
                                        self.launch_refuse(
                                            &step,
                                            "the agent returned a different selection",
                                        );
                                    }
                                }
                            }
                            Err(error) => {
                                let detail = match error {
                                    ConfigurationError::Rejected { message, .. }
                                    | ConfigurationError::Unknown { message } => message,
                                };
                                self.launch_refuse(&step, &detail);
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
                    if self
                        .launch_mode
                        .as_ref()
                        .is_some_and(|(expected, _)| *expected == id)
                    {
                        let (_, step) = self.launch_mode.take().expect("matching launch mode");
                        match result {
                            Ok(()) => {
                                self.controls.mode_changed(mode);
                                if let Some(auto) = self.launch_auto_approve.take() {
                                    let _ = self.stream.set_auto_approve(auto);
                                    self.controls.set_auto_approve(auto);
                                }
                                if !self.launch_step_is_current(&step) {
                                    self.launch_refuse(
                                        &step,
                                        "the agent returned a different selection",
                                    );
                                }
                            }
                            Err(error) => {
                                let detail = match error {
                                    ConfigurationError::Rejected { message, .. }
                                    | ConfigurationError::Unknown { message } => message,
                                };
                                self.launch_refuse(&step, &detail);
                            }
                        }
                        continue;
                    }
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
                    if let Some(pos) = self.active.iter().position(|&current| current == id) {
                        self.active.remove(pos);
                        if !self.active.is_empty() {
                            // Another steered prompt is still running in this turn.
                            if let Err(detail) = result {
                                self.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                                    code: "acp_steer_failed".into(),
                                    detail,
                                }));
                            }
                            continue;
                        }
                        let was_cancelling = matches!(
                            self.cancel_state,
                            Some(
                                TurnCancelState::CancelRequested { receipt }
                                    | TurnCancelState::CancelDispatched { receipt }
                            ) if receipt == id
                        );
                        match result {
                            Ok(response) if response.stop_reason == StopReason::EndTurn => {
                                if was_cancelling {
                                    self.cancel_state =
                                        Some(TurnCancelState::TurnCompleted { receipt: id });
                                }
                            }
                            Ok(response) if response.stop_reason == StopReason::Cancelled => {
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
                // Already consumed as projection evidence, never an interactive request.
                StreamEvent::Source(Event::AutoApprovedTool { .. }) => {}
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
                StreamEvent::Source(Event::SubagentsChanged) => {
                    self.emit_subagents_snapshot(ObservationFreshness::Live);
                    self.flush_due_subagent_inspections(Instant::now(), None, None);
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
                    self.stream
                        .subagents_tracker()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clear_subscriptions();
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
                    if let Some(active_id) = self.active.last().copied()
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
                    self.active.clear();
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
                        if self.subagent_observed {
                            self.emit_subagents_snapshot(ObservationFreshness::Disconnected);
                        }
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
        images: &[PromptImage],
    ) -> Result<(Vec<schema::ContentBlock>, Vec<schema::ContentBlock>), AgentCommandError> {
        use morino_domain::session::prompt::targeted_command;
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
            if target.target() != CommandTarget::Agent {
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
        let mut original = vec![schema::ContentBlock::Text(schema::TextContent::new(text))];
        original.extend(images.iter().map(|image| {
            schema::ContentBlock::Image(ImageContent::new(
                image.data.to_string(),
                image.mime_type.clone(),
            ))
        }));
        let mut wire = original.clone();
        wire[0] = schema::ContentBlock::Text(schema::TextContent::new(wire_text));
        Ok((wire, original))
    }

    fn enqueue(
        &mut self,
        text: String,
        images: Vec<PromptImage>,
        revision: (u64, bool),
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
        self.receipt += 1;
        let receipt = Receipt::new(format!("acp-{}-{}", self.generation, self.receipt));
        self.inputs.push(
            Pending::new(receipt.clone(), text, images, revision),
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
        if self.inputs.is_empty() {
            return;
        }
        if self.inputs.pause.is_some_and(|current| current != reason) {
            return;
        }
        self.inputs.pause = Some(reason);
        self.publish_queue_state();
    }

    fn publish_queue_state(&mut self) {
        if self.inputs.is_empty() && !self.inputs.held() {
            self.inputs.pause = None;
        }
        let state = QueueState::new(self.inputs.pause);
        if self.published_queue_state != Some(state) && self.queue.len() < CAPACITY {
            self.published_queue_state = Some(state);
            self.emit(AgentEvent::QueueStateChanged(state));
        }
    }

    fn queue_update(&mut self) {
        let mut steering = Vec::new();
        let mut follow_up = Vec::new();
        for entry in self.inputs.entries() {
            if entry.revision.1 {
                steering.push(entry.text.clone());
            } else {
                follow_up.push(entry.text.clone());
            }
        }
        self.emit(AgentEvent::Session(SessionEvent::QueueUpdate {
            steering,
            follow_up,
        }));
    }

    fn dispatch_next(&mut self) -> bool {
        if self.stopping
            || self.exited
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
        let (head_revision, is_steer) = head.revision;
        let is_active = !self.active.is_empty();
        if is_active && (!is_steer || !self.supports_steering) {
            return false;
        }
        let revision = self.controls.facts().revision;
        if head_revision != revision {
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
        let Some(result) = gate.with_ready(revision, || {
            if is_steer && is_active {
                self.stream.steer_prompt_without_wake(wire, original)
            } else {
                self.stream.prompt_without_wake(wire, original)
            }
        }) else {
            return false;
        };
        match result {
            Ok(id) => {
                let pending = self.inputs.dispatched();
                self.active.push(id);
                self.cancel_state = None;
                self.streaming = true;
                self.emit(AgentEvent::PromptDispatched {
                    receipt: pending.receipt,
                });
                self.queue_update();
                true
            }
            Err(StreamError::Connection(ConnectionError::Backpressure)) => false,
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
        let catalog = Catalog::new(product, config.clone());
        Self::with_catalog(config, catalog)
    }
    pub(super) fn with_catalog(_config: AcpAgentConfig, catalog: Catalog) -> Self {
        Self {
            catalog,
            runtime: None,
            process_host: None,
            run: None,
            retired: None,
            retained_native: None,
            next_generation: 1,
            wake: None,
            identity: None,
            permission_consumer: Default::default(),
        }
    }

    pub(super) fn with_runtime(mut self, runtime: Handle) -> Self {
        self.runtime = Some(runtime);
        self
    }

    pub(super) fn with_process_host(mut self, process_host: Arc<dyn ProcessHost>) -> Self {
        self.process_host = Some(process_host);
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
                Ok((workspace, schema::SessionId::new(remote)))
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
        if !request.mcp_servers.is_empty() {
            options = options.with_mcp_servers(request.mcp_servers.clone());
        }
        options.history_scope = Some(self.catalog.history_scope());
        if let Some(host) = &self.process_host {
            options = options.with_process_host(
                Arc::clone(host),
                self.catalog.history_scope(),
                request.session.0.clone(),
            );
        }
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
                StreamError::Connection(ConnectionError::InvalidWorkspace) => {
                    AgentStartError::InvalidResume {
                        detail: ConnectionError::InvalidWorkspace.to_string(),
                    }
                }
                StreamError::Connection(ConnectionError::StartupTimeout) => {
                    AgentStartError::Transport {
                        detail: ConnectionError::StartupTimeout.to_string(),
                        phase: "acp_initialize",
                        reason: "timeout",
                    }
                }
                StreamError::Connection(ConnectionError::Backpressure) => {
                    AgentStartError::Transport {
                        detail: ConnectionError::Backpressure.to_string(),
                        phase: "acp_initialize",
                        reason: "backpressure",
                    }
                }
                StreamError::Connection(ConnectionError::Closed) => AgentStartError::Transport {
                    detail: ConnectionError::Closed.to_string(),
                    phase: "acp_initialize",
                    reason: "transport_closed",
                },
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
        let retained_history = Store::default();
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
            controls: Controls::new(self.catalog.product_key())
                .with_auto_approve(self.catalog.auto_approve_mode()),
            configuration: None,
            pending_auto_approve: None,
            launch: launch_steps(&selection, &request.selection.options),
            launch_configuration: None,
            launch_mode: None,
            launch_update: None,
            launch_auto_approve: None,
            launch_failure: None,
            mode_confirmation: None,
            permissions: Vec::new(),
            decisions: HashMap::new(),
            abort_response: None,
            supports_steering: self.catalog.prompt_steering(),
            inputs: {
                let mut inputs = Inputs::default();
                inputs.set_wake(self.wake.clone());
                inputs
            },
            active: Vec::new(),
            cancel_state: None,
            custody: 0,
            drained_after_join: false,
            published_queue_state: None,
            subagent_revision: 0,
            subagent_observed: false,
            subagent_liveness_active: None,
            subagent_flush_scheduled: Arc::new(AtomicBool::new(false)),
            product_key: self.catalog.product_key().to_owned(),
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
        let adopted_live_process = run.stream.adopted_live_process();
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
                    live_reattach: adopted_live_process,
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
    fn set_permission_consumer(&mut self, consumer: PermissionConsumer) {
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
            if !run.inputs.is_empty() {
                run.inputs.pause = Some(QueuePauseReason::Cancelled);
            }
            let already_cancelling = run.active.last().copied().is_some_and(|active_id| {
                matches!(
                    run.cancel_state,
                    Some(
                        TurnCancelState::CancelRequested { receipt }
                            | TurnCancelState::CancelDispatched { receipt }
                    ) if receipt == active_id
                )
            });
            if !already_cancelling {
                if let Some(active_id) = run.active.last().copied() {
                    run.cancel_state =
                        Some(TurnCancelState::CancelRequested { receipt: active_id });
                }
                run.stream
                    .cancel()
                    .map_err(|error| command_error(error, session))?;
                if let Some(active_id) = run.active.last().copied() {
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
        intent.validate_command_target(AgentCapabilities::full())?;
        let operation = intent.operation();
        run.receipt += 1;
        let receipt = Receipt::new(format!("acp-{}-{}", run.generation, run.receipt));
        let payload = match intent {
            SessionIntent::Prompt {
                text,
                images,
                delivery: PromptDelivery::Now,
            } => {
                if !run.inputs.is_empty() || !run.active.is_empty() || run.inputs.held() {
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
                run.active.push(id);
                run.cancel_state = None;
                run.streaming = true;
                if run.inputs.pause.take().is_some() {
                    run.publish_queue_state();
                }
                ResponsePayload::Prompt { queued: false }
            }
            SessionIntent::Prompt {
                text,
                images,
                delivery: PromptDelivery::Steer,
            } => {
                if !run.supports_steering {
                    return Err(AgentCommandError::Unsupported {
                        capability: Capability::QueueSteering,
                    });
                }
                if !run.active.is_empty()
                    && !run.inputs.held()
                    && run.inputs.pause.is_none()
                    && run.inputs.is_empty()
                    && run.configuration.is_none()
                {
                    let (wire, content) = run.prompt_content(&text, &images)?;
                    match run.stream.steer_prompt_with_original(wire, content) {
                        Ok(id) => {
                            run.bootstrap_history = None;
                            run.active.push(id);
                            run.cancel_state = None;
                            run.streaming = true;
                            ResponsePayload::Prompt { queued: false }
                        }
                        Err(StreamError::Connection(ConnectionError::Backpressure)) => {
                            let revision = run.controls.facts().revision;
                            let receipt = run.enqueue(text, images, (revision, true), None)?;
                            self.announce();
                            return Ok(receipt);
                        }
                        Err(error) => return Err(stream_prompt_error(error, session)),
                    }
                } else {
                    let revision = run.controls.facts().revision;
                    let receipt = run.enqueue(text, images, (revision, true), None)?;
                    self.announce();
                    return Ok(receipt);
                }
            }
            SessionIntent::Prompt {
                text,
                images,
                delivery: PromptDelivery::FollowUp,
            } => {
                let revision = run.controls.facts().revision;
                let receipt = run.enqueue(text, images, (revision, false), None)?;
                self.announce();
                return Ok(receipt);
            }
            SessionIntent::ClearQueue => {
                if !run.inputs.held() || run.custody == 0 {
                    return Err(AgentCommandError::InvalidCommand);
                }
                let mut steering = Vec::new();
                let mut follow_up = Vec::new();
                for entry in run.inputs.entries() {
                    if entry.revision.1 {
                        steering.push(entry.text.clone());
                    } else {
                        follow_up.push(entry.text.clone());
                    }
                }
                let _ = run.inputs.clear();
                run.queue_update();
                ResponsePayload::ClearedQueue(ClearedQueue {
                    steering,
                    follow_up,
                })
            }
            SessionIntent::ResumeQueue => {
                if !run.inputs.held() || run.custody == 0 || run.configuration.is_some() {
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
                        .with_ready(revision, || {
                            run.inputs.resume_with(|(_, is_steer)| (revision, is_steer))
                        })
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
                let mut commands = run.controls.commands();
                commands.subagents = run.subagent_capabilities();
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
                        let changed = !run.controls.auto_approve_active();
                        run.stream
                            .set_auto_approve(true)
                            .map_err(|error| command_error(error, session))?;
                        run.controls.set_auto_approve(true);
                        if changed {
                            run.emit(AgentEvent::SelectionChanged(Box::new(run.selection())));
                        }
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
                        let changed = run.controls.auto_approve_active();
                        let _ = run.stream.set_auto_approve(false);
                        run.controls.set_auto_approve(false);
                        if changed {
                            run.emit(AgentEvent::SelectionChanged(Box::new(run.selection())));
                        }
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
    fn subagents(&mut self) -> Option<&mut dyn SubagentObserver> {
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
        let runtime = self.runtime.as_ref();
        let wake = self.wake.as_ref();
        self.run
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
                run.flush_due_subagent_inspections(Instant::now(), runtime, wake);
                // Free ordinary output before trying the bounded dispatch
                // commitment, even if the final source used all headroom.
                events.extend(run.queue.drain(..));
                if drained {
                    for _ in 0..INPUTS {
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
            .unwrap_or_default()
    }
}

impl SubagentObserver for SessionHost {
    fn validate(
        &mut self,
        session: &SessionId,
        action: &SubagentAction,
    ) -> Result<(), AgentCommandError> {
        let run = self
            .run
            .as_ref()
            .filter(|run| &run.local == session && !run.stopping && !run.exited)
            .ok_or_else(|| AgentCommandError::NotRunning {
                session_id: session.clone(),
            })?;
        let caps = run.subagent_capabilities();
        match action {
            SubagentAction::Refresh => {
                if !caps.refresh {
                    return Err(AgentCommandError::Unsupported {
                        capability: Capability::SubagentControl,
                    });
                }
                Ok(())
            }
            SubagentAction::Inspect(SubagentInspectionRequest::Observation(request)) => {
                if !caps.inspect {
                    return Err(AgentCommandError::Unsupported {
                        capability: Capability::SubagentControl,
                    });
                }
                if request.limit == 0 || request.limit > crate::v2::subagents::MAX_MESSAGES {
                    return Err(AgentCommandError::InvalidCommand);
                }
                if request.target.identity.owner_session_uuid != run.native.session_id.0
                    || request.target.identity.provider_id != run.product_key
                    || request.target.epoch != run.subagent_epoch()
                {
                    return Err(AgentCommandError::InvalidCommand);
                }
                Ok(())
            }
            SubagentAction::Steer(_) => Err(AgentCommandError::Unsupported {
                capability: Capability::SubagentControl,
            }),
        }
    }

    fn discover(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError> {
        let run = self
            .run
            .as_mut()
            .filter(|run| &run.local == session && !run.stopping && !run.exited)
            .ok_or_else(|| AgentCommandError::NotRunning {
                session_id: session.clone(),
            })?;
        if run.queue.len() + 2 > CAPACITY {
            return Err(AgentCommandError::Backpressure {
                session_id: session.clone(),
                capacity: CAPACITY,
            });
        }
        let mut inventory = run.controls.commands();
        inventory.subagents = run.subagent_capabilities();
        run.receipt += 1;
        let receipt = Receipt::new(format!("acp-{}-{}", run.generation, run.receipt));
        run.response(
            &receipt,
            SessionOperation::DiscoverCommands,
            ResponsePayload::Commands(Ok(inventory)),
        );
        self.announce();
        Ok(receipt)
    }

    fn refresh(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError> {
        self.validate(session, &SubagentAction::Refresh)?;
        let run = self.run.as_mut().expect("validated running session");
        run.drain();
        run.emit_subagents_snapshot(ObservationFreshness::Live);
        run.receipt += 1;
        let receipt = Receipt::new(format!("acp-{}-{}", run.generation, run.receipt));
        self.announce();
        Ok(receipt)
    }

    fn inspect(
        &mut self,
        session: &SessionId,
        request: SubagentInspectionRequest,
    ) -> Result<Receipt, AgentCommandError> {
        self.validate(session, &SubagentAction::Inspect(request.clone()))?;
        let SubagentInspectionRequest::Observation(request) = request;
        let run = self.run.as_mut().expect("validated running session");
        let epoch = run.subagent_epoch();
        let revision = run.subagent_revision;
        let (inspection, should_subscribe) = {
            let tracker = run
                .stream
                .subagents_tracker()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let inspection = tracker.inspect(
                &request,
                &run.product_key,
                &run.native.session_id.0,
                &epoch,
                revision,
            );
            let run_id = &request.target.identity.run_id;
            let should_subscribe = tracker.is_tracked(run_id) && !tracker.is_terminal_run(run_id);
            (inspection, should_subscribe)
        };
        if should_subscribe {
            run.stream
                .subagents_tracker()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .subscribe(request, Instant::now());
        }
        run.emit(AgentEvent::Session(SessionEvent::Subagents(
            SubagentEvent::Observation(ObservationEvent::Inspection(Some(Box::new(inspection)))),
        )));
        run.receipt += 1;
        let receipt = Receipt::new(format!("acp-{}-{}", run.generation, run.receipt));
        self.announce();
        Ok(receipt)
    }

    fn unsubscribe(&mut self, session: &SessionId, request_id: &str) {
        if let Some(run) = self.run.as_mut().filter(|run| &run.local == session) {
            run.stream
                .subagents_tracker()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .unsubscribe(request_id);
        }
    }

    fn steer(
        &mut self,
        _session: &SessionId,
        _request: morino_domain::session::subagents::observation::ObservationSteerRequest,
    ) -> Result<Receipt, AgentCommandError> {
        Err(AgentCommandError::Unsupported {
            capability: Capability::SubagentControl,
        })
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
            delivery: delivery @ (PromptDelivery::FollowUp | PromptDelivery::Steer),
        } = intent
        else {
            return Err(AgentCommandError::InvalidCommand);
        };
        let is_steer = delivery == PromptDelivery::Steer;
        if is_steer && !run.supports_steering {
            return Err(AgentCommandError::InvalidCommand);
        }
        let revision = run
            .inputs
            .replay_revision(original, &text, &images)
            .ok_or(AgentCommandError::InvalidCommand)?
            .0;
        let receipt = run.enqueue(text, images, (revision, is_steer), Some(original))?;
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

fn stream_prompt_error(error: StreamError, session: &SessionId) -> AgentCommandError {
    match error {
        StreamError::Connection(conn) => command_error(conn, session),
        StreamError::Busy => AgentCommandError::Rejected {
            code: Some("acp_prompt_refused".into()),
            message: "ACP stream already has an active prompt".into(),
        },
        StreamError::Capacity => AgentCommandError::Rejected {
            code: Some("acp_prompt_refused".into()),
            message: "ACP prompt exceeds maximum payload size".into(),
        },
        StreamError::InvalidContent => AgentCommandError::Rejected {
            code: Some("acp_prompt_refused".into()),
            message: "ACP prompt contains invalid content".into(),
        },
        other => AgentCommandError::Rejected {
            code: Some("acp_prompt_refused".into()),
            message: other.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    use agent_client_protocol::AcpAgentConfig;
    use morino_agent_protocol::{
        AgentCommandError, AgentDiagnostic, AgentEnvelope, AgentEvent, AgentLaunchRequest,
        AgentResponse, AgentRuntimeHost, AgentStartError, AgentStatus, AgentStopOutcome,
        HistoryAnchor, ModelIdentity, PromptDelivery, QueueCustody, Receipt, ResponsePayload,
        SessionIntent,
    };
    use morino_domain::{
        SessionId,
        session::{
            event::SessionEvent,
            history::{EntryMeta, SessionEntry, SessionEntryKind},
            message::{ContentBlock, MessageRole, NormalizedMessage},
            queue::QueuePauseReason,
        },
    };
    use serde_json::Value;

    use super::*;
    use crate::{agent::TEST_PRODUCT, storage::Store};

    #[test]
    fn abort_uses_reserved_completion_even_when_the_runtime_output_queue_is_full() {
        let directory = tempfile::tempdir().unwrap();
        let config = AcpAgentConfig::new("python3").args([
            format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
            "cancel".into(),
        ]);
        let mut host = SessionHost::new(TEST_PRODUCT, config);
        let session = SessionId::new("saturated-runtime");
        host.start(AgentLaunchRequest::new(session.clone(), directory.path()))
            .unwrap();
        host.send(
            &session,
            SessionIntent::Prompt {
                text: "wait for cancellation".into(),
                images: vec![],
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
        let run = host.run.as_mut().unwrap();
        while run.queue.len() < CAPACITY {
            run.emit(AgentEvent::ForeignSession);
        }
        assert!(matches!(
            host.send(&session, SessionIntent::ReadSelection),
            Err(AgentCommandError::Backpressure { .. })
        ));
        let abort = host.send(&session, SessionIntent::Abort).unwrap();
        let events = host.poll();
        assert_eq!(events.iter().filter(|event| matches!(&event.kind, AgentEvent::Response(response) if response.id.as_deref() == Some(abort.0.as_str()))).count(), 1);
        let deadline = Instant::now() + Duration::from_secs(5);
        let already_settled = events
            .iter()
            .any(|event| matches!(&event.kind, AgentEvent::Session(SessionEvent::AgentSettled)));
        if !already_settled {
            loop {
                if host.poll().iter().any(|event| {
                    matches!(&event.kind, AgentEvent::Session(SessionEvent::AgentSettled))
                }) {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        host.stop(&session, Duration::from_secs(3));
    }

    #[test]
    fn stopped_leaf_reclaims_heavy_state_only_after_terminal_drain_custody_and_holds() {
        let directory = tempfile::tempdir().unwrap();
        let config = AcpAgentConfig::new("python3").args([
            format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
            "complete".into(),
        ]);
        let mut host = SessionHost::new(TEST_PRODUCT, config);
        let session = SessionId::new("retired-leaf");
        host.start(AgentLaunchRequest::new(session.clone(), directory.path()))
            .unwrap();
        let hold = host.hold_dispatch(&session, 1).unwrap();
        assert!(host.reserve(&session, 1));
        let receipt = host.send(&session, SessionIntent::ReadSelection).unwrap();
        assert!(host.stop(&session, Duration::from_secs(3)).is_terminal());
        assert!(host.run.is_some(), "stop is not semantic output drain");
        let mut events = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !host.drained(&session, 1) {
            events.extend(host.poll());
            assert!(Instant::now() < deadline);
        }
        assert!(events.iter().any(|event| matches!(&event.kind,
            AgentEvent::Response(response) if response.id.as_deref() == Some(&receipt.0))));
        assert!(
            host.run.is_some(),
            "response custody retains the joined leaf"
        );
        host.release(&SessionId::new("foreign"), 1);
        host.release(&session, 2);
        assert!(
            host.run.is_some(),
            "foreign releases cannot retire the leaf"
        );
        host.release(&session, 1);
        assert!(
            host.run.is_some(),
            "the outstanding dispatch hold still owns state"
        );
        drop(hold);
        assert!(host.poll().is_empty());
        assert!(host.run.is_none(), "drained heavy buffers are reclaimed");
        assert!(host.retired.is_some());
        assert!(matches!(host.status(&session), AgentStatus::NotRunning));
        assert!(
            matches!(host.stop(&session, Duration::ZERO), AgentStopOutcome::Forced {
            session_id, generation: 1, ..
        } if session_id == session)
        );
        assert!(!host.reserve(&session, 1));
        assert!(
            !host.drained(&session, 1),
            "a tombstone invents no custody proof"
        );
        assert!(matches!(
            host.start(AgentLaunchRequest::new(session, directory.path())),
            Err(AgentStartError::InvalidResume { .. })
        ));
    }

    #[test]
    fn retained_history_spills_large_normalized_content_without_a_session_lifetime_limit() {
        let store = Store::default();
        for index in 0..5 {
            let id = format!("large-{index}");
            let mut message = NormalizedMessage::new(
                MessageRole::Assistant,
                vec![ContentBlock::Text("x".repeat(2 * 1024 * 1024))],
                Value::Null,
            );
            message.source_entry_id = Some(id.clone());
            let entry = SessionEntry {
                meta: EntryMeta::new(Some(id.clone()), None, None, Value::Null),
                kind: SessionEntryKind::Message(message),
            };
            store.put_entry(&entry).unwrap();
            assert_eq!(store.entry(&id).unwrap().as_ref(), Some(&entry));
        }
        let full = store.entries(None).unwrap().unwrap();
        assert_eq!(full.len(), 5);
        assert_eq!(store.entries(Some("large-2")).unwrap().unwrap(), full[3..]);
        assert!(store.entries(Some("missing")).unwrap().is_none());
    }

    #[test]
    fn stream_prompt_error_preserves_disconnected_and_backpressure_classification() {
        let session = SessionId::new("acp-stream-error");
        assert!(matches!(
            stream_prompt_error(
                crate::StreamError::Connection(crate::ConnectionError::Closed),
                &session
            ),
            AgentCommandError::Disconnected { session_id } if session_id == session
        ));
        assert!(matches!(
            stream_prompt_error(
                crate::StreamError::Connection(crate::ConnectionError::Backpressure),
                &session
            ),
            AgentCommandError::Backpressure { session_id, .. } if session_id == session
        ));
        assert!(matches!(
            stream_prompt_error(
                crate::StreamError::Connection(crate::ConnectionError::PromptTooLarge),
                &session
            ),
            AgentCommandError::Rejected {
                code: Some(code),
                message,
            } if code == "acp_refused" && message.contains("PromptTooLarge")
        ));
        assert!(matches!(
            stream_prompt_error(crate::StreamError::Busy, &session),
            AgentCommandError::Rejected {
                code: Some(code),
                message,
            } if code == "acp_prompt_refused" && !message.is_empty()
        ));
        assert!(matches!(
            stream_prompt_error(crate::StreamError::Capacity, &session),
            AgentCommandError::Rejected {
                code: Some(code),
                message,
            } if code == "acp_prompt_refused" && !message.is_empty()
        ));
        assert!(matches!(
            stream_prompt_error(crate::StreamError::InvalidContent, &session),
            AgentCommandError::Rejected {
                code: Some(code),
                message,
            } if code == "acp_prompt_refused" && !message.is_empty()
        ));
    }

    #[test]
    fn abort_tracks_cancel_dispatched_until_prompt_finished_or_disconnect() {
        use super::{SessionHost, TurnCancelState};
        use crate::agent::{Catalog, KEY, Product};

        let dir = tempfile::tempdir().unwrap();
        let script = format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR"));
        let cfg =
            |mode: &str| AcpAgentConfig::new("python3").args([script.clone(), mode.to_owned()]);
        let catalog = Catalog::new(
            Product::new(KEY, ".codex", None, &["PATH", "HOME"]),
            cfg("cancel-streaming"),
        );

        // 1. Streaming cancel tracks CancelDispatched -> TurnCancelled and resets on next prompt.
        let mut host = SessionHost::with_catalog(cfg("cancel-streaming"), catalog);
        let (tx, rx) = std::sync::mpsc::channel();
        host.set_event_ready_wake(Some(Arc::new(move || {
            let _ = tx.send(());
        })));
        let local = SessionId::new("acp-cancel-state");
        host.start(AgentLaunchRequest::new(local.clone(), dir.path()))
            .unwrap();
        let _p1 = host
            .send(
                &local,
                SessionIntent::Prompt {
                    text: "turn 1".into(),
                    images: Vec::new(),
                    delivery: PromptDelivery::Now,
                },
            )
            .unwrap();
        let _a1 = host.send(&local, SessionIntent::Abort).unwrap();
        assert!(matches!(
            host.turn_cancel_state(&local),
            Some(TurnCancelState::CancelDispatched { receipt: 1 })
        ));
        let mut seen_settled = false;
        for _ in 0..40 {
            let batch = host.poll();
            if batch
                .iter()
                .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
            {
                seen_settled = true;
                break;
            }
            let _ = rx.recv_timeout(Duration::from_millis(50));
        }
        assert!(seen_settled);
        assert_eq!(
            host.turn_cancel_state(&local),
            Some(TurnCancelState::TurnCancelled { receipt: 1 })
        );
        let _p2 = host
            .send(
                &local,
                SessionIntent::Prompt {
                    text: "turn 2".into(),
                    images: Vec::new(),
                    delivery: PromptDelivery::Now,
                },
            )
            .unwrap();
        assert_eq!(
            host.turn_cancel_state(&local),
            None,
            "stale cancel state must clear when a new prompt starts"
        );
        assert!(host.stop(&local, Duration::from_secs(2)).is_terminal());

        // 2. Disconnect mid-cancel transitions to CancellationUnknown and emits advisory.
        let catalog_disc = Catalog::new(
            Product::new(KEY, ".codex", None, &["PATH", "HOME"]),
            cfg("cancel-disconnect"),
        );
        let mut disc_host = SessionHost::with_catalog(cfg("cancel-disconnect"), catalog_disc);
        let (tx2, rx2) = std::sync::mpsc::channel();
        disc_host.set_event_ready_wake(Some(Arc::new(move || {
            let _ = tx2.send(());
        })));
        let local2 = SessionId::new("acp-cancel-disconnect");
        disc_host
            .start(AgentLaunchRequest::new(local2.clone(), dir.path()))
            .unwrap();
        disc_host
            .send(
                &local2,
                SessionIntent::Prompt {
                    text: "turn disconnect".into(),
                    images: Vec::new(),
                    delivery: PromptDelivery::Now,
                },
            )
            .unwrap();
        disc_host.send(&local2, SessionIntent::Abort).unwrap();
        let mut all = Vec::new();
        for _ in 0..40 {
            all.extend(disc_host.poll());
            if all
                .iter()
                .any(|e| matches!(e.kind, AgentEvent::Exited { .. }))
            {
                break;
            }
            let _ = rx2.recv_timeout(Duration::from_millis(50));
        }
        assert!(all.iter().any(|e| matches!(
            &e.kind,
            AgentEvent::Diagnostic(AgentDiagnostic::Advisory { code, .. })
                if code == "acp_cancellation_unknown"
        )));
    }

    mod queue {
        use super::{super::super::inputs::INPUTS, *};
        use crate::agent::{KEY, TEST_PRODUCT};

        mod bootstrap {
            use serde_json::Value;

            use super::*;
            use crate::storage::Store;

            fn entry(id: &str, text: &str) -> SessionEntry {
                let mut message = NormalizedMessage::new(
                    MessageRole::Assistant,
                    vec![ContentBlock::Text(text.into())],
                    Value::Null,
                );
                message.source_entry_id = Some(id.into());
                message.producer_message_id = Some(id.into());
                SessionEntry {
                    meta: EntryMeta::new(Some(id.into()), None, None, Value::Null),
                    kind: SessionEntryKind::Message(message),
                }
            }

            #[test]
            fn loaded_continuation_authority_closes_on_first_read_or_accepted_input() {
                for closing in [
                    SessionIntent::ReadHistory {
                        anchor: HistoryAnchor::Head,
                    },
                    prompt("accepted now", PromptDelivery::Now),
                    prompt("accepted queued", PromptDelivery::FollowUp),
                ] {
                    let (mut host, session, _directory) = host("complete");
                    let seed = entry("seed", "loaded");
                    let run = host.run.as_mut().unwrap();
                    run.history = Store::default();
                    run.history.put_entry(&seed).unwrap();
                    run.history_leaf = seed.meta.id.clone();
                    run.bootstrap_history = Some(["seed".to_owned()].into_iter().collect());
                    run.queue.clear();

                    let changed = entry("seed", "loaded continuation");
                    run.retain_history_entry(changed.clone(), true);
                    assert!(matches!(&run.queue.pop_front().unwrap().kind,
                        AgentEvent::HistoryBootstrapEntryUpdated(update) if **update == changed));
                    run.retain_history_entry(changed, true);
                    assert!(
                        run.queue.is_empty(),
                        "identical snapshots are not new facts"
                    );
                    let ordinary = entry("seed", "ordinary source edit");
                    run.retain_history_entry(ordinary.clone(), false);
                    assert!(matches!(&run.queue.pop_front().unwrap().kind,
                        AgentEvent::HistoryEntryUpdated(update) if **update == ordinary));
                    let late = entry("late", "not part of load");
                    run.retain_history_entry(late.clone(), true);
                    assert!(matches!(&run.queue.pop_front().unwrap().kind,
                        AgentEvent::Session(SessionEvent::EntryAppended { entry }) if entry == &late));
                    let late = entry("late", "later imported evidence");
                    run.retain_history_entry(late.clone(), true);
                    assert!(matches!(&run.queue.pop_front().unwrap().kind,
                        AgentEvent::HistoryEntryUpdated(update) if **update == late));

                    assert!(
                        host.send(
                            &session,
                            SessionIntent::ReadHistory {
                                anchor: HistoryAnchor::After("missing".into()),
                            }
                        )
                        .is_err()
                    );
                    for delivery in [PromptDelivery::Now, PromptDelivery::FollowUp] {
                        assert!(host.send(&session, prompt(" ", delivery)).is_err());
                    }
                    let run = host.run.as_mut().unwrap();
                    assert_eq!(run.bootstrap_history.as_ref().unwrap().len(), 1);
                    let before_close = entry("seed", "still owns loaded continuation");
                    run.retain_history_entry(before_close.clone(), true);
                    assert!(matches!(&run.queue.pop_front().unwrap().kind,
                        AgentEvent::HistoryBootstrapEntryUpdated(update) if **update == before_close));

                    let queued = matches!(
                        closing,
                        SessionIntent::Prompt {
                            delivery: PromptDelivery::FollowUp,
                            ..
                        }
                    );
                    let read = matches!(closing, SessionIntent::ReadHistory { .. });
                    let receipt = host.send(&session, closing).unwrap();
                    let run = host.run.as_mut().unwrap();
                    assert!(run.bootstrap_history.is_none());
                    let responses: Vec<_> = run
                        .queue
                        .iter()
                        .filter_map(|event| match &event.kind {
                            AgentEvent::Response(response)
                                if response.id.as_deref() == Some(receipt.0.as_str()) =>
                            {
                                Some(response)
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(responses.len(), 1);
                    assert!(responses[0].success);
                    if read {
                        assert!(matches!(&responses[0].payload,
                            ResponsePayload::History(Some(batch)) if batch.entries == run.history.entries(None).unwrap().unwrap()));
                    } else {
                        assert!(
                            matches!(responses[0].payload, ResponsePayload::Prompt { queued: actual } if actual == queued)
                        );
                    }
                    if queued {
                        assert!(!run.inputs.is_empty());
                        assert!(
                            run.active.is_empty(),
                            "queue acceptance closes authority before dispatch"
                        );
                    }
                    run.queue.clear();
                    for text in ["after close", "second change after close"] {
                        let changed = entry("seed", text);
                        run.retain_history_entry(changed.clone(), true);
                        assert!(matches!(&run.queue.pop_front().unwrap().kind,
                            AgentEvent::HistoryEntryUpdated(update) if **update == changed));
                        run.retain_history_entry(changed, true);
                        assert!(run.queue.is_empty());
                        assert!(
                            run.bootstrap_history.is_none(),
                            "authority can never reopen"
                        );
                    }
                    host.stop(&session, Duration::from_secs(3));
                }
            }
        }

        mod storage_failure {
            use serde_json::Value;

            use super::*;

            #[test]
            fn one_broken_history_store_reports_once_and_preserves_prompt_terminal_evidence() {
                let (mut host, session, _directory) = host("complete");
                let receipt = host
                    .send(
                        &session,
                        prompt("single original prompt", PromptDelivery::Now),
                    )
                    .unwrap();
                let run = host.run.as_mut().unwrap();
                let mut accepted: Vec<_> = run.queue.drain(..).collect();
                run.history
                    .put("history", "broken", &serde_json::json!({"invalid":"entry"}))
                    .unwrap();
                for _ in 0..8 {
                    let mut message = NormalizedMessage::new(
                        MessageRole::Assistant,
                        vec![ContentBlock::Text("changed".into())],
                        Value::Null,
                    );
                    message.source_entry_id = Some("broken".into());
                    let entry = SessionEntry {
                        meta: EntryMeta::new(Some("broken".into()), None, None, Value::Null),
                        kind: SessionEntryKind::Message(message),
                    };
                    run.retain_history_entry(entry, false);
                }
                assert!(run.history_failed);
                assert_eq!(run.queue.iter().filter(|envelope| matches!(&envelope.kind,
                    AgentEvent::Diagnostic(AgentDiagnostic::Advisory { code, .. }) if code == "acp_history_storage")).count(), 1);
                let events = until(&mut host, |host, events| {
                    host.run
                        .as_ref()
                        .is_some_and(|run| run.stream.producers_joined())
                        && events.iter().any(|envelope| {
                            matches!(
                                &envelope.kind,
                                AgentEvent::Session(SessionEvent::AgentSettled)
                            )
                        })
                });
                accepted.extend(events);
                let events = accepted;
                assert_eq!(events.iter().filter(|envelope| matches!(&envelope.kind,
                    AgentEvent::Diagnostic(AgentDiagnostic::Advisory { code, .. }) if code == "acp_history_storage")).count(), 1);
                assert_eq!(
                    events
                        .iter()
                        .filter(|envelope| matches!(&envelope.kind,
                    AgentEvent::Response(response) if response.id.as_deref() == Some(receipt.as_str())))
                        .count(),
                    1
                );
                assert!(events.iter().any(|envelope| matches!(
                    &envelope.kind,
                    AgentEvent::Session(SessionEvent::AgentSettled)
                )));
                // Even if the underlying records become readable again, the lost interval
                // cannot be presented as an authoritative, successful partial history.
                let mut repaired = NormalizedMessage::new(
                    MessageRole::Assistant,
                    vec![ContentBlock::Text("readable again".into())],
                    Value::Null,
                );
                repaired.source_entry_id = Some("broken".into());
                host.run
                    .as_mut()
                    .unwrap()
                    .history
                    .put_entry(&SessionEntry {
                        meta: EntryMeta::new(Some("broken".into()), None, None, Value::Null),
                        kind: SessionEntryKind::Message(repaired),
                    })
                    .unwrap();
                assert!(
                    host.run
                        .as_ref()
                        .unwrap()
                        .history
                        .entries(None)
                        .unwrap()
                        .is_some()
                );
                for anchor in [HistoryAnchor::Head, HistoryAnchor::After("broken".into())] {
                    assert!(matches!(
                        host.send(&session, SessionIntent::ReadHistory { anchor }),
                        Err(AgentCommandError::Stopping { .. })
                    ));
                }
                host.stop(&session, Duration::from_secs(3));
            }
        }

        fn host(mode: &str) -> (SessionHost, SessionId, tempfile::TempDir) {
            let directory = tempfile::tempdir().unwrap();
            let config = AcpAgentConfig::new("python3").args([
                format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
                mode.into(),
            ]);
            let mut host = SessionHost::new(TEST_PRODUCT, config);
            let session = SessionId::new("fifo-runtime");
            host.start(AgentLaunchRequest::new(session.clone(), directory.path()))
                .unwrap();
            host.run.as_mut().unwrap().drain();
            (host, session, directory)
        }
        fn prompt(text: &str, delivery: PromptDelivery) -> SessionIntent {
            SessionIntent::Prompt {
                text: text.into(),
                images: vec![],
                delivery,
            }
        }
        fn until(
            host: &mut SessionHost,
            mut done: impl FnMut(&SessionHost, &[AgentEnvelope]) -> bool,
        ) -> Vec<AgentEnvelope> {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut all = Vec::new();
            loop {
                all.extend(host.poll());
                if done(host, &all) {
                    return all;
                }
                assert!(
                    Instant::now() < deadline,
                    "queue fixture did not reach expected state: active={:?} inputs={} pause={:?}",
                    host.run.as_ref().map(|r| &r.active),
                    host.run.as_ref().map_or(0, |r| r.inputs.captions().len()),
                    host.run.as_ref().and_then(|r| r.inputs.pause),
                );
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        fn users(host: &SessionHost) -> usize {
            host.run
                .as_ref()
                .unwrap()
                .history
                .entries(None)
                .unwrap()
                .unwrap()
                .iter()
                .filter(|entry| {
                    matches!(
                        &entry.kind, morino_domain::session::history::SessionEntryKind::Message(message)
                            if message.role == MessageRole::User
                    )
                })
                .count()
        }
        fn response<'a>(events: &'a [AgentEnvelope], receipt: &Receipt) -> &'a AgentResponse {
            let matches: Vec<_> = events
                .iter()
                .filter_map(|event| match &event.kind {
                    AgentEvent::Response(response)
                        if response.id.as_deref() == Some(receipt.0.as_str()) =>
                    {
                        Some(response.as_ref())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(matches.len(), 1, "one original receipt result");
            matches[0]
        }

        #[test]
        fn queued_ack_does_not_start_history_and_gate_hold_release_only_wakes_exact_fifo() {
            let (mut host, session, _directory) = host("complete");
            let first = host
                .send(&session, prompt("same", PromptDelivery::FollowUp))
                .unwrap();
            let second = host
                .send(&session, prompt("same", PromptDelivery::FollowUp))
                .unwrap();
            assert_ne!(first, second);
            assert_eq!(users(&host), 0);
            let events = host.poll();
            assert!(matches!(
                response(&events, &first).payload,
                ResponsePayload::Prompt { queued: true }
            ));
            assert!(matches!(
                response(&events, &second).payload,
                ResponsePayload::Prompt { queued: true }
            ));
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event.kind, AgentEvent::PromptDispatched { .. }))
            );
            assert_eq!(users(&host), 0, "default-denied gate cannot dispatch");
            let gate = host.dispatch_gate(&session, 1).unwrap();
            let revision = host.run.as_ref().unwrap().controls.facts().revision;
            gate.set_authority(Some(revision), true);
            let hold = host.hold_dispatch(&session, 1).unwrap();
            host.poll();
            assert_eq!(users(&host), 0);
            drop(hold);
            assert_eq!(users(&host), 0, "Drop must not dispatch inline");
            let events = until(&mut host, |host, _| {
                host.run.as_ref().unwrap().inputs.is_empty()
                    && host.run.as_ref().unwrap().active.is_empty()
            });
            let receipts: Vec<_> = events
                .iter()
                .filter_map(|event| match &event.kind {
                    AgentEvent::PromptDispatched { receipt } => Some(receipt.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(receipts, [first, second]);
            assert_eq!(
                users(&host),
                2,
                "identical text remains independent occurrences"
            );
            host.stop(&session, Duration::from_secs(3));
        }

        #[test]
        fn cancelled_turn_pauses_and_only_custodied_explicit_resume_dispatches_known_unsent() {
            let (mut host, session, _directory) = host("cancel");
            host.send(&session, prompt("active", PromptDelivery::Now))
                .unwrap();
            let queued = host
                .send(&session, prompt("waiting", PromptDelivery::FollowUp))
                .unwrap();
            let gate = host.dispatch_gate(&session, 1).unwrap();
            gate.set_authority(
                Some(host.run.as_ref().unwrap().controls.facts().revision),
                true,
            );
            host.send(&session, SessionIntent::Abort).unwrap();
            let events = until(&mut host, |host, _| {
                host.run.as_ref().unwrap().active.is_empty()
            });
            assert_eq!(
                host.run.as_ref().unwrap().inputs.pause,
                Some(QueuePauseReason::Cancelled)
            );
            assert!(events.iter().any(|event| matches!(event.kind, AgentEvent::QueueStateChanged(state) if state.pause == Some(QueuePauseReason::Cancelled))));
            assert_eq!(users(&host), 1);
            assert!(matches!(
                host.send(&session, SessionIntent::ResumeQueue),
                Err(AgentCommandError::InvalidCommand)
            ));
            let hold = host.hold_dispatch(&session, 1).unwrap();
            assert!(host.reserve(&session, 1));
            let resume = host.send(&session, SessionIntent::ResumeQueue).unwrap();
            let events = host.poll();
            assert!(matches!(
                response(&events, &resume).payload,
                ResponsePayload::Ack
            ));
            assert_eq!(
                users(&host),
                1,
                "resume Ack alone cannot pass the transaction hold"
            );
            drop(hold);
            let events = until(&mut host, |_, events| {
                events.iter().any(|event| matches!(&event.kind, AgentEvent::PromptDispatched { receipt } if receipt == &queued))
            });
            assert_eq!(users(&host), 2);
            assert!(
                events.iter().any(|event| matches!(
                    event.kind,
                    AgentEvent::Session(SessionEvent::AgentStart)
                ))
            );
            host.release(&session, 1);
            host.stop(&session, Duration::from_secs(3));
        }

        #[test]
        fn cancelled_turn_with_empty_queue_does_not_pause() {
            let (mut host, session, _directory) = host("cancel");
            host.send(&session, prompt("active", PromptDelivery::Now))
                .unwrap();
            let gate = host.dispatch_gate(&session, 1).unwrap();
            gate.set_authority(
                Some(host.run.as_ref().unwrap().controls.facts().revision),
                true,
            );
            host.send(&session, SessionIntent::Abort).unwrap();
            let events = until(&mut host, |host, _| {
                host.run.as_ref().unwrap().active.is_empty()
            });
            assert_eq!(host.run.as_ref().unwrap().inputs.pause, None);
            assert!(
                !events.iter().any(|event| matches!(
                    event.kind,
                    AgentEvent::QueueStateChanged(state) if state.pause.is_some()
                )),
                "cancelling a turn with no queued items must not emit a paused queue state"
            );

            // Follow-up queued after cancelling an empty queue must dispatch immediately without getting stuck paused.
            let queued = host
                .send(&session, prompt("follow", PromptDelivery::FollowUp))
                .unwrap();
            let follow_events = until(&mut host, |_, events| {
                events.iter().any(|event| {
                    matches!(&event.kind, AgentEvent::PromptDispatched { receipt } if receipt == &queued)
                })
            });
            assert!(follow_events.iter().any(|event| {
                matches!(&event.kind, AgentEvent::PromptDispatched { receipt } if receipt == &queued)
            }));
            host.stop(&session, Duration::from_secs(3));
        }

        #[test]
        fn clearing_last_paused_item_clears_pause_after_hold_release() {
            let (mut host, session, _directory) = host("cancel");
            host.send(&session, prompt("active", PromptDelivery::Now))
                .unwrap();
            host.send(&session, prompt("waiting", PromptDelivery::FollowUp))
                .unwrap();
            let gate = host.dispatch_gate(&session, 1).unwrap();
            gate.set_authority(
                Some(host.run.as_ref().unwrap().controls.facts().revision),
                true,
            );
            host.send(&session, SessionIntent::Abort).unwrap();
            until(&mut host, |host, _| {
                host.run.as_ref().unwrap().active.is_empty()
            });
            assert_eq!(
                host.run.as_ref().unwrap().inputs.pause,
                Some(QueuePauseReason::Cancelled)
            );

            let hold = host.hold_dispatch(&session, 1).unwrap();
            assert!(host.reserve(&session, 1));
            let clear = host.send(&session, SessionIntent::ClearQueue).unwrap();
            let events = host.poll();
            assert_eq!(response(&events, &clear).cleared().follow_up, ["waiting"]);
            assert_eq!(
                host.run.as_ref().unwrap().inputs.pause,
                Some(QueuePauseReason::Cancelled),
                "pause stays preserved while backend rebuild hold is active"
            );

            drop(hold);
            let cleared_events = host.poll();
            assert_eq!(host.run.as_ref().unwrap().inputs.pause, None);
            assert!(cleared_events.iter().any(|event| matches!(
                event.kind,
                AgentEvent::QueueStateChanged(state) if state.pause.is_none()
            )));
            host.release(&session, 1);
            host.stop(&session, Duration::from_secs(3));
        }

        #[test]
        fn revision_change_rebuild_preserves_original_provenance_and_rejects_later_owner_replay() {
            let (mut host, session, _directory) = host("complete");
            let original = host
                .send(&session, prompt("keep", PromptDelivery::FollowUp))
                .unwrap();
            let old = host.run.as_ref().unwrap().controls.facts().revision;
            let gate = host.dispatch_gate(&session, 1).unwrap();
            gate.set_authority(Some(old), true);
            host.run.as_mut().unwrap().controls.replace(vec![]);
            host.poll();
            assert_eq!(users(&host), 0);
            assert_eq!(
                host.run.as_ref().unwrap().inputs.pause,
                Some(QueuePauseReason::SettingsChanged)
            );
            let hold = host.hold_dispatch(&session, 1).unwrap();
            assert!(host.reserve(&session, 1));
            let clear = host.send(&session, SessionIntent::ClearQueue).unwrap();
            let events = host.poll();
            assert_eq!(response(&events, &clear).cleared().follow_up, ["keep"]);
            assert!(
                host.replay(
                    &session,
                    1,
                    &original,
                    prompt("different", PromptDelivery::FollowUp)
                )
                .is_err()
            );
            let replay = host
                .replay(
                    &session,
                    1,
                    &original,
                    prompt("keep", PromptDelivery::FollowUp),
                )
                .unwrap();
            assert_ne!(replay, original);
            assert_eq!(
                host.run.as_ref().unwrap().inputs.head().unwrap().revision.0,
                old
            );
            let new = host.run.as_ref().unwrap().controls.facts().revision;
            assert!(
                host.send(&session, SessionIntent::ResumeQueue).is_err(),
                "old readiness cannot rebind selection"
            );
            gate.set_authority(Some(new), true);
            host.send(&session, SessionIntent::ResumeQueue).unwrap();
            host.poll();
            assert_eq!(users(&host), 0);
            let final_clear = host.send(&session, SessionIntent::ClearQueue).unwrap();
            assert!(response(&host.poll(), &final_clear).success);
            drop(hold);
            host.release(&session, 1);
            let later_hold = host.hold_dispatch(&session, 1).unwrap();
            assert!(host.reserve(&session, 1));
            assert!(
                host.replay(
                    &session,
                    1,
                    &replay,
                    prompt("keep", PromptDelivery::FollowUp)
                )
                .is_err(),
                "settled clear provenance cannot resurrect under a later owner"
            );
            assert_eq!(users(&host), 0);
            drop(later_hold);
            host.release(&session, 1);
            host.stop(&session, Duration::from_secs(3));
        }

        #[test]
        fn output_pressure_drain_dispatches_an_authorized_head_without_an_unrelated_wake() {
            let (mut host, session, _directory) = host("complete");
            let queued = host
                .send(&session, prompt("after pressure", PromptDelivery::FollowUp))
                .unwrap();
            let revision = host.run.as_ref().unwrap().controls.facts().revision;
            host.dispatch_gate(&session, 1)
                .unwrap()
                .set_authority(Some(revision), true);
            let run = host.run.as_mut().unwrap();
            while run.queue.len() < super::super::CAPACITY {
                run.emit(AgentEvent::ForeignSession);
            }
            for _ in 0..32 {
                assert!(matches!(
                    host.send(&session, SessionIntent::ReadSelection),
                    Err(AgentCommandError::Backpressure { .. })
                ));
                assert_eq!(
                    host.run.as_ref().unwrap().queue.len(),
                    super::super::CAPACITY
                );
            }
            let events = host.poll();
            assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::PromptDispatched { receipt } if receipt == &queued)));
            assert_eq!(
                users(&host),
                1,
                "the pressure-draining poll must progress without a new peer event"
            );
            host.stop(&session, Duration::from_secs(3));
        }

        #[test]
        fn notification_and_turn_completion_share_a_batch_without_rebinding_queued_settings() {
            for (mode, changes) in [
                ("fifo-same-settings", false),
                ("fifo-changed-settings", true),
            ] {
                let (mut host, session, _directory) = host(mode);
                host.send(&session, prompt("active", PromptDelivery::Now))
                    .unwrap();
                let queued = host
                    .send(&session, prompt("follow up", PromptDelivery::FollowUp))
                    .unwrap();
                let revision = host.run.as_ref().unwrap().controls.facts().revision;
                host.dispatch_gate(&session, 1)
                    .unwrap()
                    .set_authority(Some(revision), true);
                let setter = host
                    .send(
                        &session,
                        SessionIntent::SetModel {
                            model: ModelIdentity::new(KEY, "model-a"),
                        },
                    )
                    .unwrap();
                // Import no source events while ordinary output is saturated. Repeated
                // refused reads cannot accumulate an unbounded second output queue.
                let run = host.run.as_mut().unwrap();
                while run.queue.len() < super::super::CAPACITY {
                    run.emit(AgentEvent::ForeignSession);
                }
                for _ in 0..8 {
                    assert!(host.send(&session, SessionIntent::ReadSelection).is_err());
                    assert_eq!(
                        host.run.as_ref().unwrap().queue.len(),
                        super::super::CAPACITY
                    );
                }
                let events = until(&mut host, |host, events| {
                    let run = host.run.as_ref().unwrap();
                    events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(reply) if reply.id.as_deref() == Some(&setter.0)))
                        && run.active.is_empty() && (changes || run.inputs.is_empty())
                });
                assert_eq!(
                    host.run.as_ref().unwrap().controls.facts().revision != revision,
                    changes
                );
                assert!(response(&events, &setter).success);
                let dispatched = events.iter().any(|event| matches!(&event.kind, AgentEvent::PromptDispatched { receipt } if receipt == &queued));
                assert_eq!(dispatched, !changes);
                assert_eq!(users(&host), if changes { 1 } else { 2 });
                if changes {
                    assert_eq!(
                        host.run.as_ref().unwrap().inputs.pause,
                        Some(QueuePauseReason::SettingsChanged)
                    );
                    assert_eq!(
                        host.run.as_ref().unwrap().inputs.head().unwrap().revision.0,
                        revision
                    );
                }
                host.stop(&session, Duration::from_secs(3));
            }
        }

        #[test]
        fn capacity_refuses_new_payload_and_joined_custody_waits_for_semantic_poll_boundary() {
            let (mut host, session, _directory) = host("complete");
            for index in 0..INPUTS {
                host.send(
                    &session,
                    prompt(&format!("queued-{index}"), PromptDelivery::FollowUp),
                )
                .unwrap();
            }
            assert!(matches!(
                host.send(&session, prompt("not accepted", PromptDelivery::FollowUp)),
                Err(AgentCommandError::Backpressure { .. })
            ));
            assert_eq!(host.run.as_ref().unwrap().inputs.captions().len(), 16);
            assert_eq!(users(&host), 0);
            assert!(host.reserve(&session, 1));
            assert!(!host.drained(&session, 1));
            host.stop(&session, Duration::from_secs(3));
            assert!(
                !host.drained(&session, 1),
                "join without terminal semantic drain is not proof"
            );
            until(&mut host, |host, _| {
                host.run.as_ref().unwrap().drained_after_join
            });
            assert!(host.drained(&session, 1));
            assert!(!host.drained(&session, 2));
            host.release(&session, 1);
            assert!(!host.drained(&session, 1));
        }

        fn steering_host(mode: &str) -> (SessionHost, SessionId, tempfile::TempDir) {
            let directory = tempfile::tempdir().unwrap();
            let config = AcpAgentConfig::new("python3").args([
                format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
                mode.into(),
            ]);
            let product = crate::agent::Product::new(
                KEY,
                ".codex",
                Some("CODEX_HOME"),
                &["PATH", "CODEX_PATH", "CODEX_HOME", "HOME"],
            )
            .with_prompt_steering();
            let mut host = SessionHost::new(product, config);
            let session = SessionId::new("queue-steer");
            host.start(AgentLaunchRequest::new(session.clone(), directory.path()))
                .unwrap();
            host.run.as_mut().unwrap().drain();
            (host, session, directory)
        }

        fn assistant_texts(events: &[AgentEnvelope]) -> Vec<String> {
            events
                .iter()
                .filter_map(|event| match &event.kind {
                    AgentEvent::Session(SessionEvent::MessageEnd { message })
                        if message.role
                            == morino_domain::session::message::MessageRole::Assistant =>
                    {
                        Some(
                            message
                                .blocks
                                .iter()
                                .filter_map(|b| match b {
                                    morino_domain::session::message::ContentBlock::Text(t) => {
                                        Some(t.as_str())
                                    }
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

        #[test]
        fn non_steering_product_rejects_steer_delivery() {
            let (mut host, session, _directory) = host("complete");
            assert!(matches!(
                host.send(&session, prompt("try steer", PromptDelivery::Steer)),
                Err(AgentCommandError::Unsupported {
                    capability: Capability::QueueSteering
                })
            ));
            host.stop(&session, Duration::from_secs(3));
        }

        #[test]
        fn steering_product_steers_active_turn_without_premature_settle_and_keeps_follow_up() {
            let (mut host, session, _directory) = steering_host("steer");
            let revision = host.run.as_ref().unwrap().controls.facts().revision;
            host.dispatch_gate(&session, 1)
                .unwrap()
                .set_authority(Some(revision), true);
            host.send(&session, prompt("first", PromptDelivery::Now))
                .unwrap();
            let started = until(&mut host, |_, events| {
                events.iter().any(|event| {
                    matches!(
                        &event.kind,
                        AgentEvent::Session(SessionEvent::MessageUpdate {
                            delta: morino_domain::session::message::MessageDelta::Text { delta, .. }
                        }) if delta == "starting"
                    )
                })
            });
            assert!(
                !started
                    .iter()
                    .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
            );
            let steer_receipt = host
                .send(&session, prompt("redirect", PromptDelivery::Steer))
                .unwrap();
            let follow = host
                .send(&session, prompt("after", PromptDelivery::FollowUp))
                .unwrap();
            let events = until(&mut host, |host, events| {
                host.run.as_ref().unwrap().active.is_empty()
                    && host.run.as_ref().unwrap().inputs.is_empty()
                    && events
                        .iter()
                        .any(|e| matches!(&e.kind, AgentEvent::PromptDispatched { receipt } if receipt == &follow))
                    && events
                        .iter()
                        .filter(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
                        .count()
                        >= 2
            });
            let settled_count = events
                .iter()
                .filter(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
                .count();
            assert_eq!(settled_count, 2, "turn 1 (steered) and turn 2 (follow-up)");
            assert!(
                events.iter().any(|e| matches!(&e.kind, AgentEvent::PromptDispatched { receipt } if receipt == &steer_receipt))
                    || response(&events, &steer_receipt).success
            );
            assert_eq!(users(&host), 3);
            let texts = assistant_texts(&events);
            assert!(
                texts.iter().any(|t| t == "starting continued"),
                "step-1 chunks must remain contiguous across steer: {texts:?}"
            );
            assert!(
                texts.iter().any(|t| t == "steered reply"),
                "steered step-3 reply must be emitted: {texts:?}"
            );
            host.stop(&session, Duration::from_secs(3));
        }

        #[test]
        fn steering_product_custody_send_now_upgrades_item_to_steer_and_holds_follow_up() {
            let (mut host, session, _directory) = steering_host("steer");
            let revision = host.run.as_ref().unwrap().controls.facts().revision;
            host.dispatch_gate(&session, 1)
                .unwrap()
                .set_authority(Some(revision), true);
            host.send(&session, prompt("active", PromptDelivery::Now))
                .unwrap();
            until(&mut host, |_, events| {
                events.iter().any(|event| {
                    matches!(
                        &event.kind,
                        AgentEvent::Session(SessionEvent::MessageUpdate {
                            delta: morino_domain::session::message::MessageDelta::Text { delta, .. }
                        }) if delta == "starting"
                    )
                })
            });
            let first = host
                .send(&session, prompt("later", PromptDelivery::FollowUp))
                .unwrap();
            let second = host
                .send(&session, prompt("urgent", PromptDelivery::FollowUp))
                .unwrap();
            host.poll();
            let hold = host.hold_dispatch(&session, 1).unwrap();
            assert!(host.reserve(&session, 1));
            let clear = host.send(&session, SessionIntent::ClearQueue).unwrap();
            let cleared = host.poll();
            assert_eq!(
                response(&cleared, &clear).cleared().follow_up,
                ["later", "urgent"]
            );
            let steer_replay = host
                .replay(
                    &session,
                    1,
                    &second,
                    prompt("urgent", PromptDelivery::Steer),
                )
                .unwrap();
            let follow_replay = host
                .replay(
                    &session,
                    1,
                    &first,
                    prompt("later", PromptDelivery::FollowUp),
                )
                .unwrap();
            drop(hold);
            host.release(&session, 1);
            let events = until(&mut host, |host, events| {
                host.run.as_ref().unwrap().active.is_empty()
                    && host.run.as_ref().unwrap().inputs.is_empty()
                    && events
                        .iter()
                        .filter(|e| {
                            matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled))
                        })
                        .count()
                        >= 2
            });
            let dispatched: Vec<_> = events
                .iter()
                .filter_map(|e| match &e.kind {
                    AgentEvent::PromptDispatched { receipt } => Some(receipt.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(dispatched, vec![steer_replay, follow_replay]);
            let texts = assistant_texts(&events);
            assert!(texts.iter().any(|t| t == "starting continued"), "{texts:?}");
            assert!(texts.iter().any(|t| t == "steered reply"), "{texts:?}");
            host.stop(&session, Duration::from_secs(3));
        }
    }

    mod usage {
        use morino_domain::session::usage::UsageSnapshot;

        use super::*;
        use crate::agent::{KEY, TEST_PRODUCT};

        fn until(
            host: &mut SessionHost,
            mut done: impl FnMut(&[AgentEnvelope]) -> bool,
        ) -> Vec<AgentEnvelope> {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut events = Vec::new();
            loop {
                events.extend(host.poll());
                if done(&events) {
                    return events;
                }
                assert!(Instant::now() < deadline, "usage fixture did not settle");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        fn observations(events: &[AgentEnvelope]) -> Vec<&UsageSnapshot> {
            events
                .iter()
                .filter_map(|event| match &event.kind {
                    AgentEvent::Session(SessionEvent::UsageUpdated(usage)) => Some(usage),
                    _ => None,
                })
                .collect()
        }

        #[test]
        fn actual_settings_change_retires_context_until_fresh_usage_without_guessing_identity() {
            let directory = tempfile::tempdir().unwrap();
            let config = AcpAgentConfig::new("python3").args([
                format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
                "usage-settings".into(),
            ]);
            let mut host = SessionHost::new(TEST_PRODUCT, config);
            let session = SessionId::new("usage-runtime");
            host.start(AgentLaunchRequest::new(session.clone(), directory.path()))
                .unwrap();
            let startup = until(&mut host, |events| {
                observations(events)
                    .iter()
                    .any(|usage| usage.context_tokens == Some(42))
            });
            let original = observations(&startup)
                .into_iter()
                .find(|usage| usage.context_tokens == Some(42))
                .unwrap()
                .clone();
            let same = host
                .send(
                    &session,
                    SessionIntent::SetModel {
                        model: ModelIdentity::new(KEY, "model-b"),
                    },
                )
                .unwrap();
            let same = until(&mut host, |events| {
                events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(response) if response.id.as_deref() == Some(&same.0)))
            });
            assert!(
                observations(&same).is_empty(),
                "identical effective snapshots preserve occupancy"
            );
            let change = host
                .send(
                    &session,
                    SessionIntent::SetModel {
                        model: ModelIdentity::new(KEY, "model-a"),
                    },
                )
                .unwrap();
            let changed = until(&mut host, |events| {
                events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(response) if response.id.as_deref() == Some(&change.0)))
            });
            let retired = observations(&changed);
            assert_eq!(retired.len(), 1);
            assert_eq!(retired[0].context_tokens, None);
            assert_eq!(retired[0].context_window, None);
            assert_eq!(retired[0].counters_available, Some(false));
            assert!(retired[0].provider.is_none() && retired[0].model.is_none());
            assert_eq!(
                retired[0].observation.as_ref().unwrap().source,
                original.observation.as_ref().unwrap().source
            );
            assert!(
                retired[0].observation.as_ref().unwrap().sequence
                    > original.observation.as_ref().unwrap().sequence
            );
            host.send(
                &session,
                SessionIntent::Prompt {
                    text: "fresh context".into(),
                    images: vec![],
                    delivery: PromptDelivery::Now,
                },
            )
            .unwrap();
            let fresh = until(&mut host, |events| {
                observations(events)
                    .iter()
                    .any(|usage| usage.context_tokens == Some(7))
            });
            let fresh = observations(&fresh)
                .into_iter()
                .find(|usage| usage.context_tokens == Some(7))
                .unwrap();
            assert_eq!(fresh.context_window, Some(2000));
            assert!(
                fresh.observation.as_ref().unwrap().sequence
                    > retired[0].observation.as_ref().unwrap().sequence
            );
            assert!(fresh.provider.is_none() && fresh.model.is_none());
            host.stop(&session, Duration::from_secs(3));
        }
    }
}
