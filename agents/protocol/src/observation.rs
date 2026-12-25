//! Safe transport evidence; producer identity is allocated even when capture is off.
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use morino_logging::{
    EventSource, EventSpec, FieldKind, FieldSpec, IdentityKind, Level, LogContext, Logger,
};

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
#[derive(Clone, Debug)]
pub struct ObservationProducer {
    owner: u64,
    next: Arc<AtomicU64>,
    session_identity: Option<Arc<LogContext>>,
}
impl Default for ObservationProducer {
    fn default() -> Self {
        Self {
            owner: NEXT_OWNER.fetch_add(1, Ordering::Relaxed),
            next: Arc::new(AtomicU64::new(1)),
            session_identity: None,
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct AgentObservation {
    owner: u64,
    sequence: u64,
    source: ObservationOrigin,
    session_identity: Option<Arc<LogContext>>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ObservationOrigin {
    Output,
    Synthetic,
    Supervisor,
}
impl ObservationOrigin {
    #[allow(non_upper_case_globals)]
    pub const Stdout: Self = Self::Output;
}
impl ObservationProducer {
    /// Bind logical identity without changing this producer incarnation/sequence.
    pub fn with_session_identity(mut self, context: &LogContext) -> Self {
        self.session_identity = context
            .session_ref()
            .map(|_| Arc::new(context.session_identity()));
        self
    }

    pub fn owner_key(&self) -> String {
        self.owner.to_string()
    }
    /// Owner-local operations share this producer incarnation without borrowing session identity.
    pub fn operation_context(&self, logger: &Logger, sequence: u64) -> LogContext {
        let owner = logger
            .reference(IdentityKind::RuntimeOwner, None, &self.owner.to_string())
            .expect("bounded owner");
        let operation = logger
            .reference(IdentityKind::Operation, Some(&owner), &sequence.to_string())
            .expect("bounded sequence");
        LogContext::new()
            .with_reference(IdentityKind::RuntimeOwner, owner)
            .with_reference(IdentityKind::Operation, operation)
    }
    pub fn observe(&self, source: ObservationOrigin) -> AgentObservation {
        AgentObservation {
            owner: self.owner,
            sequence: self.next.fetch_add(1, Ordering::Relaxed),
            source,
            session_identity: self.session_identity.clone(),
        }
    }
    pub fn context(&self, logger: &Logger, session: &str, generation: u64) -> LogContext {
        self.observe_context(logger, session, generation, None)
    }
    fn observe_context(
        &self,
        logger: &Logger,
        session: &str,
        generation: u64,
        observation: Option<&AgentObservation>,
    ) -> LogContext {
        let owner = logger
            .reference(IdentityKind::RuntimeOwner, None, &self.owner.to_string())
            .expect("bounded owner");
        let mut context = self
            .session_identity
            .as_deref()
            .cloned()
            .unwrap_or_default();
        if generation > 0 {
            context = context.with_generation(generation);
        }
        if context.session_ref().is_none()
            && let Some(session) = logger.reference(IdentityKind::Session, Some(&owner), session)
        {
            context = context.with_reference(IdentityKind::Session, session);
        }
        context = context.with_reference(IdentityKind::RuntimeOwner, owner.clone());
        if let Some(observation) = observation {
            context = context.with_observation(
                owner,
                observation.sequence,
                match observation.source {
                    ObservationOrigin::Output => EventSource::Stdout,
                    ObservationOrigin::Synthetic => EventSource::Synthetic,
                    ObservationOrigin::Supervisor => EventSource::Supervisor,
                },
            );
        }
        context
    }
}
impl AgentObservation {
    pub fn is_stdout(&self) -> bool {
        self.source == ObservationOrigin::Output
    }
    /// For independent synthetic producers, not to reconstruct an existing observation.
    pub fn synthetic() -> Self {
        ObservationProducer::default().observe(ObservationOrigin::Synthetic)
    }
    pub fn context(&self, logger: &Logger, session: &str, generation: u64) -> LogContext {
        let owner = logger
            .reference(IdentityKind::RuntimeOwner, None, &self.owner.to_string())
            .expect("bounded owner");
        let mut context = self
            .session_identity
            .as_deref()
            .cloned()
            .unwrap_or_default();
        if generation > 0 {
            context = context.with_generation(generation);
        }
        if context.session_ref().is_none()
            && let Some(session) = logger.reference(IdentityKind::Session, Some(&owner), session)
        {
            context = context.with_reference(IdentityKind::Session, session);
        }
        context.with_observation(
            owner,
            self.sequence,
            match self.source {
                ObservationOrigin::Output => EventSource::Stdout,
                ObservationOrigin::Synthetic => EventSource::Synthetic,
                ObservationOrigin::Supervisor => EventSource::Supervisor,
            },
        )
    }
    pub fn response_rejected(
        &self,
        logger: Option<&Logger>,
        session: &str,
        generation: u64,
        command: &str,
        reason: &'static str,
    ) {
        if let Some(logger) = logger {
            logger.emit(
                &EVENT_OBSERVED,
                &self.context(logger, session, generation),
                |f| {
                    f.label("stage", "response");
                    f.label("disposition", "rejected");
                    f.label("reason", reason);
                    f.label("command", response_command_kind(command));
                },
            );
        }
    }
    pub fn trace(
        &self,
        logger: Option<&Logger>,
        session: &str,
        generation: u64,
        stage: &'static str,
        disposition: &'static str,
        states: (&'static str, &'static str),
    ) {
        if let Some(logger) = logger {
            logger.emit(
                &EVENT_OBSERVED,
                &self.context(logger, session, generation),
                |f| {
                    f.label("stage", stage);
                    f.label("disposition", disposition);
                    f.label("before", states.0);
                    f.label("after", states.1);
                },
            );
        }
    }
}
pub const STATES: &[&str] = &[
    "unknown",
    "dormant",
    "starting",
    "idle",
    "running",
    "retrying",
    "compacting",
    "waiting_for_input",
    "stopping",
    "crashed",
];
pub static EVENT_OBSERVED: EventSpec = EventSpec::new(
    "morino::runtime::wire",
    Level::Trace,
    "runtime.event.observed",
    "Runtime observation routed",
    &[
        FieldSpec::new(
            "stage",
            FieldKind::Label(&[
                "decoded",
                "created",
                "supervisor",
                "service",
                "worker",
                "resource",
                "response",
            ]),
        ),
        FieldSpec::new(
            "disposition",
            FieldKind::Label(&["received", "rejected", "applied"]),
        ),
        FieldSpec::new(
            "reason",
            FieldKind::Label(&[
                "runtime_crashed",
                "missing_id",
                "queue_correlation",
                "native_correlation",
                "discovery_correlation",
                "unowned_request",
                "stale_settings_context",
            ]),
        ),
        FieldSpec::new("command", FieldKind::Label(COMMAND_KINDS)),
        FieldSpec::new("before", FieldKind::Label(STATES)),
        FieldSpec::new("after", FieldKind::Label(STATES)),
    ],
);
const COMMAND_KINDS: &[&str] = &[
    "prompt",
    "steer",
    "follow_up",
    "abort",
    "clear_queue",
    "get_state",
    "get_messages",
    "get_entries",
    "set_model",
    "set_thinking_level",
    "get_available_models",
    "get_available_thinking_levels",
    "get_commands",
    "bash",
    "compact",
    "extension_ui_response",
    "unknown",
];
fn response_command_kind(value: &str) -> &'static str {
    COMMAND_KINDS
        .iter()
        .copied()
        .find(|kind| *kind == value)
        .unwrap_or("unknown")
}
