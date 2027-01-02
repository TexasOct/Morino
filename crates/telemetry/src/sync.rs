//! Structured telemetry specs and lock-free counters for sync resilience (P2-E).
//!
//! All events emit strictly closed labels and unsigned counts/durations — never
//! user prose, file paths, tokens, or raw `client_intent_id` values.

use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering},
};

use morino_logging::{EventSpec, FieldKind, FieldSpec, Level, LogContext, Logger};

const TARGET: &str = "morino::sync";

pub static SYNC_STALL_DETECTED: EventSpec = EventSpec::new(
    TARGET,
    Level::Warn,
    "sync.stall.detected",
    "Link stall, sleep gap, or writer backpressure detected",
    &[
        FieldSpec::new(
            "source",
            FieldKind::Label(&[
                "heartbeat",
                "sleep_gap",
                "stream_timeout",
                "writer_backpressure",
            ]),
        ),
        FieldSpec::new(
            "health",
            FieldKind::Label(&[
                "unverified",
                "responsive",
                "suspect",
                "control_congested",
                "closed",
            ]),
        ),
        FieldSpec::new("consecutive_misses", FieldKind::Unsigned),
        FieldSpec::new("sleep_ms", FieldKind::Unsigned),
    ],
);

pub static SYNC_RECOVERY_COMPLETED: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "sync.recovery.completed",
    "Connection or observation recovery completed",
    &[
        FieldSpec::new(
            "reason",
            FieldKind::Label(&[
                "system_wake",
                "network_changed",
                "long_unfocused",
                "reconnect",
                "unpark",
            ]),
        ),
        FieldSpec::new(
            "outcome",
            FieldKind::Label(&["recovered", "degraded", "failed"]),
        ),
        FieldSpec::new("duration_ms", FieldKind::Unsigned),
        FieldSpec::new("attempts", FieldKind::Unsigned),
    ],
);

pub static SYNC_CATCHUP_RESULT: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "sync.catchup.result",
    "Incremental catch-up hit or fallback outcome",
    &[
        FieldSpec::new(
            "kind",
            FieldKind::Label(&["live_baseline", "history_after"]),
        ),
        FieldSpec::new("outcome", FieldKind::Label(&["hit", "fallback", "error"])),
        FieldSpec::new(
            "fallback_reason",
            FieldKind::Label(&[
                "none",
                "legacy_schema",
                "cursor_invalid",
                "incarnation_changed",
                "epoch_mismatch",
                "rewind",
                "anchor_missing",
                "window_exceeded",
                "provisional_boundary",
                "activity_overflow",
                "reset_required",
                "unsupported",
                "unknown",
            ]),
        ),
        FieldSpec::new("entries", FieldKind::Unsigned),
        FieldSpec::new("duration_ms", FieldKind::Unsigned),
    ],
);

pub static SYNC_COALESCE_BATCH: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "sync.coalesce.batch",
    "Stream coalescing batch delivered",
    &[
        FieldSpec::new(
            "stream",
            FieldKind::Label(&[
                "session_detail",
                "subscription",
                "members",
                "surface",
                "git_overview",
                "files_tree",
            ]),
        ),
        FieldSpec::new(
            "presence",
            FieldKind::Label(&["active", "background", "parked"]),
        ),
        FieldSpec::new(
            "flush_reason",
            FieldKind::Label(&["window", "critical", "active_wake", "latest_wins"]),
        ),
        FieldSpec::new("collapsed_events", FieldKind::Unsigned),
        FieldSpec::new("overwritten_dropped", FieldKind::Unsigned),
        FieldSpec::new("delivered_frames", FieldKind::Unsigned),
        FieldSpec::new("window_ms", FieldKind::Unsigned),
    ],
);

pub static SYNC_BACKLOG_SAMPLED: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "sync.backlog.sampled",
    "Queue or ledger backlog watermark sampled",
    &[
        FieldSpec::new(
            "component",
            FieldKind::Label(&[
                "daemon_writer",
                "session_detail",
                "subscription",
                "intent_ledger",
            ]),
        ),
        FieldSpec::new(
            "presence",
            FieldKind::Label(&["active", "background", "parked", "global"]),
        ),
        FieldSpec::new("queued_items", FieldKind::Unsigned),
        FieldSpec::new("queued_bytes", FieldKind::Unsigned),
        FieldSpec::new("high_watermark", FieldKind::Unsigned),
    ],
);

pub static SYNC_INTENT_OUTCOME: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "sync.intent.outcome",
    "Cross-connection client_intent_id admission or lookup outcome",
    &[
        FieldSpec::new("kind", FieldKind::Label(&["command", "git", "file_access"])),
        FieldSpec::new("action", FieldKind::Label(&["admit", "lookup"])),
        FieldSpec::new(
            "outcome",
            FieldKind::Label(&[
                "fresh",
                "dedup_attached",
                "dedup_replayed",
                "conflict",
                "full",
                "pending",
                "completed",
                "failed",
                "cancelled",
                "unknown",
                "expired",
            ]),
        ),
    ],
);

