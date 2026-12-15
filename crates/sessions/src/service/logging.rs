//! Diagnostic snapshots and lifecycle log emission for the scheduling authority.

use super::{ExecutionFeedback, RuntimeAdapter, RuntimeService, StartAttemptFailure};

impl<A: RuntimeAdapter + 'static> RuntimeService<A> {
    pub(super) fn log_diagnostic_snapshot(&mut self) {
        let Some(logger) = &self.logger else {
            return;
        };
        let observation = logger.diagnostic_observation();
        let Some(status) = observation.active() else {
            return;
        };
        if observation.generation() == self.last_diagnostic_generation
            || !status
                .scopes()
                .contains(&octarium_logging::DiagnosticScope::Sessions)
        {
            return;
        }
        self.last_diagnostic_generation = observation.generation();
        if !logger.diagnostic_is_current(&observation) {
            return;
        }
        logger.emit(
            &crate::instrumentation::SESSION_OWNER_SNAPSHOT,
            &observation.with_context(crate::instrumentation::service_context(
                logger,
                &self.service,
                None,
                None,
            )),
            |f| {
                f.unsigned("session_count", self.sessions.len() as u64);
                f.unsigned(
                    "pending_start_count",
                    self.sessions
                        .values()
                        .filter(|s| s.host.start_token.is_some())
                        .count() as u64,
                );
                f.unsigned(
                    "pending_stop_count",
                    self.stops.values().filter(|s| s.result.is_none()).count() as u64,
                );
                f.unsigned(
                    "pending_command_count",
                    self.sessions
                        .values()
                        .map(|s| s.host.pending.len() as u64)
                        .sum(),
                );
                f.label("capture_boundary", "next_owner_pump_before_routing");
            },
        );
        for (id, owned) in &self.sessions {
            if !logger.diagnostic_is_current(&observation) {
                break;
            }
            logger.emit(
                &crate::instrumentation::SESSION_QUEUE_SNAPSHOT,
                &observation.with_context(crate::instrumentation::service_context(
                    logger,
                    &self.service,
                    None,
                    None,
                )),
                |f| {
                    if let Some(reference) =
                        logger.reference(octarium_logging::IdentityKind::Session, None, &id.0)
                    {
                        f.reference("session_ref", &reference);
                    }
                    if let Some(generation) = owned.generation {
                        f.unsigned("generation", generation);
                    }
                    f.unsigned("pending_command_count", owned.host.pending.len() as u64);
                    f.label(
                        "queue_phase",
                        if owned.host.queue_control_deadline.is_some() {
                            "controlling"
                        } else if owned.host.pending_prompt.is_some() {
                            "unsent"
                        } else {
                            "idle"
                        },
                    );
                },
            );
        }
    }

    pub(super) fn log_lifecycle(&mut self) {
        use crate::instrumentation as log;
        for (id, owned) in &mut self.sessions {
            if let Some(attempt) = &mut owned.start_attempt
                && !attempt.logged
                && let Some(result) = &attempt.terminal
            {
                attempt.logged = true;
                if let Some(logger) = &self.logger {
                    let spec = match result {
                        Ok(_) => &log::START_COMPLETED,
                        Err(StartAttemptFailure::Retired) => &log::DISPOSITION,
                        Err(_) => &log::START_FAILED,
                    };
                    let context = log::start_context(
                        logger,
                        &self.service,
                        &owned.workspace,
                        &id.0,
                        attempt.identity,
                    );
                    logger.emit(spec, &context, |f| {
                        if spec.name() == "runtime.request.disposition" {
                            f.label("phase", "adoption");
                            f.label("effect", "uncertain");
                        }
                        if spec.name() != "runtime.request.disposition" {
                            f.label(
                                "phase",
                                if result.is_ok() {
                                    "adoption"
                                } else {
                                    attempt.phase
                                },
                            );
                        }
                        f.label(
                            "reason",
                            if result.is_ok() {
                                "none"
                            } else if matches!(result, Err(StartAttemptFailure::Retired)) {
                                "superseded"
                            } else if matches!(
                                result,
                                Err(StartAttemptFailure::Refused(ExecutionFeedback::Stopping))
                            ) {
                                "stopping"
                            } else if matches!(
                                result,
                                Err(StartAttemptFailure::Refused(
                                    ExecutionFeedback::Disconnected
                                ))
                            ) {
                                "worker_failed"
                            } else {
                                attempt.reason
                            },
                        );
                        f.unsigned(
                            "duration_ms",
                            attempt.started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                        );
                    });
                }
            }
        }
        for ((id, generation), stop) in &mut self.stops {
            if !stop.logged
                && let Some(result) = &stop.result
            {
                stop.logged = true;
                if let Some(logger) = &self.logger {
                    logger.emit(
                        if result.is_ok() {
                            &log::STOP_COMPLETED
                        } else {
                            &log::STOP_FAILED
                        },
                        &log::service_context(logger, &self.service, None, Some(&id.0))
                            .with_generation(*generation),
                        |f| {
                            f.label("outcome", stop.outcome);
                            f.label(
                                "reason",
                                result.as_ref().err().map(log::reason).unwrap_or("none"),
                            );
                            f.unsigned(
                                "duration_ms",
                                stop.started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                            );
                        },
                    );
                }
            }
        }
    }

    pub(super) fn agent_key_label(&self, id: &crate::domain::SessionId) -> &'static str {
        self.session_profile(id)
            .map(|profile| crate::instrumentation::agent_key_label(profile.identity().key.as_str()))
            .unwrap_or("other")
    }

    pub(super) fn exit_reason_label(
        reason: Option<octarium_agent_protocol::ExitReason>,
    ) -> &'static str {
        use octarium_agent_protocol::ExitReason;
        match reason {
            None => "none",
            Some(ExitReason::ExplicitStop) => "explicit_stop",
            Some(ExitReason::SessionClosed) => "session_closed",
            Some(ExitReason::IdleRetirement) => "idle_retirement",
            Some(ExitReason::WorkspaceRelease) => "workspace_release",
            Some(ExitReason::DaemonShutdown) => "daemon_shutdown",
            Some(ExitReason::ProcessExited) => "process_exited",
            Some(ExitReason::TransportClosed) => "transport_closed",
            Some(ExitReason::ProtocolFailure) => "protocol_failure",
            Some(ExitReason::BackpressureExceeded) => "backpressure_exceeded",
            Some(ExitReason::StartupFailed) => "startup_failed",
            Some(ExitReason::StartupTimeout) => "startup_timeout",
            Some(ExitReason::AuthenticationRequired) => "auth_required",
            Some(ExitReason::PermissionLost) => "permission_lost",
            Some(ExitReason::WorkerFailed) => "worker_failed",
            Some(ExitReason::UnknownOutcome) => "unknown_outcome",
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_runtime_lifecycle(
        &self,
        spec: &'static octarium_logging::EventSpec,
        id: &crate::domain::SessionId,
        expected_generation: Option<u64>,
        observed_generation: Option<u64>,
        runtime_status: &'static str,
        reason: &'static str,
        result: &'static str,
        recovery_attempt: Option<u32>,
    ) {
        let Some(logger) = &self.logger else {
            return;
        };
        let agent_key = self.agent_key_label(id);
        let workspace = self.sessions.get(id).map(|owned| &owned.workspace);
        let mut context =
            crate::instrumentation::service_context(logger, &self.service, workspace, Some(&id.0));
        if let Some(gen_id) = observed_generation.or(expected_generation) {
            context = context.with_generation(gen_id);
        }
        let queued_events = self.queued_events() as u64;
        logger.emit(spec, &context, |f| {
            f.label("agent_key", agent_key);
            if let Some(expected) = expected_generation {
                f.unsigned("expected_generation", expected);
            }
            if let Some(observed) = observed_generation {
                f.unsigned("observed_generation", observed);
            }
            f.label("runtime_status", runtime_status);
            if let Some(attempt) = recovery_attempt {
                f.unsigned("recovery_attempt", u64::from(attempt));
            }
            f.label("reason", reason);
            f.label("result", result);
            f.unsigned("queued_events", queued_events);
        });
    }
}
