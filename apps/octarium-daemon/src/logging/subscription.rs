//! Bounded, pseudonymous subscription observability.
//!
//! Subscription records describe lifecycle and delivery outcomes only. Event
//! bodies, paths, raw errors, cursors and payloads never enter this vocabulary.
//! Updates and count-only queue observations are sampled independently, at
//! most once per second each. A lagged queue gets one final observation before
//! its poller exits, unless that same state was just reported.

use std::time::{Duration, Instant};

use octarium_api::{ServiceId, WorkspaceKey, events::SubscriptionQueueStats};
use octarium_logging::{
    EmitOutcome, EventFields, EventSpec, FieldKind, FieldSpec, IdentityKind, Level, LogContext,
    Logger,
};
use octarium_wire::lifecycle::{WireSubscriptionEventBody, WireSubscriptionMode};

const TARGET: &str = "octarium::daemon::subscription";
const UPDATE_LOG_INTERVAL: Duration = Duration::from_secs(1);
const MODE_LABELS: &[&str] = &["metadata", "workspace_control", "full"];
const UPDATE_KIND_LABELS: &[&str] = &[
    "session_changed",
    "session_updated",
    "session_metadata",
    "session_removed",
    "session_released",
    "registry",
    "terminal_agents",
    "queue_recoveries",
    "other",
];
const RESYNC_REASON_LABELS: &[&str] = &[
    "poll_failed",
    "window_unrepresentable",
    "update_unrepresentable",
    "delivery_lost",
    "hub_lagged",
];

static OPENED: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "daemon.subscription.opened",
    "Subscription opened",
    &[
        FieldSpec::new("mode", FieldKind::Label(MODE_LABELS)),
        FieldSpec::new("revision", FieldKind::Unsigned),
        FieldSpec::new("sessions", FieldKind::Unsigned),
    ],
);
static SNAPSHOT_FAILED: EventSpec = EventSpec::new(
    TARGET,
    Level::Warn,
    "daemon.subscription.snapshot_failed",
    "Subscription snapshot was not delivered",
    &[FieldSpec::new("reason", FieldKind::Label(&["delivery"]))],
);
static UPDATE_DELIVERED: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "daemon.subscription.update.delivered",
    "Subscription update delivered",
    &[
        FieldSpec::new("updates", FieldKind::Unsigned),
        FieldSpec::new("revision", FieldKind::Unsigned),
        FieldSpec::new("kind", FieldKind::Label(UPDATE_KIND_LABELS)),
    ],
);
static QUEUE_OBSERVED: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "daemon.subscription.queue.observed",
    "Subscription queue observed",
    &[
        FieldSpec::new("depth", FieldKind::Unsigned),
        FieldSpec::new("capacity", FieldKind::Unsigned),
        FieldSpec::new("high_water", FieldKind::Unsigned),
        FieldSpec::new("overflows", FieldKind::Unsigned),
        FieldSpec::new("lagged", FieldKind::Boolean),
    ],
);
static RESYNC_REQUESTED: EventSpec = EventSpec::new(
    TARGET,
    Level::Warn,
    "daemon.subscription.resync.requested",
    "Subscription resync requested",
    &[
        FieldSpec::new("revision", FieldKind::Unsigned),
        FieldSpec::new("reason", FieldKind::Label(RESYNC_REASON_LABELS)),
    ],
);
static RESYNC_DELIVERED: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "daemon.subscription.resync.delivered",
    "Subscription resync delivered",
    &[
        FieldSpec::new("revision", FieldKind::Unsigned),
        FieldSpec::new("reason", FieldKind::Label(RESYNC_REASON_LABELS)),
    ],
);
static RESYNC_CANCELLED: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "daemon.subscription.resync.cancelled",
    "Subscription resync cancelled",
    &[
        FieldSpec::new("revision", FieldKind::Unsigned),
        FieldSpec::new("reason", FieldKind::Label(RESYNC_REASON_LABELS)),
    ],
);
static RESYNC_FAILED: EventSpec = EventSpec::new(
    TARGET,
    Level::Error,
    "daemon.subscription.resync.failed",
    "Subscription resync failed",
    &[
        FieldSpec::new("revision", FieldKind::Unsigned),
        FieldSpec::new("reason", FieldKind::Label(RESYNC_REASON_LABELS)),
    ],
);