/// Lock-free atomic counters aggregating sync-resilience metrics in-process.
#[derive(Default)]
pub struct SyncTelemetryCounters {
    stall_detections: AtomicU64,
    recoveries_completed: AtomicU64,
    recovery_duration_total_ms: AtomicU64,
    recovery_duration_max_ms: AtomicU64,
    catchup_hits: AtomicU64,
    catchup_fallbacks: AtomicU64,
    catchup_errors: AtomicU64,
    coalesce_batches: AtomicU64,
    coalesce_collapsed_events: AtomicU64,
    coalesce_overwritten_dropped: AtomicU64,
    coalesce_critical_flushes: AtomicU64,
    backlog_high_watermark_items: AtomicU64,
    backlog_high_watermark_bytes: AtomicU64,
    intent_fresh: AtomicU64,
    intent_dedup_hits: AtomicU64,
    intent_conflicts: AtomicU64,
    intent_lookups: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncTelemetrySnapshot {
    pub stall_detections: u64,
    pub recoveries_completed: u64,
    pub recovery_duration_total_ms: u64,
    pub recovery_duration_max_ms: u64,
    pub catchup_hits: u64,
    pub catchup_fallbacks: u64,
    pub catchup_errors: u64,
    pub coalesce_batches: u64,
    pub coalesce_collapsed_events: u64,
    pub coalesce_overwritten_dropped: u64,
    pub coalesce_critical_flushes: u64,
    pub backlog_high_watermark_items: u64,
    pub backlog_high_watermark_bytes: u64,
    pub intent_fresh: u64,
    pub intent_dedup_hits: u64,
    pub intent_conflicts: u64,
    pub intent_lookups: u64,
}

impl SyncTelemetrySnapshot {
    /// Ratio of incremental catch-up hits over total hits + fallbacks, or
    /// `None` when no catch-up attempts have been recorded yet.
    pub fn catchup_hit_rate(&self) -> Option<f64> {
        let total = self.catchup_hits.saturating_add(self.catchup_fallbacks);
        if total == 0 {
            None
        } else {
            Some(self.catchup_hits as f64 / total as f64)
        }
    }
}

impl SyncTelemetryCounters {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> SyncTelemetrySnapshot {
        SyncTelemetrySnapshot {
            stall_detections: self.stall_detections.load(Ordering::Relaxed),
            recoveries_completed: self.recoveries_completed.load(Ordering::Relaxed),
            recovery_duration_total_ms: self.recovery_duration_total_ms.load(Ordering::Relaxed),
            recovery_duration_max_ms: self.recovery_duration_max_ms.load(Ordering::Relaxed),
            catchup_hits: self.catchup_hits.load(Ordering::Relaxed),
            catchup_fallbacks: self.catchup_fallbacks.load(Ordering::Relaxed),
            catchup_errors: self.catchup_errors.load(Ordering::Relaxed),
            coalesce_batches: self.coalesce_batches.load(Ordering::Relaxed),
            coalesce_collapsed_events: self.coalesce_collapsed_events.load(Ordering::Relaxed),
            coalesce_overwritten_dropped: self.coalesce_overwritten_dropped.load(Ordering::Relaxed),
            coalesce_critical_flushes: self.coalesce_critical_flushes.load(Ordering::Relaxed),
            backlog_high_watermark_items: self.backlog_high_watermark_items.load(Ordering::Relaxed),
            backlog_high_watermark_bytes: self.backlog_high_watermark_bytes.load(Ordering::Relaxed),
            intent_fresh: self.intent_fresh.load(Ordering::Relaxed),
            intent_dedup_hits: self.intent_dedup_hits.load(Ordering::Relaxed),
            intent_conflicts: self.intent_conflicts.load(Ordering::Relaxed),
            intent_lookups: self.intent_lookups.load(Ordering::Relaxed),
        }
    }
}

pub fn process_sync_counters() -> &'static SyncTelemetryCounters {
    static COUNTERS: OnceLock<SyncTelemetryCounters> = OnceLock::new();
    COUNTERS.get_or_init(SyncTelemetryCounters::default)
}

pub fn record_stall_detected(
    counters: &SyncTelemetryCounters,
    logger: Option<&Logger>,
    source: &'static str,
    health: &'static str,
    consecutive_misses: u64,
    sleep_ms: u64,
) {
    counters.stall_detections.fetch_add(1, Ordering::Relaxed);
    if let Some(logger) = logger {
        logger.emit(&SYNC_STALL_DETECTED, &LogContext::new(), |fields| {
            fields
                .label("source", source)
                .label("health", health)
                .unsigned("consecutive_misses", consecutive_misses)
                .unsigned("sleep_ms", sleep_ms);
        });
    }
}

