//! Whole-protocol Assume-Guarantee trace oracle and contract verifiers.
use std::collections::{HashMap, HashSet};

use morino_domain::{
    SessionId,
    session::{
        event::SessionEvent, history::SessionEntry, permission::PermissionDecision,
        settings::SessionOptionChange, subagents::SubagentEvent,
    },
};

use super::{engine::InvariantViolation, subagents::SubagentTraceOracle};
use crate::{
    AgentCapabilities, AgentCommandError, AgentEnvelope, AgentEvent, AgentProfile,
    AgentRuntimeHost, AgentStartResult, Capability, Generation, HistoryCursorScope,
    HistoryPageError, HistoryPageLimits, HistoryPageSource, ModelIdentity, PromptDelivery, Receipt,
    SessionIntent, SubagentAction, SubagentCapabilities, ThinkingLevel,
};

/// Whole-protocol trace oracle checking lifecycle, capability, permission,
/// tool pairing, and nested subagent invariants across an adapter session.
pub struct ProtocolTraceOracle {
    static_caps: AgentCapabilities,
    generations: HashMap<SessionId, Generation>,
    retired_generations: HashSet<(SessionId, Generation)>,
    pending_permissions: HashMap<(SessionId, Generation), HashSet<String>>,
    active_tools: HashMap<(SessionId, Generation), HashSet<String>>,
    subagent_oracles: HashMap<SessionId, SubagentTraceOracle>,
    step: usize,
}

impl ProtocolTraceOracle {
    /// Creates an oracle bound to an adapter profile's declared static capabilities.
    pub fn new(static_caps: AgentCapabilities) -> Self {
        Self {
            static_caps,
            generations: HashMap::new(),
            retired_generations: HashSet::new(),
            pending_permissions: HashMap::new(),
            active_tools: HashMap::new(),
            subagent_oracles: HashMap::new(),
            step: 0,
        }
    }

    /// Returns the nested subagent oracle for `session`, initializing it lazily.
    pub fn subagent_oracle_mut(&mut self, session: &SessionId) -> &mut SubagentTraceOracle {
        let caps = self.static_caps;
        self.subagent_oracles
            .entry(session.clone())
            .or_insert_with(|| SubagentTraceOracle::new(caps))
    }

    fn violation(&self, invariant: &'static str, detail: impl Into<String>) -> InvariantViolation {
        InvariantViolation {
            step: self.step,
            invariant,
            detail: detail.into(),
        }
    }

    /// Records a successful session start and validates generation monotonicity
    /// and recovery-capability honesty.
    pub fn record_start(
        &mut self,
        session: &SessionId,
        result: &AgentStartResult,
    ) -> Result<(), InvariantViolation> {
        self.step += 1;
        if let Some(&previous) = self.generations.get(session)
            && result.generation <= previous
        {
            return Err(self.violation(
                "generation_monotonicity",
                format!(
                    "session {session:?} started generation {:?} <= previous {previous:?}",
                    result.generation
                ),
            ));
        }
        if !self.static_caps.supports(Capability::SavedHistory)
            && result
                .negotiated_recovery
                .is_some_and(|support| support.exact_native_load || support.history_replay)
        {
            return Err(self.violation(
                "recovery_capability_soundness",
                format!(
                    "session {session:?} negotiated recovery {:?} without SavedHistory capability",
                    result.negotiated_recovery
                ),
            ));
        }
        self.generations.insert(session.clone(), result.generation);
        let key = (session.clone(), result.generation);
        self.pending_permissions.entry(key.clone()).or_default();
        self.active_tools.entry(key).or_default();
        Ok(())
    }

    /// Records the synchronous admission result of a session intent.
    pub fn record_intent(
        &mut self,
        intent: &SessionIntent,
        outcome: Result<&Receipt, &AgentCommandError>,
    ) -> Result<(), InvariantViolation> {
        self.step += 1;
        if intent.validate_command_target(self.static_caps).is_err() && outcome.is_ok() {
            return Err(self.violation(
                "command_target_soundness",
                format!(
                    "intent {intent:?} succeeded despite invalid or unsupported command target"
                ),
            ));
        }
        if let Some(required) = intent.required_capability()
            && !self.static_caps.supports(required)
        {
            return match outcome {
                Err(AgentCommandError::Unsupported { capability }) if *capability == required => {
                    Ok(())
                }
                Ok(_) => Err(self.violation(
                    "intent_capability_soundness",
                    format!("intent {intent:?} succeeded without required capability {required:?}"),
                )),
                Err(error) => Err(self.violation(
                    "intent_capability_soundness",
                    format!(
                        "intent {intent:?} missing {required:?} returned {error:?} instead of Unsupported({required:?})"
                    ),
                )),
            };
        }
        Ok(())
    }