pub(crate) static INVENTORY: &[&EventSpec] = &[
    &OPENED,
    &SNAPSHOT_FAILED,
    &UPDATE_DELIVERED,
    &QUEUE_OBSERVED,
    &RESYNC_REQUESTED,
    &RESYNC_DELIVERED,
    &RESYNC_CANCELLED,
    &RESYNC_FAILED,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SubscriptionMode {
    Metadata,
    WorkspaceControl,
    Full,
}

impl SubscriptionMode {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Metadata => "metadata",
            Self::WorkspaceControl => "workspace_control",
            Self::Full => "full",
        }
    }
}

impl From<WireSubscriptionMode> for SubscriptionMode {
    fn from(mode: WireSubscriptionMode) -> Self {
        match mode {
            WireSubscriptionMode::Metadata => Self::Metadata,
            WireSubscriptionMode::WorkspaceControl => Self::WorkspaceControl,
            WireSubscriptionMode::Full => Self::Full,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UpdateKind {
    SessionChanged,
    SessionUpdated,
    SessionMetadata,
    SessionRemoved,
    SessionReleased,
    Registry,
    TerminalAgents,
    QueueRecoveries,
    Other,
}

impl UpdateKind {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::SessionChanged => "session_changed",
            Self::SessionUpdated => "session_updated",
            Self::SessionMetadata => "session_metadata",
            Self::SessionRemoved => "session_removed",
            Self::SessionReleased => "session_released",
            Self::Registry => "registry",
            Self::TerminalAgents => "terminal_agents",
            Self::QueueRecoveries => "queue_recoveries",
            Self::Other => "other",
        }
    }

    pub(crate) fn of(body: &WireSubscriptionEventBody) -> Self {
        match body {
            WireSubscriptionEventBody::SessionMetadataChanged { .. } => Self::SessionMetadata,
            WireSubscriptionEventBody::RegistryChanged { .. } => Self::Registry,
            WireSubscriptionEventBody::TerminalAgentsChanged { .. } => Self::TerminalAgents,
            WireSubscriptionEventBody::QueueRecoveriesChanged => Self::QueueRecoveries,
            WireSubscriptionEventBody::MemberObservation { .. }
            | WireSubscriptionEventBody::GitOverviewObservation { .. }
            | WireSubscriptionEventBody::SessionDetailObservation { .. }
            | WireSubscriptionEventBody::WorkspaceReleased { .. }
            | WireSubscriptionEventBody::FileDirectoryChanged { .. }
            | WireSubscriptionEventBody::FileDirectoryPatched { .. } => Self::Other,
            WireSubscriptionEventBody::SessionChanged { .. } => Self::SessionChanged,
            WireSubscriptionEventBody::SessionUpdated { .. } => Self::SessionUpdated,
            WireSubscriptionEventBody::SessionReleased { .. } => Self::SessionReleased,
            WireSubscriptionEventBody::SessionRemoved { .. } => Self::SessionRemoved,
            WireSubscriptionEventBody::Diagnostic { .. } => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ResyncReason {
    PollFailed,
    UpdateUnrepresentable,
    DeliveryLost,
    HubLagged,
}

impl ResyncReason {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::PollFailed => "poll_failed",
            Self::UpdateUnrepresentable => "update_unrepresentable",
            Self::DeliveryLost => "delivery_lost",
            Self::HubLagged => "hub_lagged",
        }
    }
}

/// One subscription's pseudonymous log context and update sampling state.
pub(crate) struct SubscriptionLog {
    logger: Option<Logger>,
    context: LogContext,
    last_update_log: Option<Instant>,
    last_queue_attempt: Option<Instant>,
    last_queue_stats: Option<SubscriptionQueueStats>,
    updates: u64,
}

impl SubscriptionLog {
    pub(crate) fn new(
        logger: Option<Logger>,
        service: &ServiceId,
        workspace: &WorkspaceKey,
        origin: u64,
        subscription: u64,
    ) -> Self {
        let context = if let Some(logger) = &logger {
            let service_ref = logger.reference(
                IdentityKind::Service,
                None,
                &serde_json::to_string(service)
                    .expect("a backend service identity always serializes"),
            );
            let workspace_ref = if workspace.backend == service.backend {
                service_ref.as_ref().and_then(|parent| {
                    logger.reference(
                        IdentityKind::Workspace,
                        Some(parent),
                        workspace.workspace.as_str(),
                    )
                })
            } else {
                None
            };
            let request_ref = service_ref.as_ref().and_then(|parent| {
                logger.reference(
                    IdentityKind::Request,
                    Some(parent),
                    &serde_json::to_string(&(origin, subscription))
                        .expect("a subscription request identity always serializes"),
                )
            });
            let mut context = LogContext::new();
            if let Some(reference) = service_ref {
                context = context.with_reference(IdentityKind::Service, reference);
            }
            if let Some(reference) = workspace_ref {
                context = context.with_reference(IdentityKind::Workspace, reference);
            }
            if let Some(reference) = request_ref {
                context = context.with_reference(IdentityKind::Request, reference);
            }
            context
        } else {
            LogContext::new()
        };
        Self {
            logger,
            context,
            last_update_log: None,
            last_queue_attempt: None,
            last_queue_stats: None,
            updates: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn disabled() -> Self {
        Self {
            logger: None,
            context: LogContext::new(),
            last_update_log: None,
            last_queue_attempt: None,
            last_queue_stats: None,
            updates: 0,
        }
    }

    pub(crate) fn opened(&self, mode: SubscriptionMode, revision: u64, sessions: usize) {
        self.emit(&OPENED, |fields| {
            fields
                .label("mode", mode.label())
                .unsigned("revision", revision)
                .unsigned("sessions", sessions as u64);
        });
    }

    pub(crate) fn snapshot_failed(&self) {
        self.emit(&SNAPSHOT_FAILED, |fields| {
            fields.label("reason", "delivery");
        });
    }

    pub(crate) fn update_delivered(&mut self, revision: u64, kind: UpdateKind) {
        self.update_delivered_at(revision, kind, Instant::now());
    }

    pub(crate) fn update_delivered_at(&mut self, revision: u64, kind: UpdateKind, at: Instant) {
        self.updates = self.updates.saturating_add(1);
        if self.last_update_log.is_some_and(|last| {
            at.checked_duration_since(last).unwrap_or_default() < UPDATE_LOG_INTERVAL
        }) {
            return;
        }
        self.last_update_log = Some(at);
        let updates = self.updates;
        self.emit(&UPDATE_DELIVERED, |fields| {
            fields
                .unsigned("updates", updates)
                .unsigned("revision", revision)
                .label("kind", kind.label());
        });
    }

    /// Gate the nonblocking stats lock too, not just the eventual log write.
    /// A contended attempt is skipped until the next interval.
    pub(crate) fn queue_observation_due(&mut self) -> bool {
        self.queue_observation_due_at(Instant::now())
    }

    pub(crate) fn queue_observation_due_at(&mut self, at: Instant) -> bool {
        if self.logger.is_none()
            || self.last_queue_attempt.is_some_and(|last| {
                at.checked_duration_since(last).unwrap_or_default() < UPDATE_LOG_INTERVAL
            })
        {
            return false;
        }
        self.last_queue_attempt = Some(at);
        self.queue_observation_enabled()
    }

    pub(crate) fn queue_observation_enabled(&self) -> bool {
        self.logger
            .as_ref()
            .is_some_and(|logger| logger.is_enabled(&QUEUE_OBSERVED))
    }

    pub(crate) fn queue_observed(&mut self, stats: SubscriptionQueueStats) {
        // The final lag observation may follow a periodic one immediately.
        if stats.lagged && self.last_queue_stats == Some(stats) {
            return;
        }
        let outcome = self.emit(&QUEUE_OBSERVED, |fields| {
            fields
                .unsigned("depth", stats.depth as u64)
                .unsigned("capacity", stats.capacity as u64)
                .unsigned("high_water", stats.high_water as u64)
                .unsigned("overflows", stats.overflows)
                .boolean("lagged", stats.lagged);
        });
        if outcome == EmitOutcome::Submitted {
            self.last_queue_stats = Some(stats);
        }
    }

    pub(crate) fn resync_requested(&self, revision: u64, reason: ResyncReason) {
        self.emit(&RESYNC_REQUESTED, |fields| {
            fields
                .unsigned("revision", revision)
                .label("reason", reason.label());
        });
    }

    pub(crate) fn resync_delivered(&self, revision: u64, reason: ResyncReason) {
        self.emit(&RESYNC_DELIVERED, |fields| {
            fields
                .unsigned("revision", revision)
                .label("reason", reason.label());
        });
    }

    pub(crate) fn resync_cancelled(&self, revision: u64, reason: ResyncReason) {
        self.emit(&RESYNC_CANCELLED, |fields| {
            fields
                .unsigned("revision", revision)
                .label("reason", reason.label());
        });
    }

    pub(crate) fn resync_failed(&self, revision: u64, reason: ResyncReason) {
        self.emit(&RESYNC_FAILED, |fields| {
            fields
                .unsigned("revision", revision)
                .label("reason", reason.label());
        });
    }

    fn emit(&self, spec: &'static EventSpec, fields: impl FnOnce(&mut EventFields)) -> EmitOutcome {
        self.logger
            .as_ref()
            .map_or(EmitOutcome::NotAccepted, |logger| {
                logger.emit(spec, &self.context, fields)
            })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeSet,
        path::Path,
        time::{Duration, Instant},
    };

    use octarium_api::{BackendId, ServiceId, WorkspaceKey};
    use octarium_domain::workspace::WorkspaceId;
    use octarium_logging::{LoggingGuard, LoggingOptions};
    use octarium_wire::{
        ids::{WireSessionKey, WireWorkspaceKey},
        lifecycle::{WireSubscriptionEventBody, WireSubscriptionMode},
    };
    use serde_json::Value;

    use super::{ResyncReason, SubscriptionLog, SubscriptionMode, UpdateKind};

    fn start(directory: &Path) -> LoggingGuard {
        octarium_logging::start(
            LoggingOptions::new()
                .with_directory(directory)
                .unwrap()
                .with_stderr(false)
                .with_filter("octarium=debug")
                .unwrap(),
        )
        .unwrap()
    }

    fn records(directory: &Path, event: &str) -> Vec<Value> {
        records_matching(directory, |record| record["event"] == event)
    }

    fn records_matching(directory: &Path, keep: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut paths: Vec<_> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "jsonl")
            })
            .collect();
        paths.sort();
        let mut records = Vec::new();
        for path in paths {
            let json = std::fs::read_to_string(path).unwrap();
            records.extend(
                json.lines()
                    .map(|line| serde_json::from_str::<Value>(line).unwrap())
                    .filter(|record| keep(record)),
            );
        }
        records
    }

    fn all_text(directory: &Path) -> String {
        let mut text = String::new();
        let mut paths: Vec<_> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .collect();
        paths.sort();
        for path in paths {
            text.push_str(&std::fs::read_to_string(path).unwrap());
        }
        text
    }

    fn backend() -> BackendId {
        BackendId::parse("SECRET-backend").unwrap()
    }

    fn service() -> ServiceId {
        ServiceId {
            backend: backend(),
            epoch: 19,
        }
    }

    fn workspace() -> WorkspaceKey {
        WorkspaceKey {
            backend: backend(),
            workspace: WorkspaceId::parse("SECRET-workspace").unwrap(),
        }
    }

    fn fields(record: &Value) -> BTreeSet<&str> {
        record["fields"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn subscription_context_is_stable_per_service_workspace_and_request() {
        let root = tempfile::tempdir().unwrap();
        let guard = start(root.path());
        let logger = guard.logger().clone();
        let directory = logger.directory().expect("file logger").to_owned();
        let service = service();
        let workspace = workspace();
        let cases = [
            (service.clone(), 7, 9, SubscriptionMode::Full),
            (service.clone(), 7, 9, SubscriptionMode::WorkspaceControl),
            (
                ServiceId {
                    epoch: 20,
                    ..service.clone()
                },
                7,
                9,
                SubscriptionMode::Metadata,
            ),
            (service.clone(), 8, 9, SubscriptionMode::Full),
        ];
        for (service, origin, subscription, mode) in cases {
            SubscriptionLog::new(
                Some(logger.clone()),
                &service,
                &workspace,
                origin,
                subscription,
            )
            .opened(mode, 10, 2);
        }
        assert_eq!(logger.health().invalid_fields(), 0);
        assert!(guard.shutdown(Duration::from_secs(2)).is_completed());

        let opened = records(&directory, "daemon.subscription.opened");
        assert_eq!(opened.len(), 4);
        let contexts: Vec<_> = opened.iter().map(|record| &record["context"]).collect();
        assert_eq!(contexts[0], contexts[1]);
        assert_ne!(contexts[0], contexts[2], "the service epoch scopes refs");
        assert_ne!(contexts[0], contexts[3], "the operation origin scopes refs");
        for context in &contexts {
            let context = context.as_object().unwrap();
            assert_eq!(context.len(), 3);
            for slot in ["service_ref", "workspace_ref", "request_ref"] {
                assert!(
                    context[slot]
                        .as_str()
                        .is_some_and(|value| !value.is_empty()),
                    "missing {slot}"
                );
            }
        }
        let text = all_text(&directory);
        assert!(!text.contains("SECRET"));
        assert!(!text.contains("SECRET-backend"));
        assert!(!text.contains("SECRET-workspace"));
    }

    #[test]
    fn subscription_events_have_exhaustive_levels_and_bounded_fields() {
        let root = tempfile::tempdir().unwrap();
        let guard = start(root.path());
        let logger = guard.logger().clone();
        let directory = logger.directory().expect("file logger").to_owned();
        let mut log = SubscriptionLog::new(Some(logger.clone()), &service(), &workspace(), 7, 9);
        log.opened(SubscriptionMode::Full, 10, 2);
        log.snapshot_failed();
        log.update_delivered(11, UpdateKind::SessionUpdated);
        log.queue_observed(octarium_api::events::SubscriptionQueueStats {
            depth: 2,
            capacity: 256,
            high_water: 8,
            overflows: 0,
            lagged: false,
        });
        log.resync_requested(12, ResyncReason::HubLagged);
        log.resync_delivered(12, ResyncReason::HubLagged);
        log.resync_cancelled(12, ResyncReason::HubLagged);
        log.resync_failed(12, ResyncReason::DeliveryLost);
        assert_eq!(logger.health().invalid_fields(), 0);
        assert!(guard.shutdown(Duration::from_secs(2)).is_completed());

        let expected = [
            (
                "daemon.subscription.opened",
                "INFO",
                BTreeSet::from(["mode", "revision", "sessions"]),
            ),
            (
                "daemon.subscription.snapshot_failed",
                "WARN",
                BTreeSet::from(["reason"]),
            ),
            (
                "daemon.subscription.update.delivered",
                "DEBUG",
                BTreeSet::from(["kind", "revision", "updates"]),
            ),
            (
                "daemon.subscription.queue.observed",
                "DEBUG",
                BTreeSet::from(["capacity", "depth", "high_water", "lagged", "overflows"]),
            ),
            (
                "daemon.subscription.resync.requested",
                "WARN",
                BTreeSet::from(["reason", "revision"]),
            ),
            (
                "daemon.subscription.resync.delivered",
                "INFO",
                BTreeSet::from(["reason", "revision"]),
            ),
            (
                "daemon.subscription.resync.cancelled",
                "DEBUG",
                BTreeSet::from(["reason", "revision"]),
            ),
            (
                "daemon.subscription.resync.failed",
                "ERROR",
                BTreeSet::from(["reason", "revision"]),
            ),
        ];
        for (event, level, fields_expected) in expected {
            let mut matching = records(&directory, event);
            assert_eq!(matching.len(), 1, "missing {event}");
            let record = matching.pop().unwrap();
            assert_eq!(record["level"], level, "{event}");
            assert_eq!(record["target"], "octarium::daemon::subscription");
            assert_eq!(fields(&record), fields_expected, "{event}");
        }

        let all = records_matching(&directory, |record| {
            record["event"]
                .as_str()
                .is_some_and(|event| event.starts_with("daemon.subscription."))
        });
        assert_eq!(all.len(), 8);
        for record in &all {
            for forbidden in ["error", "cursor", "payload", "path", "token", "detail"] {
                assert!(
                    !record["fields"]
                        .as_object()
                        .unwrap()
                        .contains_key(forbidden),
                    "{} exposed {forbidden}",
                    record["event"]
                );
            }
        }
        let opened = records(&directory, "daemon.subscription.opened").remove(0);
        assert_eq!(opened["fields"]["mode"], "full");
        assert_eq!(opened["fields"]["revision"], 10);
        assert_eq!(opened["fields"]["sessions"], 2);
        let failed = records(&directory, "daemon.subscription.snapshot_failed").remove(0);
        assert_eq!(failed["fields"]["reason"], "delivery");
        let update = records(&directory, "daemon.subscription.update.delivered").remove(0);
        assert_eq!(update["fields"]["updates"], 1);
        assert_eq!(update["fields"]["kind"], "session_updated");
        let requested = records(&directory, "daemon.subscription.resync.requested").remove(0);
        assert_eq!(requested["fields"]["reason"], "hub_lagged");
        let failed = records(&directory, "daemon.subscription.resync.failed").remove(0);
        assert_eq!(failed["fields"]["reason"], "delivery_lost");
        assert!(!all_text(&directory).contains("SECRET"));
    }

    #[test]
    fn update_logging_is_sampled_with_a_cumulative_count() {
        let root = tempfile::tempdir().unwrap();
        let guard = start(root.path());
        let logger = guard.logger().clone();
        let directory = logger.directory().expect("file logger").to_owned();
        let mut log = SubscriptionLog::new(Some(logger.clone()), &service(), &workspace(), 7, 9);
        let started = Instant::now();
        log.update_delivered_at(10, UpdateKind::SessionChanged, started);
        log.update_delivered_at(
            11,
            UpdateKind::SessionUpdated,
            started + Duration::from_millis(500),
        );
        log.update_delivered_at(
            12,
            UpdateKind::SessionMetadata,
            started + Duration::from_secs(1),
        );
        assert_eq!(logger.health().invalid_fields(), 0);
        assert!(guard.shutdown(Duration::from_secs(2)).is_completed());

        let update = records(&directory, "daemon.subscription.update.delivered");
        assert_eq!(update.len(), 2, "the middle update is sampled out");
        assert_eq!(update[0]["fields"]["updates"], 1);
        assert_eq!(update[0]["fields"]["revision"], 10);
        assert_eq!(update[0]["fields"]["kind"], "session_changed");
        assert_eq!(update[1]["fields"]["updates"], 3);
        assert_eq!(update[1]["fields"]["revision"], 12);
        assert_eq!(update[1]["fields"]["kind"], "session_metadata");
    }

    #[test]
    fn queue_logging_is_sampled_and_reports_the_final_lag_once() {
        let root = tempfile::tempdir().unwrap();
        let guard = start(root.path());
        let logger = guard.logger().clone();
        let directory = logger.directory().expect("file logger").to_owned();
        let mut log = SubscriptionLog::new(Some(logger.clone()), &service(), &workspace(), 7, 9);
        let stats = octarium_api::events::SubscriptionQueueStats {
            depth: 2,
            capacity: 256,
            high_water: 8,
            overflows: 0,
            lagged: false,
        };
        let started = Instant::now();
        assert!(log.queue_observation_due_at(started));
        log.queue_observed(stats);
        assert!(!log.queue_observation_due_at(started + Duration::from_millis(999)));
        assert!(log.queue_observation_due_at(started + Duration::from_secs(1)));
        log.queue_observed(stats);
        let lagged = octarium_api::events::SubscriptionQueueStats {
            depth: 0,
            high_water: 256,
            overflows: 1,
            lagged: true,
            ..stats
        };
        log.queue_observed(lagged);
        log.queue_observed(lagged);
        assert!(!SubscriptionLog::disabled().queue_observation_due_at(started));
        assert_eq!(logger.health().invalid_fields(), 0);
        assert!(guard.shutdown(Duration::from_secs(2)).is_completed());
        let observed = records(&directory, "daemon.subscription.queue.observed");
        assert_eq!(observed.len(), 3);
        assert_eq!(observed[0]["fields"]["depth"], 2);
        assert_eq!(observed[2]["fields"]["depth"], 0);
        assert_eq!(observed[2]["fields"]["high_water"], 256);
        assert_eq!(observed[2]["fields"]["overflows"], 1);
        assert_eq!(observed[2]["fields"]["lagged"], true);
        assert!(!all_text(&directory).contains("SECRET"));
    }

    #[test]
    fn rejected_queue_sample_does_not_suppress_the_final_accepted_lag() {
        let root = tempfile::tempdir().unwrap();
        let rejected_guard = octarium_logging::start(
            LoggingOptions::new()
                .with_files(false)
                .with_stderr(false)
                .with_filter("octarium=debug")
                .unwrap(),
        )
        .unwrap();
        let mut log = SubscriptionLog::new(
            Some(rejected_guard.logger().clone()),
            &service(),
            &workspace(),
            7,
            9,
        );
        assert!(log.queue_observation_enabled());
        let guard = start(root.path());
        let logger = guard.logger().clone();
        let directory = logger.directory().unwrap().to_owned();
        let stats = octarium_api::events::SubscriptionQueueStats {
            depth: 0,
            capacity: 2,
            high_water: 2,
            overflows: 1,
            lagged: true,
        };
        log.queue_observed(stats);
        assert!(
            log.last_queue_stats.is_none(),
            "an enabled sample with no output sink was not submitted"
        );
        // Replace the rejecting sink with a working sink, preserving poller state.
        log.logger = Some(logger);
        assert!(log.queue_observation_enabled());
        log.queue_observed(stats);
        log.queue_observed(stats);
        assert_eq!(log.last_queue_stats, Some(stats));
        assert!(
            rejected_guard
                .shutdown(Duration::from_secs(2))
                .is_completed()
        );
        assert!(guard.shutdown(Duration::from_secs(2)).is_completed());
        assert_eq!(
            records(&directory, "daemon.subscription.queue.observed").len(),
            1
        );
    }

    #[test]
    fn bounded_label_sets_cover_every_enum_variant() {
        assert_eq!(
            [
                SubscriptionMode::Metadata,
                SubscriptionMode::WorkspaceControl,
                SubscriptionMode::Full
            ]
            .map(SubscriptionMode::label),
            ["metadata", "workspace_control", "full"]
        );
        for mode in [
            WireSubscriptionMode::Metadata,
            WireSubscriptionMode::WorkspaceControl,
            WireSubscriptionMode::Full,
        ] {
            assert!(
                ["metadata", "workspace_control", "full"]
                    .contains(&SubscriptionMode::from(mode).label())
            );
        }
        assert_eq!(
            [
                UpdateKind::SessionChanged,
                UpdateKind::SessionUpdated,
                UpdateKind::SessionMetadata,
                UpdateKind::SessionRemoved,
                UpdateKind::SessionReleased,
                UpdateKind::Registry,
                UpdateKind::TerminalAgents,
                UpdateKind::QueueRecoveries,
                UpdateKind::Other,
            ]
            .map(UpdateKind::label),
            [
                "session_changed",
                "session_updated",
                "session_metadata",
                "session_removed",
                "session_released",
                "registry",
                "terminal_agents",
                "queue_recoveries",
                "other",
            ]
        );
        assert_eq!(
            [
                ResyncReason::PollFailed,
                ResyncReason::UpdateUnrepresentable,
                ResyncReason::DeliveryLost,
                ResyncReason::HubLagged,
            ]
            .map(ResyncReason::label),
            [
                "poll_failed",
                "update_unrepresentable",
                "delivery_lost",
                "hub_lagged",
            ]
        );
        let workspace = WireWorkspaceKey {
            backend: "test".into(),
            workspace: "test".into(),
        };
        assert_eq!(
            UpdateKind::of(&WireSubscriptionEventBody::QueueRecoveriesChanged),
            UpdateKind::QueueRecoveries
        );
        assert_eq!(
            UpdateKind::of(&WireSubscriptionEventBody::WorkspaceReleased {
                workspace: workspace.clone(),
            }),
            UpdateKind::Other
        );
        assert_eq!(
            UpdateKind::of(&WireSubscriptionEventBody::SessionRemoved {
                session: WireSessionKey {
                    workspace,
                    session: "test".into(),
                },
            }),
            UpdateKind::SessionRemoved
        );
    }
}
