//! Owner-local diagnostics for saved-history paging and window projection.
//!
//! Events carry only structural counts, reviewed labels and opaque identity
//! references. Bodies, cursors, views and error text never enter a field.

use octarium_api::{ErrorCode, ServiceId, SessionKey};
use octarium_logging::{
    EventFields, EventSpec, FieldKind, FieldSpec, IdentityKind, Level, LogContext, Logger,
};
use octarium_ui_message::transcripts::HistoryJoin;

use super::ProjectionSummary;

#[cfg(test)]
mod tests;

const TARGET: &str = "octarium::ui::history";

const ERROR_CODES: &[&str] = &[
    "none",
    "backpressure",
    "busy",
    "closed",
    "not_open",
    "queue_full",
    "read_failed",
    "history_reset_required",
    "stale_generation",
    "stale_service",
    "unsupported",
    "other",
];

const JOINS: &[&str] = &["no_boundary", "joined", "windowed", "invalid", "retained"];

static LANE_OPENED: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "ui.history.lane.opened",
    "Saved-history lane opened",
    &[
        FieldSpec::new("incarnation", FieldKind::Unsigned),
        FieldSpec::new("lane", FieldKind::Unsigned),
    ],
);

static LANE_REPLACED: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "ui.history.lane.replaced",
    "Saved-history lane replaced",
    &[
        FieldSpec::new("reason", FieldKind::Label(&["service", "incarnation"])),
        FieldSpec::new("incarnation", FieldKind::Unsigned),
        FieldSpec::new("lane", FieldKind::Unsigned),
    ],
);

static PAGE_REQUESTED: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "ui.history.page.requested",
    "Saved-history page requested",
    &[
        FieldSpec::new("direction", FieldKind::Label(&["tail", "older", "newer"])),
        FieldSpec::new("pages", FieldKind::Unsigned),
        FieldSpec::new("entries", FieldKind::Unsigned),
        FieldSpec::new("revision", FieldKind::Unsigned),
        FieldSpec::new("retry", FieldKind::Boolean),
    ],
);

static PAGE_INSTALLED: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "ui.history.page.installed",
    "Saved-history page installed",
    &[
        FieldSpec::new("received", FieldKind::Unsigned),
        FieldSpec::new("retained", FieldKind::Unsigned),
        FieldSpec::new("parked", FieldKind::Unsigned),
        FieldSpec::new("tail_detached", FieldKind::Boolean),
        FieldSpec::new("source_bytes", FieldKind::Unsigned),
        FieldSpec::new("scanned_bytes", FieldKind::Unsigned),
        FieldSpec::new("pages", FieldKind::Unsigned),
        FieldSpec::new("revision", FieldKind::Unsigned),
        FieldSpec::new("has_older", FieldKind::Boolean),
    ],
);

static PAGE_FAILED: EventSpec = EventSpec::new(
    TARGET,
    Level::Warn,
    "ui.history.page.failed",
    "Saved-history page failed",
    &[
        FieldSpec::new(
            "stage",
            FieldKind::Label(&["request", "poll", "adopt", "unexpected_result"]),
        ),
        FieldSpec::new("error_code", FieldKind::Label(ERROR_CODES)),
    ],
);

static PROJECTED: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "ui.message_window.projected",
    "Message window projected",
    &[
        FieldSpec::new("namespace", FieldKind::Unsigned),
        FieldSpec::new("sources", FieldKind::Unsigned),
        FieldSpec::new("stream", FieldKind::Unsigned),
        FieldSpec::new("pages", FieldKind::Unsigned),
        FieldSpec::new("entries", FieldKind::Unsigned),
        FieldSpec::new("rows", FieldKind::Unsigned),
        FieldSpec::new("join", FieldKind::Label(JOINS)),
        FieldSpec::new("missing", FieldKind::Boolean),
    ],
);

static JOIN_DEGRADED: EventSpec = EventSpec::new(
    TARGET,
    Level::Warn,
    "ui.message_window.join_degraded",
    "Message window history join degraded",
    &[
        FieldSpec::new("join", FieldKind::Label(JOINS)),
        FieldSpec::new("missing", FieldKind::Boolean),
    ],
);

static JUMP_LATEST: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "ui.message_window.jump_latest",
    "Message window jumped to latest",
    &[
        FieldSpec::new("sequence", FieldKind::Unsigned),
        FieldSpec::new("namespace", FieldKind::Unsigned),
        FieldSpec::new("pages", FieldKind::Unsigned),
        FieldSpec::new("entries", FieldKind::Unsigned),
    ],
);

