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
    "not_found",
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
        Some(ErrorCode::NotFound) => "not_found",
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

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        num::NonZeroUsize,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicU64, Ordering},
        },
        time::{Duration, Instant},
    };

    use octarium_api::{
        Backend, BackendError, BackendHandle, Cancellation, Capabilities, Command, CommandResult,
        ErrorCode, LocalLifetimePolicy, Query, QueryResult, RequestHandle, RequestId, ServiceId,
        SessionHistoryPage, SessionKey, SnapshotSubscription, Wake,
        identity::ResourceKey,
        requests::{AdmittedRequest, RequestQueue, RequestReceiver},
        snapshots::SessionSnapshot,
    };
    use octarium_domain::{
        SessionId,
        session::{
            history::{EntryMeta, SessionEntry, SessionEntryKind},
            message::{ContentBlock, MessageRole, NormalizedMessage},
        },
        workspace::WorkspaceId,
    };
    use octarium_logging::{Level, Logger, LoggingGuard, LoggingOptions};
    use octarium_ui_message::{
        navigation::{Navigation, NavigationIntent, NavigationView},
        rows::TranscriptRow,
    };
    use serde_json::{Value, json};

    use super::{
        super::{HistoryPager, HistoryRequest, PagedSession, ReadState, paging_snapshot},
        *,
    };

    fn test_logger() -> (tempfile::TempDir, LoggingGuard, Logger) {
        test_logger_with_filter("octarium=debug")
    }

    fn test_logger_with_filter(filter: &str) -> (tempfile::TempDir, LoggingGuard, Logger) {
        let root = tempfile::tempdir().unwrap();
        let guard = octarium_logging::start(
            LoggingOptions::new()
                .with_directory(root.path())
                .unwrap()
                .with_stderr(false)
                .with_filter(filter)
                .unwrap(),
        )
        .unwrap();
        let logger = guard.logger();
        (root, guard, logger)
    }

    fn finish(guard: LoggingGuard, logger: &Logger) -> (String, String) {
        assert_eq!(logger.health().invalid_fields(), 0);
        let directory = logger.directory().unwrap().to_owned();
        assert!(guard.shutdown(Duration::from_secs(2)).is_completed());
        let json = std::fs::read_to_string(directory.join("segment-00000001.jsonl")).unwrap();
        let text = std::fs::read_to_string(directory.join("segment-00000001.log")).unwrap();
        (json, text)
    }

    fn records(json: &str, event: &str) -> Vec<Value> {
        json.lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|record| record["event"] == event)
            .collect()
    }

    fn identity() -> (ServiceId, SessionKey) {
        let service = ServiceId {
            backend: octarium_api::BackendId::parse("paging").unwrap(),
            epoch: 1,
        };
        let key = SessionKey {
            workspace: octarium_api::WorkspaceKey {
                backend: service.backend.clone(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId("session".into()),
        };
        (service, key)
    }

    fn secret_identity() -> (ServiceId, SessionKey) {
        let service = ServiceId {
            backend: octarium_api::BackendId::parse("SECRET-backend").unwrap(),
            epoch: 1,
        };
        let key = SessionKey {
            workspace: octarium_api::WorkspaceKey {
                backend: service.backend.clone(),
                workspace: WorkspaceId::parse("SECRET-workspace").unwrap(),
            },
            session: SessionId("SECRET-session".into()),
        };
        (service, key)
    }

    fn entry(id: &str, parent: Option<&str>) -> SessionEntry {
        let mut message = NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text(format!("SECRET-body-{id}"))],
            json!({"id": id}),
        );
        message.source_entry_id = Some(id.into());
        let mut meta = EntryMeta::new(
            Some(id.into()),
            parent.map(str::to_owned),
            None,
            json!({"id": id}),
        );
        meta.canonical_kind = octarium_domain::session::history::CanonicalEntryKind::Message;
        SessionEntry {
            meta,
            kind: SessionEntryKind::Message(message),
        }
    }

    fn page(
        key: &SessionKey,
        service: &ServiceId,
        incarnation: u64,
        view: &str,
        entries: Vec<SessionEntry>,
        next_older: Option<&str>,
    ) -> SessionHistoryPage {
        SessionHistoryPage {
            session: key.clone(),
            service: service.clone(),
            incarnation,
            view: view.into(),
            entries,
            next_older: next_older.map(str::to_owned),
            continuity: None,
            source_bytes: 11,
            scanned_bytes: 22,
        }
    }

    struct TestBackend {
        service: ServiceId,
        queue: RequestQueue<Query, QueryResult>,
        receiver: Mutex<RequestReceiver<Query, QueryResult>>,
        refuse: AtomicBool,
        refusal: Mutex<Option<ErrorCode>>,
        strict_anchors: AtomicBool,
    }

    impl TestBackend {
        fn start(service: &ServiceId) -> Arc<Self> {
            let (queue, receiver) =
                RequestQueue::bounded(service.clone(), NonZeroUsize::new(8).unwrap());
            Arc::new(Self {
                service: service.clone(),
                queue,
                receiver: Mutex::new(receiver),
                refuse: AtomicBool::new(false),
                refusal: Mutex::new(None),
                strict_anchors: AtomicBool::new(false),
            })
        }

        fn refuse(&self, refuse: bool) {
            self.refuse.store(refuse, Ordering::SeqCst);
            if !refuse {
                *self.refusal.lock().unwrap() = None;
            }
        }

        fn refuse_with(&self, code: ErrorCode) {
            *self.refusal.lock().unwrap() = Some(code);
        }

        fn answer(&self, result: Result<QueryResult, BackendError>) {
            let admitted: AdmittedRequest<Query, QueryResult> =
                self.receiver.lock().unwrap().try_recv().unwrap();
            assert!(admitted.completion.begin_execution().unwrap());
            admitted.completion.complete(result).unwrap();
        }
    }

    impl Backend for TestBackend {
        fn identity(&self) -> ServiceId {
            self.service.clone()
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities {
                sessions: true,
                settings: false,
                extensions: false,
                files: false,
                file_save: false,
                workspace_registry: false,
                request_capacity: NonZeroUsize::new(8).unwrap(),
                subscription_capacity: NonZeroUsize::new(1).unwrap(),
                lifetime: LocalLifetimePolicy::desktop(),
            }
        }

        fn supports_strict_history_anchor(&self) -> bool {
            self.strict_anchors.load(Ordering::SeqCst)
        }

        fn command(&self, _: Command) -> Result<RequestHandle<CommandResult>, BackendError> {
            Err(BackendError::new(
                ErrorCode::Unsupported,
                "history fixture has no commands",
            ))
        }

        fn query(&self, query: Query) -> Result<RequestHandle<QueryResult>, BackendError> {
            if let Some(code) = *self.refusal.lock().unwrap() {
                return Err(BackendError::new(code, "SECRET-error-request"));
            }
            if self.refuse.load(Ordering::SeqCst) {
                return Err(BackendError::new(
                    ErrorCode::ReadFailed,
                    "SECRET-error-request",
                ));
            }
            self.queue.submit(query)
        }

        fn snapshot_subscribe(
            &self,
            _: Vec<ResourceKey>,
            _: Option<Wake>,
        ) -> Result<SnapshotSubscription, BackendError> {
            Err(BackendError::new(
                ErrorCode::Unsupported,
                "history fixture has no snapshots",
            ))
        }

        fn cancel(&self, _: &RequestId) -> Result<Cancellation, BackendError> {
            Err(BackendError::new(
                ErrorCode::Unsupported,
                "history fixture has no cancellation",
            ))
        }
    }

    fn request(
        pager: &mut HistoryPager,
        backend: &BackendHandle,
        key: &SessionKey,
        service: &ServiceId,
        incarnation: u64,
    ) -> Result<(), BackendError> {
        let mut snapshot = paging_snapshot(key);
        snapshot.opening.as_mut().unwrap().incarnation = incarnation;
        pager.request(backend, service, &snapshot, 1, false)
    }

    #[test]
    fn a_retired_tail_is_reopened_by_the_next_newer_demand() {
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default();
        let mut snapshot = paging_snapshot(&key);
        snapshot.opening.as_mut().unwrap().incarnation = 1;

        // A lane whose window slid so far that the followed tail had to go.
        let mut lane = PagedSession::new(key.clone(), service.clone(), 1, 7);
        lane.entries = vec![entry("p1", Some("p0")), entry("p2", Some("p1"))];
        lane.next_older = Some("SECRET-cursor".into());
        lane.pages = 9;
        lane.tail_detached = true;
        pager.sessions.insert(key.clone(), lane);

        pager
            .request_direction(&handle, &service, &snapshot, 1, HistoryRequest::Newer)
            .unwrap();

        // The retained prefix cannot prove a path to a leaf it retired, so the read
        // restarts at the live boundary: a tail page, not the parked newer entries.
        let query = backend.receiver.lock().unwrap().try_recv().unwrap();
        assert!(matches!(
            &query.payload,
            Query::SessionHistoryPage { session, before: None, .. } if session == &key
        ));
        let lane = pager.sessions.get(&key).unwrap();
        assert!(lane.entries.is_empty());
        assert!(lane.parked.is_empty());
        assert!(!lane.tail_detached);
        assert_eq!(lane.pages, 0);
        assert_eq!(lane.next_older, None);
        assert!(!lane.has_newer());
    }

    #[test]
    fn complete_visible_root_does_not_read_hidden_or_other_branch_records() {
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let mut pager = HistoryPager::default();
        let mut snapshot = paging_snapshot(&key);
        snapshot.reading_window.as_mut().unwrap().timeline_start = 0;
        let root = entry("visible-root", None);
        let SessionEntryKind::Message(message) = root.kind else {
            unreachable!();
        };
        snapshot.conversation.timeline =
            vec![octarium_domain::TimelineItem::HistoryMessage(message)];
        snapshot.conversation.history_entries = vec![root.meta];
        snapshot.conversation.leaf_id = Some("visible-root".into());

        pager.project(&key, &service, &snapshot).unwrap();
        let handle: BackendHandle = backend.clone();
        pager
            .request(&handle, &service, &snapshot, 1, false)
            .unwrap();

        assert!(!pager.view(&key).unwrap().has_older);
        assert!(backend.receiver.lock().unwrap().try_recv().is_err());
    }

    #[test]
    fn truncated_window_requests_history_before_the_oldest_visible_native_record() {
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let mut pager = HistoryPager::default();
        let mut snapshot = paging_snapshot(&key);
        let oldest = entry("first-retained", Some("older-parent"));
        let SessionEntryKind::Message(message) = oldest.kind else {
            unreachable!();
        };
        snapshot.conversation.timeline =
            vec![octarium_domain::TimelineItem::HistoryMessage(message)];
        snapshot.conversation.history_entries = vec![oldest.meta];
        snapshot.conversation.leaf_id = Some("first-retained".into());

        let handle: BackendHandle = backend.clone();
        pager
            .request(&handle, &service, &snapshot, 1, false)
            .unwrap();

        let request = backend.receiver.lock().unwrap().try_recv().unwrap();
        assert!(
            matches!(request.payload, Query::SessionHistoryPage { before: None, anchor: Some(anchor), .. } if anchor == "first-retained")
        );
    }

    fn snapshots(key: &SessionKey) -> HashMap<SessionKey, Arc<SessionSnapshot>> {
        HashMap::from([(key.clone(), Arc::new(paging_snapshot(key)))])
    }

    fn install_clock(pager: &mut HistoryPager) -> Arc<AtomicU64> {
        let base = Instant::now();
        let ticks = Arc::new(AtomicU64::new(0));
        pager.set_clock({
            let ticks = ticks.clone();
            move || base + Duration::from_millis(ticks.load(Ordering::SeqCst))
        });
        ticks
    }

    #[test]
    fn inventory_is_valid_and_uses_the_reviewed_levels() {
        assert!(octarium_logging::validate_inventory(inventory()).is_ok());
        let actual = inventory()
            .iter()
            .map(|spec| (spec.target(), spec.name(), spec.level()))
            .collect::<Vec<_>>();
        assert_eq!(
            actual,
            vec![
                (
                    "octarium::ui::history",
                    "ui.history.lane.opened",
                    Level::Info
                ),
                (
                    "octarium::ui::history",
                    "ui.history.lane.replaced",
                    Level::Info
                ),
                (
                    "octarium::ui::history",
                    "ui.history.page.requested",
                    Level::Debug
                ),
                (
                    "octarium::ui::history",
                    "ui.history.page.installed",
                    Level::Debug
                ),
                (
                    "octarium::ui::history",
                    "ui.history.page.failed",
                    Level::Warn
                ),
                (
                    "octarium::ui::history",
                    "ui.message_window.projected",
                    Level::Debug
                ),
                (
                    "octarium::ui::history",
                    "ui.message_window.join_degraded",
                    Level::Warn
                ),
                (
                    "octarium::ui::history",
                    "ui.message_window.jump_latest",
                    Level::Info
                ),
                (
                    "octarium::ui::history",
                    "ui.message_window.follow_changed",
                    Level::Debug
                ),
            ]
        );
    }

    #[test]
    fn paging_diagnostics_are_bounded_scoped_and_never_serialize_source_data() {
        let (_root, guard, logger) = test_logger();
        let (service, key) = secret_identity();
        let service2 = ServiceId {
            epoch: 2,
            ..service.clone()
        };
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default().with_logger(Some(logger.clone()));

        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service,
            1,
            "view",
            vec![entry("one", Some("zero")), entry("two", Some("one"))],
            Some("SECRET-cursor"),
        )))));
        assert!(pager.poll(&key));

        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service,
            1,
            "view",
            vec![entry("zero", None), entry("one", Some("zero"))],
            None,
        )))));
        assert!(pager.poll(&key));

        request(&mut pager, &handle, &key, &service2, 2).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service2,
            2,
            "view",
            vec![entry("one", Some("zero")), entry("two", Some("one"))],
            Some("SECRET-cursor-2"),
        )))));
        assert!(pager.poll(&key));

        let mut snap2 = paging_snapshot(&key);
        snap2.opening.as_mut().unwrap().incarnation = 2;
        let snapshots2 = HashMap::from([(key.clone(), Arc::new(snap2))]);
        let backend2 = TestBackend::start(&service2);
        let handle2: BackendHandle = backend2.clone();
        request(&mut pager, &handle2, &key, &service2, 2).unwrap();
        backend2.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service2,
            2,
            "SECRET-view",
            vec![entry("other", None)],
            None,
        )))));
        assert!(pager.poll(&key));
        // First view mismatch triggers one silent anchored reopen; a second
        // mismatch on the reopened page terminates as a failed adopt.
        assert_eq!(
            pager.advance_retries(1, 1, Some(&handle2), &snapshots2),
            vec![key.clone()]
        );
        backend2.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service2,
            2,
            "SECRET-view",
            vec![entry("other", None)],
            None,
        )))));
        assert!(pager.poll(&key));

        request(&mut pager, &handle, &key, &service2, 2).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service2,
            1,
            "view",
            vec![entry("intruder", None)],
            None,
        )))));
        assert!(pager.poll(&key));

        request(&mut pager, &handle, &key, &service2, 2).unwrap();
        backend.answer(Err(BackendError::new(
            ErrorCode::ReadFailed,
            "SECRET-error-poll",
        )));
        assert!(pager.poll(&key));

        request(&mut pager, &handle, &key, &service2, 2).unwrap();
        backend.answer(Ok(QueryResult::Sessions(Vec::new())));
        assert!(pager.poll(&key));

        backend.refuse(true);
        assert!(request(&mut pager, &handle, &key, &service2, 2).is_err());
        backend.refuse(false);

        let (json, text) = finish(guard, &logger);
        assert!(!json.contains("SECRET"));
        assert!(!text.contains("SECRET"));
        let json_events = json
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        let owner_events = json_events
            .iter()
            .filter(|record| record["target"] == TARGET)
            .collect::<Vec<_>>();
        // No owner event is dropped from the scoped set: 2 lane.opened +
        // 1 lane.replaced + 8 page.requested + 3 page.installed + 5 page.failed.
        assert_eq!(owner_events.len(), 19);
        assert!(owner_events.iter().all(|record| {
            record["context"]
                .as_object()
                .is_some_and(|context| !context.is_empty())
        }));

        let opened = records(&json, "ui.history.lane.opened");
        assert_eq!(opened.len(), 2);
        assert_ne!(opened[0]["context"], opened[1]["context"]);
        assert_eq!(opened[0]["level"], "INFO");
        assert_eq!(opened[1]["level"], "INFO");

        let replaced = records(&json, "ui.history.lane.replaced");
        assert_eq!(replaced.len(), 1);
        assert_eq!(replaced[0]["fields"]["reason"], "service");
        assert_eq!(replaced[0]["context"], opened[0]["context"]);

        let requested = records(&json, "ui.history.page.requested");
        // Admitted queries: tail+older on the first service; then tail, wrong
        // view + its silent anchored reopen, wrong incarnation, poll error and
        // unexpected result on the second. The immediate request refusal is not
        // admitted and logs only page.failed.
        assert_eq!(requested.len(), 8);
        assert!(requested.iter().all(|record| record["level"] == "DEBUG"));
        assert_eq!(requested[0]["context"], opened[0]["context"]);
        assert_eq!(requested[2]["context"], opened[1]["context"]);
        assert_eq!(requested[0]["fields"]["direction"], "tail");
        assert_eq!(requested[1]["fields"]["direction"], "older");
        assert_eq!(requested[1]["fields"]["pages"], 1);
        assert_eq!(requested[1]["fields"]["entries"], 2);

        let installed = records(&json, "ui.history.page.installed");
        assert_eq!(installed.len(), 3);
        assert!(installed.iter().all(|record| record["level"] == "DEBUG"));
        assert_eq!(installed[0]["context"], opened[0]["context"]);
        assert_eq!(installed[0]["fields"]["received"], 2);
        assert_eq!(installed[0]["fields"]["retained"], 2);
        assert_eq!(installed[0]["fields"]["source_bytes"], 11);
        assert_eq!(installed[0]["fields"]["scanned_bytes"], 22);
        assert_eq!(installed[0]["fields"]["pages"], 1);
        assert_eq!(installed[0]["fields"]["revision"], 1);
        assert_eq!(installed[0]["fields"]["has_older"], true);
        assert_eq!(installed[1]["fields"]["retained"], 3);
        assert_eq!(installed[1]["fields"]["pages"], 2);
        assert_eq!(installed[1]["fields"]["revision"], 2);
        assert_eq!(installed[1]["fields"]["has_older"], false);

        let failed = records(&json, "ui.history.page.failed");
        // Wrong view/adopt, wrong incarnation/adopt, poll, unexpected result and
        // the immediate request refusal: five failures total.
        assert_eq!(failed.len(), 5);
        assert!(failed.iter().all(|record| record["level"] == "WARN"));
        let stages = failed
            .iter()
            .map(|record| record["fields"]["stage"].as_str().unwrap())
            .collect::<Vec<_>>();
        for stage in ["request", "poll", "adopt", "unexpected_result"] {
            assert!(stages.contains(&stage), "missing stage {stage}: {stages:?}");
        }
        assert_eq!(failed[0]["fields"]["error_code"], "history_reset_required");
        assert!(failed.iter().any(|record| {
            record["fields"]["stage"] == "request"
                && record["fields"]["error_code"] == "read_failed"
        }));
    }

    #[test]
    fn a_completed_page_from_a_retired_dispatch_generation_is_not_installed() {
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default();
        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service,
            1,
            "retired-view",
            vec![entry("one", None)],
            None,
        )))));
        assert!(pager.poll_current(&key, 2), "loading state was retired");
        let view = pager.view(&key).unwrap();
        assert!(!view.loading);
        assert_eq!(view.pages, 0);
        assert_eq!(view.revision, 0);
        assert_eq!(view.error, None);
    }

    #[test]
    fn observation_busy_keeps_the_original_receipt_until_the_next_poll() {
        let (_root, guard, logger) = test_logger();
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default().with_logger(Some(logger.clone()));
        let ticks = install_clock(&mut pager);
        let snapshots = snapshots(&key);

        request(&mut pager, &handle, &key, &service, 1).unwrap();
        let receipt = match &pager.sessions.get(&key).unwrap().read {
            ReadState::InFlight {
                request,
                generation,
                retry_spent,
                ..
            } => {
                assert_eq!(*generation, 1);
                assert!(!retry_spent);
                request.id().clone()
            }
            other => panic!(
                "expected an in-flight read, got loading={}",
                other.loading()
            ),
        };
        let before = pager.view(&key).unwrap();
        assert!(before.loading);
        assert_eq!(before.pages, 0);
        assert_eq!(before.error, None);
        assert_eq!(pager.pending(), vec![key.clone()]);

        // One injected outer Busy is observation lock contention on the actual
        // stored handle. Nothing about the admitted request may change.
        let mut injected = 0;
        assert!(!pager.poll_with(&key, |request| {
            injected += 1;
            assert_eq!(request.id(), &receipt);
            Err(BackendError::new(
                ErrorCode::Busy,
                "SECRET-observation-busy",
            ))
        }));
        assert_eq!(injected, 1);

        let session = pager.sessions.get(&key).unwrap();
        match &session.read {
            ReadState::InFlight {
                request,
                generation,
                retry_spent,
                ..
            } => {
                assert_eq!(request.id(), &receipt);
                assert_eq!(*generation, 1);
                assert!(!retry_spent);
            }
            other => panic!(
                "outer Busy replaced the receipt; loading={}",
                other.loading()
            ),
        }
        assert_eq!(session.error, None);
        assert!(session.entries.is_empty());
        assert_eq!(session.pages, 0);
        assert_eq!(session.next_older, None);
        assert_eq!(session.revision, 0);
        assert_eq!(session.view, None);
        assert!(session.rows.is_empty());
        assert_eq!(session.summary, None);
        assert_eq!(session.navigation, NavigationView::default());
        assert_eq!(pager.view(&key).unwrap(), before);
        assert_eq!(pager.pending(), vec![key.clone()]);

        // The retained receipt is still loading, so a repeated load admits nothing.
        request(&mut pager, &handle, &key, &service, 1).unwrap();

        // The same original request completes and installs on an ordinary poll.
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service,
            1,
            "view",
            vec![entry("one", Some("zero")), entry("two", Some("one"))],
            Some("SECRET-cursor"),
        )))));
        assert!(pager.poll(&key));
        assert!(
            backend.receiver.lock().unwrap().try_recv().is_err(),
            "the observation Busy must not admit a second query"
        );
        let session = pager.sessions.get(&key).unwrap();
        assert!(matches!(session.read, ReadState::Idle));
        assert_eq!(session.entries.len(), 2);
        assert_eq!(session.pages, 1);
        assert_eq!(session.next_older.as_deref(), Some("SECRET-cursor"));
        assert_eq!(session.revision, 1);

        // In contrast, a terminal `Ready(Err(Busy))` belongs to this operation:
        // one retry is scheduled without publishing an error. A receipt Busy is
        // never confused with observation Busy above.
        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Err(BackendError::new(
            ErrorCode::Busy,
            "SECRET-terminal-busy",
        )));
        assert!(pager.poll(&key));
        let session = pager.sessions.get(&key).unwrap();
        match &session.read {
            ReadState::Waiting {
                due, generation, ..
            } => {
                assert_eq!(*due, pager.clock.now() + Duration::from_millis(150));
                assert_eq!(*generation, 1);
            }
            other => panic!(
                "expected a scheduled retry, got loading={}",
                other.loading()
            ),
        }
        assert_eq!(session.error, None);
        assert!(pager.view(&key).unwrap().loading);
        assert_eq!(pager.view(&key).unwrap().error, None);
        assert!(pager.pending().is_empty());
        assert!(
            backend.receiver.lock().unwrap().try_recv().is_err(),
            "a scheduled retry is not admitted before its due instant"
        );

        ticks.store(149, Ordering::SeqCst);
        assert!(
            pager
                .advance_retries(1, 1, Some(&handle), &snapshots)
                .is_empty()
        );
        ticks.store(150, Ordering::SeqCst);
        assert_eq!(
            pager.advance_retries(1, 1, Some(&handle), &snapshots),
            vec![key.clone()]
        );
        let admitted = backend.receiver.lock().unwrap().try_recv().unwrap();
        assert!(matches!(
            &admitted.payload,
            Query::SessionHistoryPage { session, before, anchor, .. }
                if session == &key && before.as_deref() == Some("SECRET-cursor") && anchor.is_none()
        ));
        assert!(admitted.completion.begin_execution().unwrap());
        admitted
            .completion
            .complete(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
                &key,
                &service,
                1,
                "view",
                vec![entry("zero", None)],
                None,
            )))))
            .unwrap();
        assert!(pager.poll(&key));
        let session = pager.sessions.get(&key).unwrap();
        assert!(matches!(session.read, ReadState::Idle));
        assert_eq!(session.error, None);
        assert_eq!(session.pages, 2);
        assert_eq!(session.entries.len(), 3);
        assert_eq!(session.next_older, None);
        assert_eq!(pager.view(&key).unwrap().error, None);

        let (json, text) = finish(guard, &logger);
        assert!(!json.contains("SECRET"));
        assert!(!text.contains("SECRET"));
        assert_eq!(records(&json, "ui.history.page.requested").len(), 3);
        assert_eq!(records(&json, "ui.history.page.installed").len(), 2);
        assert_eq!(
            records(&json, "ui.history.page.failed").len(),
            0,
            "the retried Busy attempt must not publish a page failure"
        );
    }

    #[test]
    fn queue_full_refusal_before_a_receipt_retries_once_then_installs() {
        let (_root, guard, logger) = test_logger();
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default().with_logger(Some(logger.clone()));
        let ticks = install_clock(&mut pager);
        let snapshots = snapshots(&key);

        backend.refuse_with(ErrorCode::QueueFull);
        request(&mut pager, &handle, &key, &service, 1).unwrap();
        let view = pager.view(&key).unwrap();
        assert!(view.loading);
        assert_eq!(view.pages, 0);
        assert_eq!(view.error, None);
        assert!(pager.pending().is_empty());
        assert!(matches!(
            pager.sessions.get(&key).unwrap().read,
            ReadState::Waiting { .. }
        ));

        ticks.store(149, Ordering::SeqCst);
        assert!(
            pager
                .advance_retries(1, 1, Some(&handle), &snapshots)
                .is_empty()
        );
        assert!(backend.receiver.lock().unwrap().try_recv().is_err());

        backend.refuse(false);
        ticks.store(150, Ordering::SeqCst);
        assert_eq!(
            pager.advance_retries(1, 1, Some(&handle), &snapshots),
            vec![key.clone()]
        );
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service,
            1,
            "view",
            vec![entry("zero", None), entry("one", Some("zero"))],
            None,
        )))));
        assert!(pager.poll(&key));
        let view = pager.view(&key).unwrap();
        assert!(!view.loading);
        assert_eq!(view.pages, 1);
        assert_eq!(view.error, None);
        assert_eq!(pager.sessions[&key].entries.len(), 2);

        let (json, text) = finish(guard, &logger);
        assert!(!json.contains("SECRET"));
        assert!(!text.contains("SECRET"));
        assert_eq!(
            records(&json, "ui.history.page.requested").len(),
            1,
            "only the admitted retry logs a query"
        );
        assert_eq!(records(&json, "ui.history.page.failed").len(), 0);
    }

    #[test]
    fn terminal_busy_retries_once_then_publishes_and_explicit_demand_reopens() {
        let (_root, guard, logger) = test_logger();
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default().with_logger(Some(logger.clone()));
        let ticks = install_clock(&mut pager);
        let snapshots = snapshots(&key);

        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Err(BackendError::new(
            ErrorCode::Busy,
            "SECRET-terminal-busy",
        )));
        assert!(pager.poll(&key));
        assert!(pager.view(&key).unwrap().loading);
        assert_eq!(pager.view(&key).unwrap().error, None);
        assert!(pager.pending().is_empty());

        ticks.store(149, Ordering::SeqCst);
        assert!(
            pager
                .advance_retries(1, 1, Some(&handle), &snapshots)
                .is_empty()
        );
        assert!(backend.receiver.lock().unwrap().try_recv().is_err());

        ticks.store(150, Ordering::SeqCst);
        assert_eq!(
            pager.advance_retries(1, 1, Some(&handle), &snapshots),
            vec![key.clone()]
        );
        backend.answer(Err(BackendError::new(
            ErrorCode::Busy,
            "SECRET-terminal-busy-again",
        )));
        assert!(pager.poll(&key));
        let view = pager.view(&key).unwrap();
        assert!(!view.loading);
        assert_eq!(view.error, Some(ErrorCode::Busy));
        assert_eq!(view.pages, 0);
        assert!(pager.pending().is_empty());

        // The one retry is spent: another due advance neither publishes nor
        // resubmits, and no second failure log is emitted.
        ticks.store(300, Ordering::SeqCst);
        assert!(
            pager
                .advance_retries(1, 1, Some(&handle), &snapshots)
                .is_empty()
        );
        assert!(backend.receiver.lock().unwrap().try_recv().is_err());

        // An explicit load after the episode is a new, independent admission.
        request(&mut pager, &handle, &key, &service, 1).unwrap();
        let view = pager.view(&key).unwrap();
        assert!(view.loading);
        assert_eq!(view.error, None);
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service,
            1,
            "view",
            vec![entry("zero", None), entry("one", Some("zero"))],
            None,
        )))));
        assert!(pager.poll(&key));
        let view = pager.view(&key).unwrap();
        assert!(!view.loading);
        assert_eq!(view.error, None);
        assert_eq!(view.pages, 1);
        assert_eq!(pager.sessions[&key].entries.len(), 2);

        let (json, text) = finish(guard, &logger);
        assert!(!json.contains("SECRET"));
        assert!(!text.contains("SECRET"));
        assert_eq!(records(&json, "ui.history.page.requested").len(), 3);
        assert_eq!(records(&json, "ui.history.page.installed").len(), 1);
        let failed = records(&json, "ui.history.page.failed");
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0]["fields"]["stage"], "poll");
        assert_eq!(failed[0]["fields"]["error_code"], "busy");
    }

    #[test]
    fn stale_older_receipt_silently_reopens_tail_without_clearing_the_window() {
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default();
        let snapshots = snapshots(&key);
        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service,
            1,
            "original",
            vec![entry("one", Some("zero"))],
            Some("old-cursor"),
        )))));
        assert!(pager.poll(&key));
        let before = pager.view(&key).unwrap();

        // When an older cursor hits `HistoryResetRequired` (e.g. file append or
        // 120s reader TTL expiry), the lane must NOT surface `stale` or an error;
        // it silently schedules an anchored tail reopen while staying loading.
        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Err(BackendError::new(
            ErrorCode::HistoryResetRequired,
            "stale view",
        )));
        assert!(pager.poll(&key));
        let mid = pager.view(&key).unwrap();
        assert!(!mid.stale, "silent re-anchor must not expose stale to UI");
        assert!(
            mid.error.is_none(),
            "silent re-anchor must not expose an error"
        );
        assert!(mid.loading && mid.loading_tail);
        assert_eq!(mid.revision, before.revision);

        assert_eq!(
            pager.advance_retries(1, 1, Some(&handle), &snapshots),
            vec![key.clone()]
        );
        let retry = backend.receiver.lock().unwrap().try_recv().unwrap();
        assert!(matches!(
            &retry.payload,
            Query::SessionHistoryPage {
                before: None,
                anchor: None,
                ..
            }
        ));
        assert!(pager.view(&key).unwrap().loading_tail);
        assert_eq!(
            pager.sessions[&key].next_older.as_deref(),
            Some("old-cursor")
        );
        assert_eq!(pager.view(&key).unwrap().revision, before.revision);

        assert!(retry.completion.begin_execution().unwrap());
        retry
            .completion
            .complete(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
                &key,
                &service,
                1,
                "fresh",
                vec![entry("zero", None), entry("one", Some("zero"))],
                None,
            )))))
            .unwrap();
        assert!(pager.poll(&key));
        let state = &pager.sessions[&key];
        assert_eq!(state.entries.len(), 2);
        assert_eq!(state.view.as_deref(), Some("fresh"));
        assert!(!pager.view(&key).unwrap().stale);
        assert!(pager.view(&key).unwrap().error.is_none());
        assert_eq!(state.next_older, None);
    }

    #[test]
    fn silent_reanchor_retries_when_the_fresh_reader_is_invalidated_during_the_read() {
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default();
        let ticks = install_clock(&mut pager);
        let snapshots = snapshots(&key);
        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service,
            1,
            "original",
            vec![entry("two", Some("one")), entry("three", Some("two"))],
            Some("old-cursor"),
        )))));
        assert!(pager.poll(&key));
        let revision = pager.view(&key).unwrap().revision;
        let source_changed =
            || BackendError::new(ErrorCode::HistoryResetRequired, "source appended");

        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Err(source_changed()));
        assert!(pager.poll(&key));
        assert_eq!(
            pager.advance_retries(1, 1, Some(&handle), &snapshots),
            vec![key.clone()]
        );
        backend.answer(Err(source_changed()));
        assert!(pager.poll(&key));

        let view = pager.view(&key).unwrap();
        assert!(
            view.loading && view.loading_tail,
            "keep the current reading while reconnecting"
        );
        assert_eq!(view.error, None);
        assert!(!view.stale);
        assert_eq!(view.revision, revision);
        assert!(
            pager
                .advance_retries(1, 1, Some(&handle), &snapshots)
                .is_empty()
        );

        ticks.store(150, Ordering::SeqCst);
        assert_eq!(
            pager.advance_retries(1, 1, Some(&handle), &snapshots),
            vec![key.clone()]
        );
        let reopened = backend.receiver.lock().unwrap().try_recv().unwrap();
        assert!(
            matches!(&reopened.payload, Query::SessionHistoryPage { before: None, anchor: Some(anchor), strict_anchor: false, .. } if anchor == "three")
        );
        assert!(reopened.completion.begin_execution().unwrap());
        reopened
            .completion
            .complete(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
                &key,
                &service,
                1,
                "fresh",
                vec![entry("one", None), entry("two", Some("one"))],
                None,
            )))))
            .unwrap();
        assert!(pager.poll(&key));
        let state = &pager.sessions[&key];
        assert!(state.entries.iter().map(|e| e.meta.id.as_deref()).eq([
            Some("one"),
            Some("two"),
            Some("three")
        ]));
        assert_eq!(state.view.as_deref(), Some("fresh"));
        let view = pager.view(&key).unwrap();
        assert!(!view.loading && !view.stale);
        assert_eq!(view.error, None);
        assert_eq!(view.revision, revision + 1);
    }

    #[test]
    fn silent_reanchor_does_not_retry_when_overlap_proves_the_source_was_rewritten() {
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default();
        let snapshots = snapshots(&key);
        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service,
            1,
            "original",
            vec![entry("one", Some("zero")), entry("two", Some("one"))],
            Some("old-cursor"),
        )))));
        assert!(pager.poll(&key));

        // First HistoryResetRequired triggers silent anchored reopen at "two".
        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Err(BackendError::new(
            ErrorCode::HistoryResetRequired,
            "source appended",
        )));
        assert!(pager.poll(&key));
        assert!(!pager.view(&key).unwrap().stale);
        assert_eq!(
            pager.advance_retries(1, 1, Some(&handle), &snapshots),
            vec![key.clone()]
        );
        let retry = backend.receiver.lock().unwrap().try_recv().unwrap();
        assert!(matches!(
            &retry.payload,
            Query::SessionHistoryPage {
                before: None,
                anchor: Some(anchor),
                ..
            } if anchor == "two"
        ));

        // A successful read whose overlap record differs is evidence of a rewrite.
        // Never adopt it or keep retrying as if this were an I/O race.
        assert!(retry.completion.begin_execution().unwrap());
        retry
            .completion
            .complete(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
                &key,
                &service,
                1,
                "rewritten",
                vec![entry("one", Some("different-parent"))],
                None,
            )))))
            .unwrap();
        assert!(pager.poll(&key));
        let view = pager.view(&key).unwrap();
        assert!(!view.loading);
        assert!(view.error.is_some());
        assert!(
            pager
                .advance_retries(1, 1, Some(&handle), &snapshots)
                .is_empty()
        );
    }

    #[test]
    fn missing_strict_anchor_keeps_the_current_window_and_reports_failure() {
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        backend.strict_anchors.store(true, Ordering::SeqCst);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default();
        let snapshots = snapshots(&key);
        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service,
            1,
            "original",
            vec![entry("one", Some("zero")), entry("two", Some("one"))],
            Some("old-cursor"),
        )))));
        assert!(pager.poll(&key));
        let previous = pager.view(&key).unwrap();

        request(&mut pager, &handle, &key, &service, 1).unwrap();
        let older = backend.receiver.lock().unwrap().try_recv().unwrap();
        assert!(
            matches!(&older.payload, Query::SessionHistoryPage { before: Some(cursor), strict_anchor: false, .. } if cursor == "old-cursor")
        );
        assert!(older.completion.begin_execution().unwrap());
        older
            .completion
            .complete(Err(BackendError::new(
                ErrorCode::HistoryResetRequired,
                "history changed",
            )))
            .unwrap();
        assert!(pager.poll(&key));
        assert_eq!(
            pager.advance_retries(1, 1, Some(&handle), &snapshots),
            vec![key.clone()]
        );
        let reopen = backend.receiver.lock().unwrap().try_recv().unwrap();
        assert!(
            matches!(&reopen.payload, Query::SessionHistoryPage { before: None, anchor: Some(anchor), strict_anchor: true, .. } if anchor == "two")
        );
        assert!(reopen.completion.begin_execution().unwrap());
        reopen
            .completion
            .complete(Err(BackendError::new(
                ErrorCode::NotFound,
                "anchor missing",
            )))
            .unwrap();
        assert!(pager.poll(&key));

        let view = pager.view(&key).unwrap();
        assert_eq!(view.revision, previous.revision);
        assert_eq!(view.error, Some(ErrorCode::NotFound));
        assert!(!view.loading);
        assert!(
            pager.sessions[&key]
                .entries
                .iter()
                .map(|entry| entry.meta.id.as_deref())
                .eq([Some("one"), Some("two")])
        );
        assert!(
            pager
                .advance_retries(1, 1, Some(&handle), &snapshots)
                .is_empty()
        );
    }

    #[test]
    fn busy_retry_preserves_the_cursor_and_never_duplicates_an_admission() {
        let (_root, guard, logger) = test_logger();
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default().with_logger(Some(logger.clone()));
        let ticks = install_clock(&mut pager);
        let snapshots = snapshots(&key);

        request(&mut pager, &handle, &key, &service, 1).unwrap();
        let tail = backend.receiver.lock().unwrap().try_recv().unwrap();
        assert!(matches!(
            &tail.payload,
            Query::SessionHistoryPage { session, before, anchor, .. }
                if session == &key && before.is_none() && anchor.is_none()
        ));
        assert!(tail.completion.begin_execution().unwrap());
        tail.completion
            .complete(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
                &key,
                &service,
                1,
                "view",
                vec![entry("one", Some("zero")), entry("two", Some("one"))],
                Some("SECRET-cursor"),
            )))))
            .unwrap();
        assert!(pager.poll(&key));

        request(&mut pager, &handle, &key, &service, 1).unwrap();
        let older = backend.receiver.lock().unwrap().try_recv().unwrap();
        assert!(matches!(
            &older.payload,
            Query::SessionHistoryPage { session, before, anchor, .. }
                if session == &key && before.as_deref() == Some("SECRET-cursor") && anchor.is_none()
        ));
        assert!(older.completion.begin_execution().unwrap());
        older
            .completion
            .complete(Err(BackendError::new(
                ErrorCode::Busy,
                "SECRET-registry-busy",
            )))
            .unwrap();
        assert!(pager.poll(&key));

        // Repeated demand while a retry is waiting is ignored.
        request(&mut pager, &handle, &key, &service, 1).unwrap();
        assert!(backend.receiver.lock().unwrap().try_recv().is_err());

        ticks.store(150, Ordering::SeqCst);
        assert_eq!(
            pager.advance_retries(1, 1, Some(&handle), &snapshots),
            vec![key.clone()]
        );
        let retried = backend.receiver.lock().unwrap().try_recv().unwrap();
        assert!(matches!(
            &retried.payload,
            Query::SessionHistoryPage { session, before, anchor, .. }
                if session == &key && before.as_deref() == Some("SECRET-cursor") && anchor.is_none()
        ));
        assert!(retried.completion.begin_execution().unwrap());
        // A retry is already in flight, so the same tick cannot admit it again.
        assert!(
            pager
                .advance_retries(1, 1, Some(&handle), &snapshots)
                .is_empty()
        );
        retried
            .completion
            .complete(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
                &key,
                &service,
                1,
                "view",
                vec![entry("zero", None), entry("one", Some("zero"))],
                None,
            )))))
            .unwrap();
        assert!(pager.poll(&key));
        let session = pager.sessions.get(&key).unwrap();
        let ids = session
            .entries
            .iter()
            .map(|entry| entry.meta.id.as_deref().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ids, vec!["zero", "one", "two"]);
        assert_eq!(session.pages, 2);
        assert!(backend.receiver.lock().unwrap().try_recv().is_err());

        let (json, _) = finish(guard, &logger);
        let requested = records(&json, "ui.history.page.requested");
        assert_eq!(requested.len(), 3);
        assert_eq!(requested[0]["fields"]["retry"], false);
        assert_eq!(requested[1]["fields"]["retry"], false);
        assert_eq!(requested[2]["fields"]["retry"], true);
        assert_eq!(records(&json, "ui.history.page.installed").len(), 2);
        assert_eq!(records(&json, "ui.history.page.failed").len(), 0);
    }

    #[test]
    fn a_changed_retry_scope_discards_the_waiting_episode_without_an_error() {
        let (_root, guard, logger) = test_logger();
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default().with_logger(Some(logger.clone()));
        let ticks = install_clock(&mut pager);
        let valid = snapshots(&key);

        let wait = |pager: &mut HistoryPager, generation: u64| {
            pager
                .request(&handle, &service, &valid[&key], generation, false)
                .unwrap();
            backend.answer(Err(BackendError::new(ErrorCode::Busy, "SECRET-wait-busy")));
            assert!(pager.poll(&key));
            assert!(matches!(
                pager.sessions.get(&key).unwrap().read,
                ReadState::Waiting { .. }
            ));
        };

        wait(&mut pager, 1);
        ticks.store(150, Ordering::SeqCst);
        assert_eq!(
            pager.advance_retries(2, 2, Some(&handle), &valid),
            vec![key.clone()]
        );
        assert!(matches!(
            pager.sessions.get(&key).unwrap().read,
            ReadState::Idle
        ));
        assert_eq!(pager.view(&key).unwrap().error, None);
        assert!(backend.receiver.lock().unwrap().try_recv().is_err());

        wait(&mut pager, 2);
        let other_service = ServiceId {
            epoch: 2,
            ..service.clone()
        };
        let other_backend = TestBackend::start(&other_service);
        let other_handle: BackendHandle = other_backend.clone();
        assert_eq!(
            pager.advance_retries(2, 2, Some(&other_handle), &valid),
            vec![key.clone()]
        );
        assert!(matches!(
            pager.sessions.get(&key).unwrap().read,
            ReadState::Idle
        ));
        assert_eq!(pager.view(&key).unwrap().error, None);

        wait(&mut pager, 2);
        let mut snapshot = crate::controller::drafts::composer::test_snapshot(&key);
        snapshot.opening.as_mut().unwrap().incarnation = 2;
        let wrong_incarnation = HashMap::from([(key.clone(), Arc::new(snapshot))]);
        assert_eq!(
            pager.advance_retries(2, 2, Some(&handle), &wrong_incarnation),
            vec![key.clone()]
        );
        assert!(matches!(
            pager.sessions.get(&key).unwrap().read,
            ReadState::Idle
        ));
        assert_eq!(pager.view(&key).unwrap().error, None);

        wait(&mut pager, 2);
        assert_eq!(
            pager.advance_retries(2, 3, Some(&handle), &valid),
            vec![key.clone()]
        );
        assert!(matches!(
            pager.sessions.get(&key).unwrap().read,
            ReadState::Idle
        ));
        assert!(backend.receiver.lock().unwrap().try_recv().is_err());

        let (json, text) = finish(guard, &logger);
        assert!(!json.contains("SECRET"));
        assert!(!text.contains("SECRET"));
        assert_eq!(records(&json, "ui.history.page.failed").len(), 0);
    }

    #[test]
    fn jump_latest_cancels_a_waiting_retry() {
        assert_return_to_latest_cancels_waiting_retry(Navigation::JumpLatest);
    }

    #[test]
    fn resuming_follow_cancels_a_waiting_retry() {
        assert_return_to_latest_cancels_waiting_retry(Navigation::Follow(true));
    }

    fn assert_return_to_latest_cancels_waiting_retry(action: Navigation) {
        let (_root, guard, logger) = test_logger();
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default().with_logger(Some(logger.clone()));
        let ticks = install_clock(&mut pager);
        let snapshots = snapshots(&key);

        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Err(BackendError::new(
            ErrorCode::QueueFull,
            "SECRET-queue-full",
        )));
        assert!(pager.poll(&key));

        assert!(
            pager
                .navigate(
                    &key,
                    NavigationIntent {
                        namespace: 0,
                        sequence: 1,
                        action: Navigation::Follow(false),
                    },
                )
                .unwrap()
        );
        assert!(pager.view(&key).unwrap().loading);
        assert!(
            pager
                .navigate(
                    &key,
                    NavigationIntent {
                        namespace: 0,
                        sequence: 2,
                        action,
                    },
                )
                .unwrap()
        );
        ticks.store(150, Ordering::SeqCst);
        assert!(
            pager
                .advance_retries(1, 1, Some(&handle), &snapshots)
                .is_empty()
        );
        let view = pager.view(&key).unwrap();
        assert!(!view.loading);
        assert_eq!(view.pages, 0);
        assert_eq!(view.error, None);
        assert!(backend.receiver.lock().unwrap().try_recv().is_err());

        let (json, _) = finish(guard, &logger);
        assert_eq!(records(&json, "ui.history.page.requested").len(), 1);
        assert_eq!(records(&json, "ui.history.page.failed").len(), 0);
    }

    #[test]
    fn non_retriable_and_unexpected_results_are_terminal() {
        let (_root, guard, logger) = test_logger();
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default().with_logger(Some(logger.clone()));
        let ticks = install_clock(&mut pager);
        let snapshots = snapshots(&key);

        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Err(BackendError::new(
            ErrorCode::ReadFailed,
            "SECRET-read-failed",
        )));
        assert!(pager.poll(&key));
        assert_eq!(pager.view(&key).unwrap().error, Some(ErrorCode::ReadFailed));
        ticks.store(150, Ordering::SeqCst);
        assert!(
            pager
                .advance_retries(1, 1, Some(&handle), &snapshots)
                .is_empty()
        );
        assert!(backend.receiver.lock().unwrap().try_recv().is_err());

        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Ok(QueryResult::Sessions(Vec::new())));
        assert!(pager.poll(&key));
        assert_eq!(pager.view(&key).unwrap().error, Some(ErrorCode::ReadFailed));
        assert!(
            pager
                .advance_retries(1, 1, Some(&handle), &snapshots)
                .is_empty()
        );
        assert!(backend.receiver.lock().unwrap().try_recv().is_err());

        let (json, _) = finish(guard, &logger);
        assert_eq!(records(&json, "ui.history.page.requested").len(), 2);
        let failed = records(&json, "ui.history.page.failed");
        assert_eq!(failed.len(), 2);
        assert_eq!(failed[0]["fields"]["stage"], "poll");
        assert_eq!(failed[1]["fields"]["stage"], "unexpected_result");
    }

    #[test]
    fn one_dispatch_admits_at_most_four_due_retries() {
        let (_root, guard, logger) = test_logger();
        let (service, base) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default().with_logger(Some(logger.clone()));
        let ticks = install_clock(&mut pager);
        let keys = (0..6)
            .map(|index| SessionKey {
                workspace: base.workspace.clone(),
                session: SessionId(format!("session-{index}")),
            })
            .collect::<Vec<_>>();
        let snapshots = keys
            .iter()
            .map(|key| (key.clone(), Arc::new(paging_snapshot(key))))
            .collect::<HashMap<_, _>>();

        backend.refuse_with(ErrorCode::QueueFull);
        for key in &keys {
            pager
                .request(&handle, &service, &snapshots[key], 1, false)
                .unwrap();
        }
        backend.refuse(false);
        ticks.store(150, Ordering::SeqCst);
        assert_eq!(
            pager.advance_retries(1, 1, Some(&handle), &snapshots).len(),
            4
        );
        assert_eq!(
            pager.advance_retries(1, 1, Some(&handle), &snapshots).len(),
            2
        );
        assert!(
            pager
                .advance_retries(1, 1, Some(&handle), &snapshots)
                .is_empty()
        );
        for key in &keys {
            assert!(pager.view(key).unwrap().loading);
            assert_eq!(pager.view(key).unwrap().error, None);
        }

        let (json, _) = finish(guard, &logger);
        assert_eq!(records(&json, "ui.history.page.requested").len(), 6);
    }

    #[test]
    fn projection_diagnostics_suppress_identical_structure_and_repeat_degradation() {
        let (_root, guard, logger) = test_logger();
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default().with_logger(Some(logger.clone()));

        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service,
            1,
            "view",
            vec![
                entry("zero", None),
                entry("one", Some("zero")),
                // The later leaf has no proven overlap with the previous reading.
                entry("missing", Some("absent")),
            ],
            None,
        )))));
        assert!(pager.poll(&key));

        let mut snapshot = crate::controller::drafts::composer::test_snapshot(&key);
        snapshot.reading_window = Some(octarium_api::snapshots::ReadingWindow {
            timeline_start: 0,
            omitted_entries: 3,
        });
        snapshot.conversation.leaf_id = Some("one".into());
        pager.project(&key, &service, &snapshot).unwrap();
        pager.project(&key, &service, &snapshot).unwrap();
        snapshot.transcript.stream = snapshot.transcript.stream.saturating_add(1);
        pager.project(&key, &service, &snapshot).unwrap();

        snapshot.conversation.leaf_id = Some("missing".into());
        pager.project(&key, &service, &snapshot).unwrap();
        pager.project(&key, &service, &snapshot).unwrap();

        let namespace = pager.sessions.get(&key).unwrap().namespace;
        assert!(
            pager
                .navigate(
                    &key,
                    NavigationIntent {
                        namespace,
                        sequence: 10,
                        action: Navigation::JumpLatest,
                    },
                )
                .unwrap()
        );
        assert!(
            pager
                .navigate(
                    &key,
                    NavigationIntent {
                        namespace,
                        sequence: 11,
                        action: Navigation::Follow(false),
                    },
                )
                .unwrap()
        );
        assert!(
            pager
                .navigate(
                    &key,
                    NavigationIntent {
                        namespace,
                        sequence: 12,
                        action: Navigation::Follow(false),
                    },
                )
                .unwrap()
        );
        assert!(
            pager
                .navigate(
                    &key,
                    NavigationIntent {
                        namespace,
                        sequence: 13,
                        action: Navigation::Follow(true),
                    },
                )
                .unwrap()
        );

        let (json, text) = finish(guard, &logger);
        assert!(!json.contains("SECRET"));
        assert!(!text.contains("SECRET"));

        let projected = records(&json, "ui.message_window.projected");
        assert_eq!(
            projected.len(),
            1,
            "a degraded candidate is withheld instead of published"
        );
        assert!(projected.iter().all(|record| record["level"] == "DEBUG"));
        assert_eq!(projected[0]["fields"]["pages"], 1);
        assert_eq!(projected[0]["fields"]["entries"], 3);
        assert_eq!(projected[0]["fields"]["join"], "joined");
        assert_eq!(projected[0]["fields"]["missing"], false);
        assert!(
            records(&json, "ui.message_window.join_degraded").is_empty(),
            "a withheld candidate is not published as a degraded join"
        );

        let jump = records(&json, "ui.message_window.jump_latest");
        assert_eq!(jump.len(), 1);
        assert_eq!(jump[0]["level"], "INFO");
        assert_eq!(jump[0]["fields"]["sequence"], 10);
        assert_eq!(jump[0]["fields"]["namespace"], namespace);
        assert_eq!(jump[0]["fields"]["pages"], 1);
        assert_eq!(jump[0]["fields"]["entries"], 3);

        let follow = records(&json, "ui.message_window.follow_changed");
        assert_eq!(follow.len(), 2);
        assert!(follow.iter().all(|record| record["level"] == "DEBUG"));
        assert_eq!(follow[0]["fields"]["following"], false);
        assert_eq!(follow[0]["fields"]["sequence"], 11);
        assert_eq!(follow[1]["fields"]["following"], true);
        assert_eq!(follow[1]["fields"]["sequence"], 13);
    }

    type RowSignature = (
        u64,
        String,
        String,
        String,
        String,
        bool,
        usize,
        Vec<(u64, u64)>,
    );

    #[derive(Debug, PartialEq)]
    struct ParityState {
        rows: Vec<RowSignature>,
        namespace: u64,
        pages: u64,
        entries: usize,
        navigation: NavigationView,
        navigation_sequence: u64,
    }

    fn row_signature(rows: &[TranscriptRow]) -> Vec<RowSignature> {
        let base = rows.first().map_or(0, |row| row.id.namespace());
        rows.iter()
            .map(|row| {
                let id = format!("{:?}", row.id);
                let display = id
                    .split_once(", ")
                    .map_or(id.as_str(), |(_, display)| display)
                    .to_owned();
                let sources = row
                    .sources
                    .iter()
                    .map(|&(source, occurrence)| (source.saturating_sub(base), occurrence))
                    .collect();
                (
                    row.id.namespace().saturating_sub(base),
                    display,
                    row.title.clone(),
                    row.summary.clone(),
                    row.accessibility_label.clone(),
                    row.error,
                    row.sections.len(),
                    sources,
                )
            })
            .collect()
    }

    fn run_parity_flow(
        pager: &mut HistoryPager,
        backend: &TestBackend,
        handle: &BackendHandle,
        service: &ServiceId,
        key: &SessionKey,
    ) -> ParityState {
        request(pager, handle, key, service, 1).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            key,
            service,
            1,
            "view",
            vec![entry("one", Some("zero")), entry("two", Some("one"))],
            Some("SECRET-cursor"),
        )))));
        assert!(pager.poll(key));

        request(pager, handle, key, service, 1).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            key,
            service,
            1,
            "view",
            vec![entry("zero", None)],
            None,
        )))));
        assert!(pager.poll(key));

        let mut snapshot = crate::controller::drafts::composer::test_snapshot(key);
        snapshot.reading_window = Some(octarium_api::snapshots::ReadingWindow {
            timeline_start: 0,
            omitted_entries: 3,
        });
        snapshot.conversation.leaf_id = Some("two".into());
        let (rows, _) = pager.project(key, service, &snapshot).unwrap();
        let before_jump = row_signature(&rows);

        let namespace = pager.sessions.get(key).unwrap().namespace;
        assert!(
            pager
                .navigate(
                    key,
                    NavigationIntent {
                        namespace,
                        sequence: 10,
                        action: Navigation::JumpLatest,
                    },
                )
                .unwrap()
        );
        assert!(
            pager
                .navigate(
                    key,
                    NavigationIntent {
                        namespace,
                        sequence: 11,
                        action: Navigation::Follow(false),
                    },
                )
                .unwrap()
        );
        assert!(
            pager
                .navigate(
                    key,
                    NavigationIntent {
                        namespace,
                        sequence: 12,
                        action: Navigation::Follow(true),
                    },
                )
                .unwrap()
        );

        request(pager, handle, key, service, 1).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            key,
            service,
            1,
            "view",
            vec![
                entry("zero", None),
                entry("one", Some("zero")),
                entry("two", Some("one")),
            ],
            None,
        )))));
        assert!(pager.poll(key));
        let (rows, _) = pager.project(key, service, &snapshot).unwrap();
        assert_eq!(before_jump, row_signature(&rows));

        let session = pager.sessions.get(key).unwrap();
        let base = rows.first().map_or(0, |row| row.id.namespace());
        ParityState {
            rows: row_signature(&rows),
            namespace: session.namespace.saturating_sub(base),
            pages: session.pages,
            entries: session.entries.len(),
            navigation: session.navigation,
            navigation_sequence: session.navigation_sequence,
        }
    }

    #[test]
    fn absent_and_filtered_off_loggers_leave_rows_and_navigation_identical() {
        let (_root, guard, logger) =
            test_logger_with_filter("octarium=debug,octarium::ui::history=off");
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();

        let mut absent = HistoryPager::default();
        let absent_state = run_parity_flow(&mut absent, &backend, &handle, &service, &key);

        let mut filtered = HistoryPager::default().with_logger(Some(logger.clone()));
        let filtered_state = run_parity_flow(&mut filtered, &backend, &handle, &service, &key);
        assert_eq!(absent_state, filtered_state);

        let (json, text) = finish(guard, &logger);
        assert!(
            !json.trim().is_empty(),
            "filtered logger still wrote framework events"
        );
        assert!(!json.contains("SECRET"));
        assert!(!text.contains("SECRET"));
        assert!(
            json.lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .all(|record| record["target"] != TARGET)
        );
    }

    #[test]
    fn following_reader_never_shrinks_the_window_it_is_showing() {
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default();
        let _ticks = install_clock(&mut pager);

        let windowed = |leaf: &str, parent: &str, start: u64| {
            let mut snapshot = paging_snapshot(&key);
            snapshot.reading_window = Some(octarium_api::snapshots::ReadingWindow {
                timeline_start: start,
                omitted_entries: start,
            });
            let tail = entry(leaf, Some(parent));
            let SessionEntryKind::Message(message) = tail.kind else {
                unreachable!();
            };
            snapshot.conversation.timeline =
                vec![octarium_domain::TimelineItem::HistoryMessage(message)];
            snapshot.conversation.history_entries = vec![tail.meta];
            snapshot.conversation.leaf_id = Some(leaf.into());
            snapshot
        };

        let tail = windowed("three", "two", 2);
        pager.project(&key, &service, &tail).unwrap();

        // A short pane fills upward once. The page proves its path to the live leaf.
        pager.request(&handle, &service, &tail, 1, false).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service,
            1,
            "v1",
            vec![entry("one", None), entry("two", Some("one"))],
            Some("older"),
        )))));
        assert!(pager.poll(&key));
        let (rows, _) = pager.project(&key, &service, &tail).unwrap();
        assert_eq!(rows.len(), 3, "a proven fill keeps the pane filled");
        assert_eq!(pager.view(&key).unwrap().pages, 1);

        // Once the live window slides past the retained page the fill can no longer
        // be proven. Following releases it and shows the live leaf; it is not
        // re-read, so the reader never watches history churn behind the stream.
        let slid = windowed("four", "three", 3);
        let (rows, _) = pager.project(&key, &service, &slid).unwrap();
        assert_eq!(
            rows.len(),
            4,
            "the new tail appends; nothing the reader saw is dropped"
        );
        let view = pager.view(&key).unwrap();
        assert_eq!(view.pages, 1);
        assert!(!view.has_newer);
        assert!(
            !pager.sessions.get(&key).unwrap().entries.is_empty(),
            "the proven window is kept, not dropped"
        );
        assert!(
            pager
                .advance_retries(
                    1,
                    1,
                    Some(&handle),
                    &HashMap::from([(key.clone(), Arc::new(slid))])
                )
                .is_empty(),
            "a released fill is not re-admitted in the background"
        );
    }

    #[test]
    fn each_completed_stream_item_never_reads_or_unloads_the_live_window() {
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default();
        let _ticks = install_clock(&mut pager);

        // The pane was shorter than its viewport once, so the old autofill admitted
        // an upward page. That install is what used to be re-fetched forever.
        let mut first = paging_snapshot(&key);
        first.reading_window = Some(octarium_api::snapshots::ReadingWindow {
            timeline_start: 1,
            omitted_entries: 1,
        });
        let opening = entry("pane-fill", None);
        let SessionEntryKind::Message(opening_message) = opening.kind else {
            unreachable!();
        };
        first.conversation.timeline = vec![octarium_domain::TimelineItem::HistoryMessage(
            opening_message,
        )];
        first.conversation.history_entries = vec![opening.meta];
        first.conversation.leaf_id = Some("pane-fill".into());
        pager.project(&key, &service, &first).unwrap();
        pager.request(&handle, &service, &first, 1, false).unwrap();
        backend.answer(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
            &key,
            &service,
            1,
            "v1",
            vec![entry("pane-fill", None)],
            None,
        )))));
        assert!(pager.poll(&key));

        // One publish per completed stream item: the leaf advances and the live
        // window's lower edge slides with it. None of them may admit a read, seed a
        // newer anchor, or replace the item the reader is watching.
        let mut parent: Option<String> = Some("pane-fill".into());
        for index in 0..24u32 {
            let id = format!("item-{index}");
            let mut snapshot = paging_snapshot(&key);
            snapshot.reading_window = Some(octarium_api::snapshots::ReadingWindow {
                timeline_start: 1 + u64::from(index),
                omitted_entries: 1 + u64::from(index),
            });
            let item = entry(&id, parent.as_deref());
            let SessionEntryKind::Message(message) = item.kind else {
                unreachable!();
            };
            snapshot.conversation.timeline =
                vec![octarium_domain::TimelineItem::HistoryMessage(message)];
            snapshot.conversation.history_entries = vec![item.meta];
            snapshot.conversation.leaf_id = Some(id.clone());

            let (rows, _) = pager.project(&key, &service, &snapshot).unwrap();
            assert!(
                !rows.is_empty(),
                "item {index}: the live item is never unloaded"
            );
            let view = pager.view(&key).unwrap();
            assert!(!view.has_newer, "item {index}: nothing newer to fetch");
            assert!(
                pager
                    .advance_retries(
                        1,
                        1,
                        Some(&handle),
                        &HashMap::from([(key.clone(), Arc::new(snapshot))])
                    )
                    .is_empty(),
                "item {index}: no background read"
            );
            assert!(
                backend.receiver.lock().unwrap().try_recv().is_err(),
                "item {index}: history must stay quiet while streaming"
            );
            parent = Some(id);
        }

        assert_eq!(
            pager.view(&key).unwrap().pages,
            1,
            "a lapsed proof keeps the window instead of re-reading it"
        );
    }

    #[test]
    fn a_reconnected_service_repaints_the_live_window_instead_of_parking() {
        let (service, key) = identity();
        let mut pager = HistoryPager::default();

        let mut tail = paging_snapshot(&key);
        tail.reading_window = Some(octarium_api::snapshots::ReadingWindow {
            timeline_start: 2,
            omitted_entries: 2,
        });
        let leaf = entry("three", Some("two"));
        let SessionEntryKind::Message(message) = leaf.kind else {
            unreachable!();
        };
        tail.conversation.timeline = vec![octarium_domain::TimelineItem::HistoryMessage(message)];
        tail.conversation.history_entries = vec![leaf.meta];
        tail.conversation.leaf_id = Some("three".into());

        pager.project(&key, &service, &tail).unwrap();
        assert!(pager.parked(&key, &service).is_some());

        // The daemon restarted and re-adopted the workspace: the same native session
        // now publishes under a new service epoch. The old lane can never be
        // projected again, so it must be replaced rather than parking the pane.
        let restarted = ServiceId {
            backend: service.backend.clone(),
            epoch: 2,
        };
        let (rows, namespace) = pager
            .project(&key, &restarted, &tail)
            .expect("a reconnected service still paints its live window");
        assert_eq!(rows.len(), 1, "the live leaf is displayed");
        assert_ne!(namespace, 0);
        assert!(pager.parked(&key, &restarted).is_some());
        assert!(pager.parked(&key, &service).is_none());
        let view = pager.view(&key).unwrap();
        assert_eq!(view.pages, 0);
        assert!(!view.has_newer);
        assert!(
            view.has_older,
            "a windowed tail can still page older history"
        );
    }

    #[test]
    fn a_sliding_publication_without_overlap_reports_gap_until_overlap_returns() {
        let (service, key) = identity();
        let mut pager = HistoryPager::default();
        let mut lane = super::super::PagedSession::new(key.clone(), service.clone(), 1, 7);
        lane.navigation.following = false;
        lane.apply_page(page(
            &key,
            &service,
            1,
            "v1",
            vec![entry("one", None), entry("two", Some("one"))],
            Some("older"),
        ))
        .unwrap();
        lane.navigation.following = true;
        pager.sessions.insert(key.clone(), lane);

        let mut tail = paging_snapshot(&key);
        tail.reading_window = Some(octarium_api::snapshots::ReadingWindow {
            timeline_start: 2,
            omitted_entries: 2,
        });
        let three = entry("three", Some("two"));
        let SessionEntryKind::Message(message) = three.kind else {
            unreachable!();
        };
        tail.conversation.timeline = vec![octarium_domain::TimelineItem::HistoryMessage(message)];
        tail.conversation.history_entries = vec![three.meta];
        tail.conversation.leaf_id = Some("three".into());
        let (rows, _) = pager.project(&key, &service, &tail).unwrap();
        assert_eq!(rows.len(), 3, "retained and latest items remain readable");
        assert_eq!(pager.sessions[&key].join, HistoryJoin::Invalid);
        assert_eq!(pager.sessions[&key].entries.len(), 2);

        // A subsequent suffix can move on even while the retained boundary is
        // unchanged. An absent overlap must not turn into a healthy join.
        let four = entry("four", Some("three"));
        let SessionEntryKind::Message(message) = &four.kind else {
            unreachable!();
        };
        let mut next = tail.clone();
        next.transcript.sources += 1;
        next.reading_window.as_mut().unwrap().timeline_start += 1;
        next.conversation.timeline = vec![octarium_domain::TimelineItem::HistoryMessage(
            message.clone(),
        )];
        next.conversation.history_entries = vec![four.meta.clone()];
        next.conversation.leaf_id = Some("four".into());
        pager.project(&key, &service, &next).unwrap();
        assert_eq!(pager.sessions[&key].join, HistoryJoin::Invalid);

        // A stream-only publication carries no committed overlap. It must not
        // clear the gap, even for adapters whose live stream has no history IDs.
        let mut streaming_only = next.clone();
        streaming_only.transcript.sources += 1;
        streaming_only.conversation.timeline.clear();
        streaming_only.conversation.history_entries.clear();
        pager.project(&key, &service, &streaming_only).unwrap();
        assert_eq!(pager.sessions[&key].join, HistoryJoin::Invalid);
        assert_eq!(pager.sessions[&key].entries.len(), 2);

        // A publication that includes the retained boundary can heal the gap.
        let proof = [entry("two", Some("one")), entry("three", Some("two")), four];
        next.transcript.sources = streaming_only.transcript.sources + 1;
        next.conversation.timeline = proof
            .iter()
            .map(|entry| {
                let SessionEntryKind::Message(message) = &entry.kind else {
                    unreachable!()
                };
                octarium_domain::TimelineItem::HistoryMessage(message.clone())
            })
            .collect();
        next.conversation.history_entries = proof.iter().map(|entry| entry.meta.clone()).collect();
        let (rows, _) = pager.project(&key, &service, &next).unwrap();
        assert_eq!(
            pager.sessions[&key].join,
            HistoryJoin::Joined { missing: false }
        );
        let actual: Vec<_> = rows
            .iter()
            .map(|row| {
                let rendered = format!("{row:?}");
                ["one", "two", "three", "four"]
                    .into_iter()
                    .find(|id| rendered.contains(&format!("SECRET-body-{id}")))
                    .expect("rendered fixture body")
            })
            .collect();
        assert_eq!(actual, ["one", "two", "three", "four"]);
    }

    #[test]
    fn a_pending_history_message_cannot_advance_the_confirmed_tail() {
        for compact in [false, true] {
            let (service, key) = identity();
            let mut pager = HistoryPager::default();
            let mut snapshot = paging_snapshot(&key);
            let records = [
                entry("one", None),
                entry("two", Some("one")),
                entry("three", Some("two")),
            ];
            for record in &records {
                let SessionEntryKind::Message(message) = &record.kind else {
                    unreachable!();
                };
                snapshot
                    .conversation
                    .timeline
                    .push(octarium_domain::TimelineItem::HistoryMessage(
                        message.clone(),
                    ));
                snapshot
                    .conversation
                    .history_entries
                    .push(record.meta.clone());
            }
            snapshot.conversation.leaf_id = Some("three".into());
            snapshot
                .conversation
                .pending_history_updates
                .push(records[1].clone());
            let observed = if compact {
                snapshot.windowed(3)
            } else {
                snapshot.clone()
            };
            let (rows, _) = pager.project(&key, &service, &observed).unwrap();
            assert!(
                format!("{rows:?}").contains("SECRET-body-two"),
                "live display remains available"
            );
            let confirmed = || ["one", "two", "three"];
            let ids = |pager: &HistoryPager| {
                pager.sessions[&key]
                    .entries
                    .iter()
                    .map(|record| record.meta.id.clone().unwrap())
                    .collect::<Vec<_>>()
            };
            assert_eq!(ids(&pager), ["one"]);
            snapshot.conversation.pending_history_updates.clear();
            snapshot.transcript.sources += 1;
            pager.project(&key, &service, &snapshot).unwrap();
            assert_eq!(ids(&pager), confirmed());
        }
    }

    #[test]
    fn a_coalesced_long_transcript_never_reports_the_two_visible_ranges_as_continuous() {
        let (service, key) = identity();
        let mut pager = HistoryPager::default();
        let entries: Vec<_> = (0..=360)
            .map(|index| {
                let id = format!("msg-{index:03}");
                let parent = (index > 0).then(|| format!("msg-{:03}", index - 1));
                entry(&id, parent.as_deref())
            })
            .collect();
        let snapshot =
            |end: usize| {
                let mut snapshot = paging_snapshot(&key);
                snapshot.transcript.sources = end as u64 + 1;
                for entry in &entries[..=end] {
                    let SessionEntryKind::Message(message) = &entry.kind else {
                        unreachable!();
                    };
                    snapshot.conversation.timeline.push(
                        octarium_domain::TimelineItem::HistoryMessage(message.clone()),
                    );
                    snapshot
                        .conversation
                        .history_entries
                        .push(entry.meta.clone());
                }
                snapshot.conversation.leaf_id = entries[end].meta.id.clone();
                snapshot.windowed(120)
            };
        pager.project(&key, &service, &snapshot(119)).unwrap();
        pager.project(&key, &service, &snapshot(239)).unwrap();
        for end in 240..360 {
            pager.project(&key, &service, &snapshot(end)).unwrap();
        }
        let (rows, _) = pager.project(&key, &service, &snapshot(360)).unwrap();
        assert_eq!(pager.sessions[&key].join, HistoryJoin::Invalid);
        assert_eq!(pager.sessions[&key].entries.len(), 120);
        let rendered = format!("{rows:?}");
        for id in ["000", "119", "241", "360"] {
            assert!(rendered.contains(&format!("SECRET-body-msg-{id}")));
        }
        assert!(!rendered.contains("SECRET-body-msg-120"));
    }

    #[test]
    fn detached_history_recovers_the_exact_missing_ids_only_from_one_verified_view() {
        use octarium_domain::session::history::{CanonicalEntryKind, HistoryPageContinuity};

        for (certified, fault) in [
            (true, ""),
            (true, "uncertified sidechain"),
            (true, "changed view"),
            (true, "retry after append"),
            (true, "watermark advanced"),
            (true, "watermark branched"),
            (true, "source reset"),
            (true, "stale generation"),
            (true, "missing link"),
            (true, "duplicate"),
            (true, "scan budget"),
            (true, "uncertified link"),
            (false, "uncertified page"),
        ] {
            let succeeds = matches!(
                fault,
                "" | "retry after append" | "uncertified sidechain" | "watermark advanced"
            );
            let (service, key) = identity();
            let backend = TestBackend::start(&service);
            let handle: BackendHandle = backend.clone();
            let mut pager = HistoryPager::default();
            let ticks = install_clock(&mut pager);
            let mut records: Vec<_> = (0..=361)
                .map(|n| {
                    let id = format!("msg-{n:03}");
                    let parent = (n > 0).then(|| format!("msg-{:03}", n - 1));
                    let mut record = entry(&id, parent.as_deref());
                    record.meta.canonical_kind = CanonicalEntryKind::Message;
                    record
                })
                .collect();
            // A record which must be followed for proof but must not add a row.
            records[150].kind = SessionEntryKind::Usage;
            records[150].meta.canonical_kind = CanonicalEntryKind::Other;
            let snapshot = |end: usize| {
                let mut snapshot = paging_snapshot(&key);
                snapshot.transcript.sources = end as u64 + 1;
                for record in &records[..=end] {
                    if let SessionEntryKind::Message(message) = &record.kind {
                        snapshot.conversation.timeline.push(
                            octarium_domain::TimelineItem::HistoryMessage(message.clone()),
                        );
                    }
                    snapshot
                        .conversation
                        .history_entries
                        .push(record.meta.clone());
                }
                snapshot.conversation.leaf_id = records[end].meta.id.clone();
                snapshot.read_state.latest = Some(octarium_api::MessageKey {
                    session: key.clone(),
                    source_epoch: 1,
                    native_session: key.session.clone(),
                    entry_id: format!("msg-{end:03}"),
                });
                snapshot.windowed(120)
            };
            pager.project(&key, &service, &snapshot(119)).unwrap();
            let mut detail = snapshot(360);
            pager.project(&key, &service, &detail).unwrap();
            assert_eq!(pager.join(&key), Some(HistoryJoin::Invalid));
            let details = HashMap::from([(key.clone(), Arc::new(detail.clone()))]);
            let respond = |query_check: &dyn Fn(&Query) -> bool, min, max, cursor, view| {
                let admitted = backend.receiver.lock().unwrap().try_recv().unwrap();
                assert!(query_check(&admitted.payload), "{:?}", admitted.payload);
                let mut result = page(&key, &service, 1, view, records[min..=max].to_vec(), cursor);
                let mut mask = vec![true; result.entries.len()];
                if min == 119 {
                    match fault {
                        "missing link" => {
                            result.entries.remove(10);
                            mask.pop();
                        }
                        "duplicate" => {
                            result.entries.insert(10, result.entries[10].clone());
                            mask.push(true);
                        }
                        "scan budget" => {
                            result.scanned_bytes = 65 * 1024 * 1024;
                        }
                        "uncertified link" => {
                            mask[10] = false;
                        }
                        "uncertified sidechain" => {
                            let sidechain = entry("sidechain-only", Some("msg-120"));
                            result.entries.insert(10, sidechain);
                            mask.insert(10, false);
                        }
                        _ => {}
                    }
                }
                result.continuity = certified.then(|| HistoryPageContinuity::from_mask(&mask));
                assert!(admitted.completion.begin_execution().unwrap());
                admitted
                    .completion
                    .complete(Ok(QueryResult::SessionHistoryPage(Arc::new(result))))
                    .unwrap();
            };
            pager.advance_retries(1, 1, Some(&handle), &details);
            respond(
                &|query| matches!(query, Query::SessionHistoryAround { target } if target.entry_id == "msg-360"),
                240,
                360,
                Some("older"),
                "view-a",
            );
            assert!(!pager.poll_current(&key, 1));
            assert_eq!(
                pager.sessions[&key].entries.len(),
                120,
                "unverified pages must not be installed"
            );
            pager.advance_retries(1, 1, Some(&handle), &details);
            if fault == "retry after append" {
                backend.answer(Err(BackendError::new(
                    ErrorCode::HistoryResetRequired,
                    "source grew after the first page",
                )));
                assert!(!pager.poll_current(&key, 1));
                pager.advance_retries(1, 1, Some(&handle), &details);
                assert!(backend.receiver.lock().unwrap().try_recv().is_err());
                ticks.store(150, Ordering::SeqCst);
                pager.advance_retries(1, 1, Some(&handle), &details);
                respond(
                    &|query| matches!(query, Query::SessionHistoryAround { target } if target.entry_id == "msg-360"),
                    119,
                    360,
                    None,
                    "fresh-view",
                );
                assert!(pager.poll_current(&key, 1));
            } else if certified {
                respond(
                    &|query| matches!(query, Query::SessionHistoryPage { before: Some(cursor), .. } if cursor == "older"),
                    119,
                    239,
                    None,
                    if fault == "changed view" {
                        "view-b"
                    } else {
                        "view-a"
                    },
                );
                let generation = if fault == "stale generation" { 2 } else { 1 };
                assert_eq!(
                    pager.poll_current(&key, generation),
                    succeeds || matches!(fault, "source reset" | "watermark branched"),
                    "{fault}"
                );
            } else {
                assert!(backend.receiver.lock().unwrap().try_recv().is_err());
            }
            if fault == "source reset" {
                // A read verified against the old source must not be installed
                // even when the replacement has exactly the same visible IDs.
                detail.read_state.latest.as_mut().unwrap().source_epoch += 1;
            }
            let end = if matches!(fault, "watermark advanced" | "watermark branched") {
                detail = snapshot(361);
                if fault == "watermark branched" {
                    detail
                        .conversation
                        .history_entries
                        .last_mut()
                        .unwrap()
                        .parent_id = Some("other-branch".into());
                }
                361
            } else {
                360
            };
            let (rows, _) = pager.project(&key, &service, &detail).unwrap();
            if succeeds {
                let ids: Vec<_> = pager.sessions[&key]
                    .entries
                    .iter()
                    .map(|record| record.meta.id.as_deref().unwrap())
                    .collect();
                assert_eq!(
                    ids,
                    (0..=end).map(|n| format!("msg-{n:03}")).collect::<Vec<_>>()
                );
                assert!(matches!(pager.join(&key), Some(HistoryJoin::Joined { .. })));
                let rendered = format!("{rows:?}");
                assert!(rendered.contains("SECRET-body-msg-120"));
                assert!(rendered.contains("SECRET-body-msg-240"));
                assert!(!rendered.contains("SECRET-body-msg-150"));
            } else {
                assert_eq!(pager.join(&key), Some(HistoryJoin::Invalid));
                assert_eq!(pager.sessions[&key].entries.len(), 120);
            }
        }
    }

    #[test]
    fn a_source_without_a_page_port_retires_the_demand_instead_of_a_retry() {
        let (_root, guard, logger) = test_logger();
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default().with_logger(Some(logger.clone()));

        // An ACP-shaped source imports its history through the runtime and binds
        // no page port, so the page open answers `Unsupported` before any anchor
        // read. That is a capability answer, not a read the reader can retry.
        backend.refuse_with(ErrorCode::Unsupported);
        assert_eq!(
            request(&mut pager, &handle, &key, &service, 1)
                .unwrap_err()
                .code,
            ErrorCode::Unsupported
        );
        let view = pager.view(&key).unwrap();
        assert!(
            !view.has_older,
            "the source cannot page, so no older prefix may be advertised"
        );
        assert_eq!(
            view.error, None,
            "a source without a page port publishes no retryable failure"
        );
        assert!(!view.loading);

        // The reader sits at the first message of a fully imported session: every
        // later demand, explicit retry included, stays retired without a query.
        backend.refuse(false);
        request(&mut pager, &handle, &key, &service, 1).unwrap();
        assert!(pager.pending().is_empty());
        assert!(backend.receiver.lock().unwrap().try_recv().is_err());
        assert!(!pager.view(&key).unwrap().has_older);
        assert_eq!(pager.view(&key).unwrap().error, None);

        let (json, text) = finish(guard, &logger);
        assert!(!json.contains("SECRET"));
        assert!(!text.contains("SECRET"));
        assert_eq!(
            records(&json, "ui.history.page.requested").len(),
            0,
            "a refused open never admits a query"
        );
        let failed = records(&json, "ui.history.page.failed");
        assert_eq!(failed.len(), 1, "the refusal is still one attempted open");
        assert_eq!(failed[0]["fields"]["stage"], "request");
        assert_eq!(failed[0]["fields"]["error_code"], "unsupported");
    }

    #[test]
    fn an_unsupported_page_result_retires_the_lane_without_a_failure() {
        let (_root, guard, logger) = test_logger();
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default().with_logger(Some(logger.clone()));

        request(&mut pager, &handle, &key, &service, 1).unwrap();
        backend.answer(Err(BackendError::new(
            ErrorCode::Unsupported,
            "ACP history binds no page port",
        )));
        assert!(pager.poll_current(&key, 1));

        let view = pager.view(&key).unwrap();
        assert!(!view.loading);
        assert_eq!(view.pages, 0);
        assert!(!view.has_older);
        assert_eq!(view.error, None);
        assert!(matches!(
            pager.sessions.get(&key).unwrap().read,
            ReadState::Idle
        ));

        // A reload of the tail cannot resurrect the retired prefix either.
        request(&mut pager, &handle, &key, &service, 1).unwrap();
        assert!(pager.pending().is_empty());
        assert!(backend.receiver.lock().unwrap().try_recv().is_err());

        let (json, text) = finish(guard, &logger);
        assert!(!json.contains("SECRET"));
        assert!(!text.contains("SECRET"));
        let failed = records(&json, "ui.history.page.failed");
        assert_eq!(
            failed.len(),
            1,
            "the capability answer is recorded once as a refused open"
        );
        assert_eq!(failed[0]["fields"]["stage"], "poll");
        assert_eq!(failed[0]["fields"]["error_code"], "unsupported");
    }

    #[test]
    fn an_unplaceable_initial_tail_anchor_retries_unanchored_once() {
        let (_root, guard, logger) = test_logger();
        let (service, key) = identity();
        let backend = TestBackend::start(&service);
        backend.strict_anchors.store(true, Ordering::SeqCst);
        let handle: BackendHandle = backend.clone();
        let mut pager = HistoryPager::default().with_logger(Some(logger.clone()));

        let mut snapshot = paging_snapshot(&key);
        snapshot.opening.as_mut().unwrap().incarnation = 1;
        let anchor = entry("live-pending", Some("parent"));
        let SessionEntryKind::Message(message) = anchor.kind else {
            unreachable!()
        };
        snapshot.conversation.timeline =
            vec![octarium_domain::TimelineItem::HistoryMessage(message)];
        snapshot.conversation.history_entries = vec![anchor.meta];

        pager
            .request_direction(&handle, &service, &snapshot, 1, HistoryRequest::Tail)
            .unwrap();
        let first = backend.receiver.lock().unwrap().try_recv().unwrap();
        assert!(matches!(
            &first.payload,
            Query::SessionHistoryPage { anchor: Some(anchor), strict_anchor: true, .. }
                if anchor == "live-pending"
        ));
        assert!(first.completion.begin_execution().unwrap());
        first
            .completion
            .complete(Err(BackendError::new(
                ErrorCode::NotFound,
                "anchor is a provisional live entry",
            )))
            .unwrap();
        assert!(pager.poll_current(&key, 1));

        let waiting = pager.view(&key).unwrap();
        assert!(waiting.loading);
        assert_eq!(waiting.error, None);
        assert!(waiting.has_older);

        let snapshots = std::collections::HashMap::from([(key.clone(), Arc::new(snapshot))]);
        assert_eq!(
            pager.advance_retries(1, 1, Some(&handle), &snapshots),
            vec![key.clone()]
        );
        let retry = backend.receiver.lock().unwrap().try_recv().unwrap();
        assert!(matches!(
            &retry.payload,
            Query::SessionHistoryPage {
                anchor: None,
                before: None,
                strict_anchor: false,
                ..
            }
        ));
        assert!(retry.completion.begin_execution().unwrap());
        retry
            .completion
            .complete(Ok(QueryResult::SessionHistoryPage(Arc::new(page(
                &key,
                &service,
                1,
                "saved",
                Vec::new(),
                None,
            )))))
            .unwrap();
        assert!(pager.poll_current(&key, 1));

        let view = pager.view(&key).unwrap();
        assert!(!view.loading);
        assert_eq!(view.error, None);
        assert_eq!(view.pages, 1);
        assert!(!view.has_older);

        let (json, _text) = finish(guard, &logger);
        assert_eq!(
            records(&json, "ui.history.page.failed").len(),
            0,
            "the silent unanchored retry is not a read failure"
        );
    }
}