pub fn record_recovery_completed(
    counters: &SyncTelemetryCounters,
    logger: Option<&Logger>,
    reason: &'static str,
    outcome: &'static str,
    duration_ms: u64,
    attempts: u64,
) {
    counters
        .recoveries_completed
        .fetch_add(1, Ordering::Relaxed);
    counters
        .recovery_duration_total_ms
        .fetch_add(duration_ms, Ordering::Relaxed);
    counters
        .recovery_duration_max_ms
        .fetch_max(duration_ms, Ordering::Relaxed);
    if let Some(logger) = logger {
        logger.emit(&SYNC_RECOVERY_COMPLETED, &LogContext::new(), |fields| {
            fields
                .label("reason", reason)
                .label("outcome", outcome)
                .unsigned("duration_ms", duration_ms)
                .unsigned("attempts", attempts);
        });
    }
}

pub fn record_catchup_result(
    counters: &SyncTelemetryCounters,
    logger: Option<&Logger>,
    kind: &'static str,
    outcome: &'static str,
    fallback_reason: &'static str,
    entries: u64,
    duration_ms: u64,
) {
    match outcome {
        "hit" => {
            counters.catchup_hits.fetch_add(1, Ordering::Relaxed);
        }
        "fallback" => {
            counters.catchup_fallbacks.fetch_add(1, Ordering::Relaxed);
        }
        _ => {
            counters.catchup_errors.fetch_add(1, Ordering::Relaxed);
        }
    }
    if let Some(logger) = logger {
        logger.emit(&SYNC_CATCHUP_RESULT, &LogContext::new(), |fields| {
            fields
                .label("kind", kind)
                .label("outcome", outcome)
                .label("fallback_reason", fallback_reason)
                .unsigned("entries", entries)
                .unsigned("duration_ms", duration_ms);
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub fn record_coalesce_batch(
    counters: &SyncTelemetryCounters,
    logger: Option<&Logger>,
    stream: &'static str,
    presence: &'static str,
    flush_reason: &'static str,
    collapsed_events: u64,
    overwritten_dropped: u64,
    delivered_frames: u64,
    window_ms: u64,
) {
    counters.coalesce_batches.fetch_add(1, Ordering::Relaxed);
    counters
        .coalesce_collapsed_events
        .fetch_add(collapsed_events, Ordering::Relaxed);
    counters
        .coalesce_overwritten_dropped
        .fetch_add(overwritten_dropped, Ordering::Relaxed);
    if flush_reason == "critical" {
        counters
            .coalesce_critical_flushes
            .fetch_add(1, Ordering::Relaxed);
    }
    if let Some(logger) = logger {
        logger.emit(&SYNC_COALESCE_BATCH, &LogContext::new(), |fields| {
            fields
                .label("stream", stream)
                .label("presence", presence)
                .label("flush_reason", flush_reason)
                .unsigned("collapsed_events", collapsed_events)
                .unsigned("overwritten_dropped", overwritten_dropped)
                .unsigned("delivered_frames", delivered_frames)
                .unsigned("window_ms", window_ms);
        });
    }
}

pub fn record_backlog_sampled(
    counters: &SyncTelemetryCounters,
    logger: Option<&Logger>,
    component: &'static str,
    presence: &'static str,
    queued_items: u64,
    queued_bytes: u64,
    high_watermark: u64,
) {
    counters
        .backlog_high_watermark_items
        .fetch_max(queued_items, Ordering::Relaxed);
    counters
        .backlog_high_watermark_bytes
        .fetch_max(queued_bytes.max(high_watermark), Ordering::Relaxed);
    if let Some(logger) = logger {
        logger.emit(&SYNC_BACKLOG_SAMPLED, &LogContext::new(), |fields| {
            fields
                .label("component", component)
                .label("presence", presence)
                .unsigned("queued_items", queued_items)
                .unsigned("queued_bytes", queued_bytes)
                .unsigned("high_watermark", high_watermark);
        });
    }
}

pub fn record_intent_outcome(
    counters: &SyncTelemetryCounters,
    logger: Option<&Logger>,
    kind: &'static str,
    action: &'static str,
    outcome: &'static str,
) {
    if action == "lookup" {
        counters.intent_lookups.fetch_add(1, Ordering::Relaxed);
    } else {
        match outcome {
            "fresh" => {
                counters.intent_fresh.fetch_add(1, Ordering::Relaxed);
            }
            "dedup_attached" | "dedup_replayed" => {
                counters.intent_dedup_hits.fetch_add(1, Ordering::Relaxed);
            }
            "conflict" => {
                counters.intent_conflicts.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }
    if let Some(logger) = logger {
        logger.emit(&SYNC_INTENT_OUTCOME, &LogContext::new(), |fields| {
            fields
                .label("kind", kind)
                .label("action", action)
                .label("outcome", outcome);
        });
    }
}