static FOLLOW_CHANGED: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "ui.message_window.follow_changed",
    "Message window follow changed",
    &[
        FieldSpec::new("following", FieldKind::Boolean),
        FieldSpec::new("sequence", FieldKind::Unsigned),
    ],
);

#[cfg(test)]
static INVENTORY: &[&EventSpec] = &[
    &LANE_OPENED,
    &LANE_REPLACED,
    &PAGE_REQUESTED,
    &PAGE_INSTALLED,
    &PAGE_FAILED,
    &PROJECTED,
    &JOIN_DEGRADED,
    &JUMP_LATEST,
    &FOLLOW_CHANGED,
];

#[cfg(test)]
pub(super) fn inventory() -> &'static [&'static EventSpec] {
    INVENTORY
}

pub(super) struct PageInstall {
    pub received: u64,
    pub retained: u64,
    pub parked: u64,
    pub tail_detached: bool,
    pub source_bytes: u64,
    pub scanned_bytes: u64,
    pub pages: u64,
    pub revision: u64,
    pub has_older: bool,
}

pub(super) fn lane_opened(
    logger: Option<&Logger>,
    service: &ServiceId,
    key: &SessionKey,
    incarnation: u64,
    lane: u64,
) {
    emit(
        logger,
        &LANE_OPENED,
        service,
        key,
        Some(incarnation),
        |fields| {
            fields
                .unsigned("incarnation", incarnation)
                .unsigned("lane", lane);
        },
    );
}