    /// Validates dynamically discovered subagent capabilities for `session`.
    pub fn record_discovered_subagents(
        &mut self,
        session: &SessionId,
        caps: SubagentCapabilities,
    ) -> Result<(), InvariantViolation> {
        self.step += 1;
        self.subagent_oracle_mut(session).record_discovered(caps)
    }

    /// Validates an active subagent action outcome for `session`.
    pub fn record_subagent_action(
        &mut self,
        session: &SessionId,
        action: &SubagentAction,
        outcome: Result<(), &AgentCommandError>,
    ) -> Result<(), InvariantViolation> {
        self.step += 1;
        self.subagent_oracle_mut(session)
            .record_action_attempt(action, outcome)
    }

    /// Validates one emitted [`AgentEnvelope`] against lifecycle, permission,
    /// tool, and subagent invariants.
    pub fn record_envelope(&mut self, envelope: &AgentEnvelope) -> Result<(), InvariantViolation> {
        self.step += 1;
        let key = (envelope.session_id.clone(), envelope.generation);
        if self.retired_generations.contains(&key) {
            return Err(self.violation(
                "post_exit_event",
                format!(
                    "event {:?} emitted after Exited for session {:?} generation {:?}",
                    envelope.kind, envelope.session_id, envelope.generation
                ),
            ));
        }
        let started = self.generations.contains_key(&envelope.session_id);
        if let Some(&active) = self.generations.get(&envelope.session_id) {
            if envelope.generation > active {
                return Err(self.violation(
                    "unstarted_generation",
                    format!(
                        "event for generation {:?} preceded record_start beyond active {active:?}",
                        envelope.generation
                    ),
                ));
            }
        } else {
            self.generations
                .insert(envelope.session_id.clone(), envelope.generation);
        }

        match &envelope.kind {
            AgentEvent::PermissionRequested(request) => {
                if request.id.is_empty() {
                    return Err(
                        self.violation("permission_id", "permission request id must be non-empty")
                    );
                }
                if !self.static_caps.supports(Capability::Approvals) {
                    return Err(self.violation(
                        "approval_capability_soundness",
                        "PermissionRequested emitted without Approvals capability",
                    ));
                }
                let pending = self.pending_permissions.entry(key).or_default();
                if !pending.insert(request.id.clone()) {
                    return Err(self.violation(
                        "duplicate_pending_permission",
                        format!("duplicate pending permission id {:?}", request.id),
                    ));
                }
            }
            AgentEvent::PermissionSettled { request, .. } => {
                let pending = self.pending_permissions.entry(key).or_default();
                if !pending.remove(request) && started {
                    return Err(self.violation(
                        "unknown_or_duplicate_permission_settlement",
                        format!("settled unknown or already-settled permission {request:?}"),
                    ));
                }
            }
            AgentEvent::Session(SessionEvent::ToolStart { tool_call_id, .. }) => {
                if !self.static_caps.supports(Capability::ToolEvents) {
                    return Err(self.violation(
                        "tool_capability_soundness",
                        "ToolStart emitted without ToolEvents capability",
                    ));
                }
                let active = self.active_tools.entry(key).or_default();
                if !active.insert(tool_call_id.clone()) {
                    return Err(self.violation(
                        "duplicate_live_tool_call",
                        format!("duplicate concurrent live tool_call_id {tool_call_id:?}"),
                    ));
                }
            }
            AgentEvent::Session(SessionEvent::ToolEnd { tool_call_id, .. }) => {
                if let Some(active) = self.active_tools.get_mut(&key) {
                    active.remove(tool_call_id);
                }
            }
            AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                observation,
            ))) => {
                if !self.static_caps.supports(Capability::SubagentEvents) {
                    return Err(self.violation(
                        "subagent_events_capability_soundness",
                        "subagent observation emitted without SubagentEvents capability",
                    ));
                }
                self.subagent_oracle_mut(&envelope.session_id)
                    .record_observation(observation)?;
            }
            AgentEvent::Exited { .. } => {
                self.retired_generations.insert(key.clone());
                if let Some(pending) = self.pending_permissions.get(&key)
                    && !pending.is_empty()
                {
                    return Err(self.violation(
                        "unsettled_permissions_on_exit",
                        format!(
                            "generation exited with unsettled pending permissions: {pending:?}"
                        ),
                    ));
                }
                if let Some(subagent) = self.subagent_oracles.get_mut(&envelope.session_id) {
                    subagent.record_process_exit()?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Exhaustively verifies cursor isolation, stability, entry bounds, and forward
/// progress for a bounded [`HistoryPageSource`], returning entries oldest-first.
pub fn verify_history_page_source(
    source: &mut dyn HistoryPageSource,
    limits: HistoryPageLimits,
    max_pages: usize,
) -> Result<Vec<SessionEntry>, InvariantViolation> {
    let mut step = 1usize;
    let foreign_cursor = HistoryCursorScope::new()
        .continuation(b"foreign")
        .map_err(|error| InvariantViolation {
            step,
            invariant: "history_foreign_cursor_isolation",
            detail: format!("failed to allocate foreign cursor: {error:?}"),
        })?;
    if !matches!(
        source.read(Some(&foreign_cursor), limits),
        Err(HistoryPageError::ForeignContinuation)
    ) {
        return Err(InvariantViolation {
            step,
            invariant: "history_foreign_cursor_isolation",
            detail: "foreign continuation was not rejected with ForeignContinuation".into(),
        });
    }

    let mut pages: Vec<Vec<SessionEntry>> = Vec::new();
    let mut cursor = None;
    for _ in 0..max_pages {
        step += 1;
        let first = source
            .read(cursor.as_ref(), limits)
            .map_err(|error| InvariantViolation {
                step,
                invariant: "history_page_read",
                detail: format!("unexpected history read error: {error:?}"),
            })?;
        let second = source
            .read(cursor.as_ref(), limits)
            .map_err(|error| InvariantViolation {
                step,
                invariant: "history_page_stability",
                detail: format!("repeated history read failed: {error:?}"),
            })?;
        let first_ids: Vec<Option<&str>> = first
            .entries
            .iter()
            .map(|entry| entry.meta.id.as_deref())
            .collect();
        let second_ids: Vec<Option<&str>> = second
            .entries
            .iter()
            .map(|entry| entry.meta.id.as_deref())
            .collect();
        if first_ids != second_ids || first.next_older.is_some() != second.next_older.is_some() {
            return Err(InvariantViolation {
                step,
                invariant: "history_page_stability",
                detail: format!(
                    "repeated read with same continuation diverged: {first_ids:?} vs {second_ids:?}"
                ),
            });
        }
        if first.entries.len() > limits.max_entries() {
            return Err(InvariantViolation {
                step,
                invariant: "history_page_entry_limit",
                detail: format!(
                    "page returned {} entries exceeding limit {}",
                    first.entries.len(),
                    limits.max_entries()
                ),
            });
        }
        if first.next_older.is_some() && first.entries.is_empty() && first.scanned_bytes == 0 {
            return Err(InvariantViolation {
                step,
                invariant: "history_page_progress",
                detail: "page returned next_older with zero entries and zero scanned bytes".into(),
            });
        }
        let next = first.next_older;
        pages.push(first.entries);
        match next {
            Some(token) => cursor = Some(token),
            None => break,
        }
    }

    pages.reverse();
    Ok(pages.into_iter().flatten().collect())
}

/// Probes every undeclared capability intent against `host` and confirms strict
/// capability soundness (`Unsupported` when running, or `NotRunning` when stopped).
pub fn verify_host_capability_soundness(
    profile: &dyn AgentProfile,
    host: &mut dyn AgentRuntimeHost,
    session: &SessionId,
) -> Result<(), InvariantViolation> {
    let caps = profile.capabilities();
    let running = host.status(session).is_running();
    let probes = [
        SessionIntent::Prompt {
            text: "probe".into(),
            images: Vec::new(),
            delivery: PromptDelivery::Steer,
        },
        SessionIntent::Prompt {
            text: "probe".into(),
            images: Vec::new(),
            delivery: PromptDelivery::FollowUp,
        },
        SessionIntent::ClearQueue,
        SessionIntent::ResumeQueue,
        SessionIntent::Compact { instructions: None },
        SessionIntent::RenameSession {
            name: Some("probe".into()),
        },
        SessionIntent::SetModel {
            model: ModelIdentity::new("probe", "probe"),
        },
        SessionIntent::SetThinking {
            level: ThinkingLevel::Low,
        },
        SessionIntent::SetOption(SessionOptionChange::new("probe", "value")),
        SessionIntent::RunBash {
            command: "true".into(),
        },
        SessionIntent::DecidePermission {
            request: "probe".into(),
            decision: PermissionDecision::Cancel,
        },
    ];

    for (index, intent) in probes.into_iter().enumerate() {
        let Some(required) = intent.required_capability() else {
            continue;
        };
        if caps.supports(required) {
            continue;
        }
        let step = index + 1;
        match host.send(session, intent) {
            Err(AgentCommandError::Unsupported { capability }) if capability == required => {}
            Err(AgentCommandError::NotRunning { .. }) if !running => {}
            Ok(_) => {
                return Err(InvariantViolation {
                    step,
                    invariant: "host_capability_soundness",
                    detail: format!("undeclared capability {required:?} accepted intent"),
                });
            }
            Err(error) => {
                return Err(InvariantViolation {
                    step,
                    invariant: "host_capability_soundness",
                    detail: format!(
                        "undeclared capability {required:?} returned {error:?} (running={running})"
                    ),
                });
            }
        }
    }
    Ok(())
}
