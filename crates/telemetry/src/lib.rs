//! Backend-owned evidence. No raw result/error formatting crosses this seam.
const STATES: &[&str] = &[
    "dormant",
    "starting",
    "idle",
    "running",
    "retrying",
    "compacting",
    "waiting_for_input",
    "stopping",
    "crashed",
    "unknown",
];
use octarium_api::{BackendError, ErrorCode, RequestId, ServiceId, WorkspaceKey};
use octarium_logging::{EventSpec, FieldKind, FieldSpec, IdentityKind, Level, LogContext, Logger};
pub fn service_context(
    logger: &Logger,
    service: &ServiceId,
    workspace: Option<&WorkspaceKey>,
    session: Option<&str>,
) -> LogContext {
    let service_ref = logger
        .reference(
            IdentityKind::Service,
            None,
            &format!(
                "{}:{}:{}",
                service.backend.as_str().len(),
                service.backend.as_str(),
                service.epoch
            ),
        )
        .expect("bounded service");
    let mut context = LogContext::new().with_reference(IdentityKind::Service, service_ref.clone());
    let mut parent = service_ref;
    if let Some(workspace) = workspace
        && let Some(reference) = logger.reference(
            IdentityKind::Workspace,
            Some(&parent),
            &workspace.workspace.to_string(),
        )
    {
        parent = reference.clone();
        context = context.with_reference(IdentityKind::Workspace, reference);
    }
    if let Some(session) = session
        && let Some(reference) = logger.reference(IdentityKind::Session, Some(&parent), session)
    {
        context = context.with_reference(IdentityKind::Session, reference);
    }
    context
}
pub fn request_context(logger: &Logger, request: &RequestId) -> LogContext {
    let service = logger
        .reference(
            IdentityKind::Service,
            None,
            &format!(
                "{}:{}:{}",
                request.service.backend.as_str().len(),
                request.service.backend.as_str(),
                request.service.epoch
            ),
        )
        .expect("bounded service");
    let request_ref = logger
        .reference(
            IdentityKind::Request,
            Some(&service),
            &request.sequence.to_string(),
        )
        .expect("bounded request");
    service_context(logger, &request.service, None, None)
        .with_reference(IdentityKind::Request, request_ref.clone())
        .with_reference(IdentityKind::Operation, request_ref)
}
pub fn start_context(
    logger: &Logger,
    service: &ServiceId,
    workspace: &WorkspaceKey,
    session: &str,
    attempt: u64,
) -> LogContext {
    let context = service_context(logger, service, Some(workspace), Some(session));
    if let Some(operation) = logger.reference(
        IdentityKind::Operation,
        context.session_ref(),
        &attempt.to_string(),
    ) {
        context.with_reference(IdentityKind::Operation, operation)
    } else {
        context
    }
}
pub fn delivered_context(
    logger: &Logger,
    receipt: &octarium_api::commands::DeliveryReceipt,
) -> LogContext {
    let service = logger
        .reference(
            IdentityKind::Service,
            None,
            &format!(
                "{}:{}:{}",
                receipt.request.service.backend.as_str().len(),
                receipt.request.service.backend.as_str(),
                receipt.request.service.epoch
            ),
        )
        .expect("bounded service");
    let request = logger
        .reference(
            IdentityKind::Request,
            Some(&service),
            &receipt.request.sequence.to_string(),
        )
        .expect("bounded request");
    service_context(
        logger,
        &receipt.lease.service,
        Some(&receipt.lease.session.workspace),
        Some(&receipt.lease.session.session.0),
    )
    .with_generation(receipt.lease.generation)
    .with_reference(IdentityKind::Request, request.clone())
    .with_reference(IdentityKind::Operation, request)
}
pub fn attached_context(
    logger: &Logger,
    request: &RequestId,
    lease: &octarium_api::identity::RuntimeLease,
) -> LogContext {
    let service = logger
        .reference(
            IdentityKind::Service,
            None,
            &format!(
                "{}:{}:{}",
                request.service.backend.as_str().len(),
                request.service.backend.as_str(),
                request.service.epoch
            ),
        )
        .expect("bounded service");
    let request_ref = logger
        .reference(
            IdentityKind::Request,
            Some(&service),
            &request.sequence.to_string(),
        )
        .expect("bounded request");
    service_context(
        logger,
        &lease.service,
        Some(&lease.session.workspace),
        Some(&lease.session.session.0),
    )
    .with_generation(lease.generation)
    .with_reference(IdentityKind::Request, request_ref.clone())
    .with_reference(IdentityKind::Operation, request_ref)
}
pub const OPERATIONS: &[&str] = &[
    "open_session",
    "create_session",
    "runtime_attachment",
    "prompt",
    "rename",
    "mark_read",
    "settings",
    "compact",
    "clear_queue",
    "queue_item",
    "stop_work",
    "inspect",
    "refresh_observation",
    "steer",
    "cancel_inspection",
    "release_session",
    "prepare_close",
    "cancel_close",
    "commit_close",
    "extension_reply",
    "permission_reply",
    "archive",
    "restore",
    "save_file",
    "register_project",
    "update_project",
    "remove_project",
    "register_workspace",
    "update_workspace",
    "rename_workspace",
    "remove_workspace",
    "prepare_workspace",
    "approve_workspace",
    "cancel_workspace",
    "commit_workspace",
    "flush",
    "claim_recovery",
    "acknowledge_recovery",
    "discover_commands",
    "unknown",
];
pub fn operation(command: &octarium_api::Command) -> &'static str {
    use octarium_api::Command::*;
    match command {
        OpenSession { .. } | OpenSessionAt { .. } | OpenSessionInitialized { .. } => "open_session",
        CreateSession { .. }
        | CreateSessionInitialized { .. }
        | CreateSessionWithProjectAgent { .. } => "create_session",
        EnsureSessionRuntime { .. } => "runtime_attachment",
        DiscoverSessionCommands { .. } => "discover_commands",
        Prompt { .. } | PromptWithImages { .. } => "prompt",
        RenameSession { .. } | SetSessionTitle { .. } => "rename",
        MarkRead { .. } => "mark_read",
        Settings { .. } | SetProjectAgent { .. } => "settings",
        CompactSession { .. } => "compact",
        ClearQueue { .. } => "clear_queue",
        ChangeQueueItem { .. } => "queue_item",
        StopWork { .. } => "stop_work",
        InspectSubagentObservation { .. } => "inspect",
        RefreshSubagentObservation { .. } => "refresh_observation",
        SteerSubagentObservation { .. } => "steer",
        CancelSubagentInspection { .. } => "cancel_inspection",
        ReleaseSession { .. } => "release_session",
        PrepareSessionClose { .. }
        | PrepareSessionCloseAt { .. }
        | PrepareSessionCloseAtBy { .. } => "prepare_close",
        CancelSessionClose { .. } => "cancel_close",
        CommitSessionClose { .. } => "commit_close",
        RespondToExtension { .. } => "extension_reply",
        DecidePermission { .. } => "permission_reply",
        ArchiveSession { .. } => "archive",
        RestoreSession { .. } => "restore",
        SaveFile { .. } => "save_file",
        RegisterProject { .. } => "register_project",
        UpdateProject { .. } => "update_project",
        RenameProject { .. } => "rename_project",
        RemoveProject { .. } => "remove_project",
        RegisterWorkspace { .. } => "register_workspace",
        UpdateWorkspace { .. } => "update_workspace",
        RenameWorkspace { .. } => "rename_workspace",
        RemoveWorkspace { .. } => "remove_workspace",
        PrepareWorkspaceRelease { .. } | PrepareWorkspaceReleaseBy { .. } => "prepare_workspace",
        ApproveWorkspaceRelease { .. } => "approve_workspace",
        CancelWorkspaceRelease { .. } => "cancel_workspace",
        CommitWorkspaceRelease { .. } => "commit_workspace",
        FlushPersistence => "flush",
        ClaimQueueRecovery { .. } => "claim_recovery",
        AcknowledgeQueueRecovery { .. } => "acknowledge_recovery",
    }
}
/// Outer success can carry a typed failed phase; it is not confirmed total effect.
pub fn command_failure(
    result: &Result<octarium_api::CommandResult, BackendError>,
) -> Option<&BackendError> {
    match result {
        Err(error) => Some(error),
        Ok(octarium_api::CommandResult::QueueControlled(receipt)) => {
            receipt.clear.as_ref().err().or_else(|| {
                receipt
                    .abort
                    .as_ref()
                    .and_then(|result| result.as_ref().err())
            })
        }
        Ok(octarium_api::CommandResult::QueueItemChanged(receipt)) => receipt.error.as_ref(),
        Ok(octarium_api::CommandResult::StopAfterQueueReconciliation { abort, error, .. }) => error
            .as_ref()
            .or_else(|| abort.as_ref().and_then(|result| result.as_ref().err())),
        _ => None,
    }
}
pub fn result_kind(result: &Result<octarium_api::CommandResult, BackendError>) -> &'static str {
    use octarium_api::CommandResult::*;
    match result {
        Err(_) => "failed",
        Ok(value) => match value {
            StopAfterQueueReconciliation { .. } => "reconciled",
            QueueRecoveryClaimed { .. } => "claimed",
            QueueRecoveryAcknowledged { .. } => "acknowledged",
            Applied { .. } => "applied",
            ProjectRenamed { .. } | WorkspaceRenamed { .. } => "renamed",
            SessionOpened(_) => "opened",
            SessionCreated(_) => "created",
            RuntimeAttached { .. } => "attached",
            SessionCommandsDiscovered { .. } => "discovered",
            Delivered(_) => "delivered",
            QueueControlled(_) => "queue_controlled",
            QueueItemChanged(_) => "queue_item_changed",
            ObservationInspectionDispatched { .. } | ChildSteeringDispatched { .. } => "dispatched",
            Released { .. } => "released",
            FileSaved { .. } => "saved",
            ProjectRegistered(_) | WorkspaceRegistered(_) => "registered",
            Prepared(_) | SessionClosePrepared { .. } => "prepared",
            PersistenceFlushed { .. } => "flushed",
        },
    }
}
pub fn reason(error: &BackendError) -> &'static str {
    match error.code {
        ErrorCode::Cancelled => "cancelled",
        ErrorCode::StaleGeneration | ErrorCode::StaleRevision => "superseded",
        ErrorCode::DeadlineExceeded => "deadline_exceeded",
        ErrorCode::WorkerFailed => "worker_failed",
        ErrorCode::Rejected => "rejected",
        ErrorCode::NotOpen | ErrorCode::Closed => "closed",
        ErrorCode::Busy => "busy",
        _ => "unknown",
    }
}
pub fn state(state: &octarium_domain::RuntimeState) -> &'static str {
    use octarium_domain::RuntimeState::*;
    match state {
        Dormant => "dormant",
        Starting => "starting",
        Idle => "idle",
        Running => "running",
        Retrying => "retrying",
        Compacting => "compacting",
        WaitingForInput => "waiting_for_input",
        Stopping => "stopping",
        Crashed { .. } => "crashed",
    }
}
const RESULT_FIELDS: &[FieldSpec] = &[
    FieldSpec::new("operation", FieldKind::Label(OPERATIONS)),
    FieldSpec::new(
        "result",
        FieldKind::Label(&[
            "failed",
            "reconciled",
            "acknowledged",
            "applied",
            "renamed",
            "opened",
            "created",
            "attached",
            "delivered",
            "queue_controlled",
            "queue_item_changed",
            "dispatched",
            "released",
            "saved",
            "registered",
            "prepared",
            "flushed",
        ]),
    ),
    FieldSpec::new(
        "outcome",
        FieldKind::Label(&["stopped", "forced", "not_running", "unknown"]),
    ),
    FieldSpec::new(
        "phase",
        FieldKind::Label(&[
            "execute",
            "admission",
            "adoption",
            "attachment",
            "queue",
            "release",
            "compaction",
            "transport_admission",
            "unknown",
        ]),
    ),
    FieldSpec::new(
        "reason",
        FieldKind::Label(&[
            "none",
            "cancelled",
            "superseded",
            "deadline_exceeded",
            "worker_failed",
            "rejected",
            "closed",
            "busy",
            "unknown",
        ]),
    ),
    FieldSpec::new(
        "effect",
        FieldKind::Label(&["none", "confirmed", "uncertain"]),
    ),
    FieldSpec::new("duration_ms", FieldKind::Unsigned),
    FieldSpec::new(
        "kind",
        FieldKind::Label(&[
            "command",
            "queue",
            "release",
            "compaction",
            "runtime_attachment",
        ]),
    ),
];
pub static PROMPT_DELIVERED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.prompt.delivered",
    "Prompt admitted to downstream transport",
    RESULT_FIELDS,
);
pub static PROMPT_FAILED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Error,
    "runtime.prompt.delivery_failed",
    "Prompt delivery failed",
    RESULT_FIELDS,
);
pub static PROMPT_CANCELLED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.prompt.delivery_cancelled",
    "Prompt delivery cancelled",
    RESULT_FIELDS,
);
pub static PROMPT_SUPERSEDED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.prompt.superseded",
    "Prompt delivery superseded",
    RESULT_FIELDS,
);
pub static OP_COMPLETED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.operation.completed",
    "Original command completed",
    RESULT_FIELDS,
);
pub static RESTORE_OPENED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.session.restored",
    "Restored session opened",
    RESULT_FIELDS,
);
pub static OP_FAILED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Error,
    "runtime.operation.failed",
    "Original command failed",
    RESULT_FIELDS,
);
pub static DISPOSITION: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.request.disposition",
    "Original request disposition observed",
    RESULT_FIELDS,
);
pub static CANCEL_REQUESTED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.cancel.requested",
    "Runtime cancellation intent admitted",
    &[FieldSpec::new(
        "origin",
        FieldKind::Label(&["explicit", "queue_after_clear"]),
    )],
);
const STATE_FIELDS: &[FieldSpec] = &[
    FieldSpec::new("attempt", FieldKind::Unsigned),
    FieldSpec::new("max_attempts", FieldKind::Unsigned),
    FieldSpec::new("delay_ms", FieldKind::Unsigned),
    FieldSpec::new("aborted", FieldKind::Boolean),
    FieldSpec::new("will_retry", FieldKind::Boolean),
    FieldSpec::new("error_present", FieldKind::Boolean),
    FieldSpec::new("before", FieldKind::Label(STATES)),
    FieldSpec::new("after", FieldKind::Label(STATES)),
];
pub static STATE_CHANGED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.state.changed",
    "Canonical runtime state changed",
    STATE_FIELDS,
);
pub static PARENT_SETTLED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.parent.settled",
    "Parent activity settlement observed",
    STATE_FIELDS,
);
pub static RETRY_SCHEDULED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Warn,
    "runtime.retry.scheduled",
    "Runtime retry scheduled",
    STATE_FIELDS,
);
pub static RETRY_RECOVERED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.retry.recovered",
    "Runtime retry recovered",
    STATE_FIELDS,
);
pub static COMPACTION_STARTED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.compaction.started",
    "Runtime compaction started",
    STATE_FIELDS,
);
pub static COMPACTION_FINISHED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.compaction.finished",
    "Runtime compaction finished",
    STATE_FIELDS,
);
pub static WORK_INTERRUPTED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.work.interrupted",
    "Parent activity interrupted with unknown cause",
    &[
        FieldSpec::new("before", FieldKind::Label(STATES)),
        FieldSpec::new("after", FieldKind::Label(STATES)),
        FieldSpec::new("cause", FieldKind::Label(&["unknown"])),
    ],
);
const START_FIELDS: &[FieldSpec] = &[
    FieldSpec::new("attempt", FieldKind::Unsigned),
    FieldSpec::new("model_selection_present", FieldKind::Boolean),
    FieldSpec::new("thinking_selection_present", FieldKind::Boolean),
    FieldSpec::new("saved_session_present", FieldKind::Boolean),
    FieldSpec::new(
        "phase",
        FieldKind::Label(&[
            "resolve",
            "bridge",
            "spawn",
            "pipe_setup",
            "adoption",
            "unknown",
        ]),
    ),
    FieldSpec::new(
        "reason",
        FieldKind::Label(&[
            "none",
            "unknown",
            "superseded",
            "stopping",
            "capacity",
            "io",
            "worker_failed",
            "deadline_exceeded",
        ]),
    ),
    FieldSpec::new("duration_ms", FieldKind::Unsigned),
];
pub static START_REQUESTED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.start.requested",
    "Runtime start operation registered",
    START_FIELDS,
);
pub static START_COMPLETED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.start.completed",
    "Runtime start adopted by service",
    START_FIELDS,
);
pub static START_FAILED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Error,
    "runtime.start.failed",
    "Runtime start operation failed",
    START_FIELDS,
);
pub static STOP_COMPLETED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.stop.completed",
    "Exact generation stop completed",
    RESULT_FIELDS,
);
pub static STOP_FAILED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Error,
    "runtime.stop.failed",
    "Exact generation stop failed",
    RESULT_FIELDS,
);
pub static ACTIVATION_COMPLETED: EventSpec = EventSpec::new(
    "octarium::workspace",
    Level::Info,
    "persistence.activation.completed",
    "Persistence activation completed",
    &[
        FieldSpec::new(
            "mode",
            FieldKind::Label(&["adopted", "migrated", "already_active"]),
        ),
        FieldSpec::new(
            "reason",
            FieldKind::Label(&[
                "none",
                "unknown",
                "not_activated",
                "backend",
                "workspace",
                "invalid_generation",
                "already_active",
                "read_failed",
                "encoding",
                "validation",
                "draft",
                "io",
            ]),
        ),
    ],
);
pub static ACTIVATION_FAILED: EventSpec = EventSpec::new(
    "octarium::workspace",
    Level::Error,
    "persistence.activation.failed",
    "Persistence activation failed",
    &[
        FieldSpec::new(
            "mode",
            FieldKind::Label(&["adopted", "migrated", "already_active"]),
        ),
        FieldSpec::new(
            "reason",
            FieldKind::Label(&[
                "none",
                "unknown",
                "not_activated",
                "backend",
                "workspace",
                "invalid_generation",
                "already_active",
                "read_failed",
                "encoding",
                "validation",
                "draft",
                "io",
            ]),
        ),
    ],
);
pub static SESSION_OWNER_SNAPSHOT: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "diagnostic.runtime_owner.snapshot",
    "Runtime owner at next pump before routing",
    &[
        FieldSpec::new("session_count", FieldKind::Unsigned),
        FieldSpec::new("pending_start_count", FieldKind::Unsigned),
        FieldSpec::new("pending_stop_count", FieldKind::Unsigned),
        FieldSpec::new("pending_command_count", FieldKind::Unsigned),
        FieldSpec::new(
            "capture_boundary",
            FieldKind::Label(&["next_owner_pump_before_routing"]),
        ),
    ],
);
pub static SESSION_QUEUE_SNAPSHOT: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "diagnostic.runtime_queue.snapshot",
    "Current runtime queue custody",
    &[
        FieldSpec::new("session_ref", FieldKind::Reference),
        FieldSpec::new("generation", FieldKind::Unsigned),
        FieldSpec::new("pending_command_count", FieldKind::Unsigned),
        FieldSpec::new(
            "queue_phase",
            FieldKind::Label(&["controlling", "unsent", "idle"]),
        ),
    ],
);
pub static HISTORY_PAGE_READ: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "history.page.read",
    "Bounded native history read completed",
    &[
        FieldSpec::new(
            "stage",
            FieldKind::Label(&[
                "admit",
                "open",
                "read",
                "anchor_fallback",
                "complete",
                "publish",
            ]),
        ),
        FieldSpec::new(
            "cause",
            FieldKind::Label(&[
                "none",
                "unsupported",
                "source_changed",
                "scan_limit",
                "oversized",
                "invalid",
                "catalog",
                "scope_changed",
                "registry_busy",
                "view_changed",
                "backpressure",
                "busy",
                "closed",
                "anchor_not_found",
                "view_expired",
                "view_missing",
                "cursor_missing",
                "invalid_cursor",
                "worker",
            ]),
        ),
        FieldSpec::new("backend_sequence", FieldKind::Unsigned),
        FieldSpec::new("older", FieldKind::Boolean),
        FieldSpec::new("anchored", FieldKind::Boolean),
        FieldSpec::new("has_older", FieldKind::Boolean),
        FieldSpec::new("entries", FieldKind::Unsigned),
        FieldSpec::new("source_bytes", FieldKind::Unsigned),
        FieldSpec::new("scanned_bytes", FieldKind::Unsigned),
    ],
);
pub fn agent_key_label(key: &str) -> &'static str {
    match key {
        "pi" => "pi",
        "codex" => "codex",
        "claude" => "claude",
        "antigravity" | "antigravity-acp" | "antigravity_acp" | "agy" => "antigravity_acp",
        other if other.contains("acp") => "acp",
        _ => "other",
    }
}
const LIFECYCLE_EVENT_FIELDS: &[FieldSpec] = &[
    FieldSpec::new(
        "agent_key",
        FieldKind::Label(&["pi", "codex", "claude", "antigravity_acp", "acp", "other"]),
    ),
    FieldSpec::new("runtime_owner_ref", FieldKind::Reference),
    FieldSpec::new("expected_generation", FieldKind::Unsigned),
    FieldSpec::new("observed_generation", FieldKind::Unsigned),
    FieldSpec::new(
        "runtime_status",
        FieldKind::Label(&[
            "dormant",
            "connecting",
            "ready",
            "draining",
            "disconnected",
            "recovering",
            "failed",
            "running",
            "stopping",
            "not_running",
            "unknown",
        ]),
    ),
    FieldSpec::new("operation", FieldKind::Label(OPERATIONS)),
    FieldSpec::new("recovery_attempt", FieldKind::Unsigned),
    FieldSpec::new(
        "reason",
        FieldKind::Label(&[
            "none",
            "explicit_stop",
            "session_closed",
            "idle_retirement",
            "workspace_release",
            "daemon_shutdown",
            "process_exited",
            "transport_closed",
            "protocol_failure",
            "backpressure_exceeded",
            "startup_failed",
            "startup_timeout",
            "auth_required",
            "permission_lost",
            "worker_failed",
            "unknown_outcome",
            "ownership_replaced",
            "ownership_reconciled",
            "exit_before_route",
            "unknown",
        ]),
    ),
    FieldSpec::new(
        "result",
        FieldKind::Label(&[
            "started",
            "ready",
            "lost",
            "observed",
            "projected",
            "reconciled",
            "replaced",
            "completed",
            "timeout",
            "failed",
            "exceeded",
            "unknown_outcome",
            "rejected",
            "skipped",
        ]),
    ),
    FieldSpec::new("duration_ms", FieldKind::Unsigned),
    FieldSpec::new("queued_events", FieldKind::Unsigned),
    FieldSpec::new("queued_bytes", FieldKind::Unsigned),
];
pub static RUNTIME_CONNECTION_STARTED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.connection.started",
    "Runtime connection startup initiated",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_CONNECTION_READY: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.connection.ready",
    "Runtime connection attached and ready",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_CONNECTION_LOST: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Warn,
    "runtime.connection.lost",
    "Runtime connection lost or terminated",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_EXIT_OBSERVED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.exit.observed",
    "Runtime adapter exit observed in service intake",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_EXIT_PROJECTED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.exit.projected",
    "Runtime exit projected to session ownership",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_DRAIN_STARTED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.drain.started",
    "Runtime exit drain reconciliation started",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_DRAIN_COMPLETED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.drain.completed",
    "Runtime exit drain completed",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_DRAIN_TIMEOUT: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Warn,
    "runtime.drain.timeout",
    "Runtime exit drain timed out",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_OWNERSHIP_RECONCILED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.ownership.reconciled",
    "Retained runtime ownership reconciled with adapter state",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_OWNERSHIP_REPLACED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Warn,
    "runtime.ownership.replaced",
    "Retained runtime generation replaced by another generation",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_RECOVERY_STARTED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.recovery.started",
    "Bounded session runtime recovery started",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_RECOVERY_COMPLETED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.recovery.completed",
    "Session runtime recovery completed",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_RECOVERY_FAILED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Error,
    "runtime.recovery.failed",
    "Session runtime recovery failed",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_BACKPRESSURE_EXCEEDED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Warn,
    "runtime.backpressure.exceeded",
    "Runtime adapter closed after exceeding event backpressure budget",
    LIFECYCLE_EVENT_FIELDS,
);
pub static RUNTIME_OPERATION_UNKNOWN_OUTCOME: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Warn,
    "runtime.operation.unknown_outcome",
    "Session operation ended with unconfirmed side-effect outcome",
    LIFECYCLE_EVENT_FIELDS,
);
pub static INVENTORY: &[&EventSpec] = &[
    &HISTORY_PAGE_READ,
    &SESSION_OWNER_SNAPSHOT,
    &SESSION_QUEUE_SNAPSHOT,
    &ACTIVATION_COMPLETED,
    &ACTIVATION_FAILED,
    &PROMPT_DELIVERED,
    &PROMPT_FAILED,
    &PROMPT_CANCELLED,
    &PROMPT_SUPERSEDED,
    &OP_COMPLETED,
    &RESTORE_OPENED,
    &OP_FAILED,
    &DISPOSITION,
    &CANCEL_REQUESTED,
    &STATE_CHANGED,
    &PARENT_SETTLED,
    &RETRY_SCHEDULED,
    &RETRY_RECOVERED,
    &COMPACTION_STARTED,
    &COMPACTION_FINISHED,
    &WORK_INTERRUPTED,
    &START_REQUESTED,
    &START_COMPLETED,
    &START_FAILED,
    &STOP_COMPLETED,
    &STOP_FAILED,
    &RUNTIME_CONNECTION_STARTED,
    &RUNTIME_CONNECTION_READY,
    &RUNTIME_CONNECTION_LOST,
    &RUNTIME_EXIT_OBSERVED,
    &RUNTIME_EXIT_PROJECTED,
    &RUNTIME_DRAIN_STARTED,
    &RUNTIME_DRAIN_COMPLETED,
    &RUNTIME_DRAIN_TIMEOUT,
    &RUNTIME_OWNERSHIP_RECONCILED,
    &RUNTIME_OWNERSHIP_REPLACED,
    &RUNTIME_RECOVERY_STARTED,
    &RUNTIME_RECOVERY_COMPLETED,
    &RUNTIME_RECOVERY_FAILED,
    &RUNTIME_BACKPRESSURE_EXCEEDED,
    &RUNTIME_OPERATION_UNKNOWN_OUTCOME,
];
#[cfg(test)]
mod inventory_tests {
    #[test]
    fn inventory_valid() {
        octarium_logging::validate_inventory(super::INVENTORY).unwrap();
    }
}
#[cfg(test)]
mod tests;