pub(super) fn lane_replaced(
    logger: Option<&Logger>,
    service: &ServiceId,
    key: &SessionKey,
    reason: &'static str,
    incarnation: u64,
    lane: u64,
) {
    emit(
        logger,
        &LANE_REPLACED,
        service,
        key,
        Some(incarnation),
        |fields| {
            fields
                .label("reason", reason)
                .unsigned("incarnation", incarnation)
                .unsigned("lane", lane);
        },
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn page_requested(
    logger: Option<&Logger>,
    service: &ServiceId,
    key: &SessionKey,
    incarnation: u64,
    direction: &'static str,
    pages: u64,
    entries: u64,
    revision: u64,
    retry: bool,
) {
    emit(
        logger,
        &PAGE_REQUESTED,
        service,
        key,
        Some(incarnation),
        |fields| {
            fields
                .label("direction", direction)
                .unsigned("pages", pages)
                .unsigned("entries", entries)
                .unsigned("revision", revision)
                .boolean("retry", retry);
        },
    );
}

pub(super) fn page_installed(
    logger: Option<&Logger>,
    service: &ServiceId,
    key: &SessionKey,
    incarnation: u64,
    install: PageInstall,
) {
    emit(
        logger,
        &PAGE_INSTALLED,
        service,
        key,
        Some(incarnation),
        |fields| {
            fields
                .unsigned("received", install.received)
                .unsigned("retained", install.retained)
                .unsigned("parked", install.parked)
                .boolean("tail_detached", install.tail_detached)
                .unsigned("source_bytes", install.source_bytes)
                .unsigned("scanned_bytes", install.scanned_bytes)
                .unsigned("pages", install.pages)
                .unsigned("revision", install.revision)
                .boolean("has_older", install.has_older);
        },
    );
}

pub(super) fn page_failed(
    logger: Option<&Logger>,
    service: &ServiceId,
    key: &SessionKey,
    incarnation: u64,
    stage: &'static str,
    code: Option<ErrorCode>,
) {
    emit(
        logger,
        &PAGE_FAILED,
        service,
        key,
        Some(incarnation),
        |fields| {
            fields
                .label("stage", stage)
                .label("error_code", error_code(code));
        },
    );
}

pub(super) fn projected(
    logger: Option<&Logger>,
    service: &ServiceId,
    key: &SessionKey,
    incarnation: u64,
    summary: ProjectionSummary,
    sources: u64,
    stream: u64,
) {
    emit(
        logger,
        &PROJECTED,
        service,
        key,
        Some(incarnation),
        |fields| {
            let (join, missing) = join_fields(summary.join);
            fields
                .unsigned("namespace", summary.namespace)
                .unsigned("sources", sources)
                .unsigned("stream", stream)
                .unsigned("pages", summary.pages)
                .unsigned("entries", summary.entries)
                .unsigned("rows", summary.rows)
                .label("join", join)
                .boolean("missing", missing);
        },
    );
}

pub(super) fn join_degraded(
    logger: Option<&Logger>,
    service: &ServiceId,
    key: &SessionKey,
    incarnation: u64,
    join: HistoryJoin,
) {
    emit(
        logger,
        &JOIN_DEGRADED,
        service,
        key,
        Some(incarnation),
        |fields| {
            let (join, missing) = join_fields(join);
            fields.label("join", join).boolean("missing", missing);
        },
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn jump_latest(
    logger: Option<&Logger>,
    service: &ServiceId,
    key: &SessionKey,
    incarnation: u64,
    sequence: u64,
    namespace: u64,
    pages: u64,
    entries: u64,
) {
    emit(
        logger,
        &JUMP_LATEST,
        service,
        key,
        Some(incarnation),
        |fields| {
            fields
                .unsigned("sequence", sequence)
                .unsigned("namespace", namespace)
                .unsigned("pages", pages)
                .unsigned("entries", entries);
        },
    );
}

pub(super) fn follow_changed(
    logger: Option<&Logger>,
    service: &ServiceId,
    key: &SessionKey,
    incarnation: u64,
    following: bool,
    sequence: u64,
) {
    emit(
        logger,
        &FOLLOW_CHANGED,
        service,
        key,
        Some(incarnation),
        |fields| {
            fields
                .boolean("following", following)
                .unsigned("sequence", sequence);
        },
    );
}

fn emit(
    logger: Option<&Logger>,
    spec: &'static EventSpec,
    service: &ServiceId,
    key: &SessionKey,
    incarnation: Option<u64>,
    fields: impl FnOnce(&mut EventFields),
) {
    let Some(logger) = logger else {
        return;
    };
    logger.emit(spec, &context(logger, service, key, incarnation), fields);
}

fn context(
    logger: &Logger,
    service: &ServiceId,
    key: &SessionKey,
    incarnation: Option<u64>,
) -> LogContext {
    let canonical = serde_json::to_string(service).expect("service identity serializes");
    let Some(service_ref) = logger.reference(IdentityKind::Service, None, &canonical) else {
        return LogContext::new();
    };
    let workspace_ref = logger.reference(
        IdentityKind::Workspace,
        Some(&service_ref),
        key.workspace.workspace.as_str(),
    );
    let session_ref = logger.reference(
        IdentityKind::Session,
        workspace_ref.as_ref().or(Some(&service_ref)),
        key.session.0.as_str(),
    );
    let mut context = LogContext::new();
    if let Some(workspace_ref) = workspace_ref {
        context = context.with_reference(IdentityKind::Workspace, workspace_ref);
    }
    if let Some(session_ref) = session_ref {
        context = context.with_reference(IdentityKind::Session, session_ref);
    }
    context = context.with_reference(IdentityKind::Service, service_ref);
    if let Some(incarnation) = incarnation {
        context = context.with_generation(incarnation);
    }
    context
}

fn error_code(code: Option<ErrorCode>) -> &'static str {
    match code {
        None => "none",
        Some(ErrorCode::Backpressure) => "backpressure",
        Some(ErrorCode::Busy) => "busy",
        Some(ErrorCode::Closed) => "closed",
        Some(ErrorCode::NotOpen) => "not_open",
        Some(ErrorCode::QueueFull) => "queue_full",
        Some(ErrorCode::ReadFailed) => "read_failed",
        Some(ErrorCode::HistoryResetRequired) => "history_reset_required",
        Some(ErrorCode::StaleGeneration) => "stale_generation",
        Some(ErrorCode::StaleService) => "stale_service",
        // A source without a page port answers `Unsupported`; it is a
        // capability outcome, not an indistinguishable failure.
        Some(ErrorCode::Unsupported) => "unsupported",
        Some(_) => "other",
    }
}

fn join_fields(join: HistoryJoin) -> (&'static str, bool) {
    match join {
        HistoryJoin::NoBoundary => ("no_boundary", false),
        HistoryJoin::Joined { missing } => ("joined", missing),
        HistoryJoin::Invalid => ("invalid", false),
    }
}

pub(super) fn join_is_degraded(join: HistoryJoin) -> bool {
    match join {
        HistoryJoin::Invalid => true,
        HistoryJoin::Joined { missing } => missing,
        HistoryJoin::NoBoundary => false,
    }
}
