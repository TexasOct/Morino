//! Shared connection-phase vocabulary and plugin request failure policy.
//!
//! Every feature plugin classifies request failures with the same rules so
//! background reads recover silently during reconnects, interactive failures
//! wake offline reconnection without replaying mutations, and raw transport or
//! runtime ownership jargon never reaches user-facing copy.

use octarium_api::{BackendError, ErrorCode};
use octarium_i18n::message::{MessageId, UiText};

/// User-visible connection lifecycle phase for the currently targeted host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LinkPhase {
    #[default]
    Connected,
    Connecting,
    Reconnecting,
    Syncing,
    Disconnected,
}

impl LinkPhase {
    /// Whether the underlying host connection is established (including initial sync).
    pub fn is_connected(self) -> bool {
        matches!(self, Self::Connected | Self::Syncing)
    }

    /// Whether the client is actively establishing, reconnecting, or resyncing the host.
    pub fn is_recovering(self) -> bool {
        matches!(self, Self::Connecting | Self::Reconnecting | Self::Syncing)
    }

    /// Short status word suitable for host menus, badges, and list rows.
    pub fn short_message(self) -> MessageId {
        match self {
            Self::Connected => MessageId::NavigatorHostOnline,
            Self::Connecting => MessageId::NavigatorHostConnecting,
            Self::Reconnecting => MessageId::NavigatorHostReconnecting,
            Self::Syncing => MessageId::NavigatorHostObservationUnavailable,
            Self::Disconnected => MessageId::ShellNotConnected,
        }
    }

    /// Optional banner/notice message for panes waiting on host connectivity.
    pub fn panel_notice_message(self) -> Option<MessageId> {
        match self {
            Self::Connected => None,
            Self::Connecting => Some(MessageId::NavigatorHostConnecting),
            Self::Reconnecting => Some(MessageId::ShellReconnecting),
            Self::Syncing => Some(MessageId::ShellSyncing),
            Self::Disconnected => Some(MessageId::ShellNotConnected),
        }
    }
}

/// Request category controlling whether a link failure is absorbed silently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RequestKind {
    /// Background polling, stream reads, status probes, or directory refreshes.
    BackgroundRead,
    /// User-triggered detail fetch or preview that should surface feedback on failure.
    InteractiveRead,
    /// State-changing operation that must never be automatically replayed.
    Mutation,
}

/// Normalized user-facing failure category shared across plugins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestFailureKind {
    Reconnecting,
    Disconnected,
    UncertainOutcome,
    StateChanged,
    Busy,
    Timeout,
    Unauthorized,
    NotFound,
    Unsupported,
    Conflict,
    StorageFailed,
    Cancelled,
    Rejected(Option<String>),
}

/// Action a plugin should take after evaluating a failed request.
#[derive(Clone, Debug, PartialEq)]
pub enum FailureDisposition {
    /// Recoverable, cancelled, or secondary failure; stay silent with no toast or wake.
    Silent,
    /// Link interruption on background or recovering work; wake reconnect silently without a toast.
    WakeSilently,
    /// Link failure blocking an explicit mutation or non-recovering interactive read.
    WakeAndNotify(UiText),
    /// Major unrecoverable failure that requires user attention.
    Notify(UiText),
}

const INTERNAL_JARGON: &[&str] = &[
    "the daemon lane failed",
    "transport io failed",
    "tls handshake",
    "connection refused",
    "connection reset",
    "broken pipe",
    "unexpected eof",
    "end of stream",
    "transport is closed",
    "daemon connection",
    "heartbeat probe timed out",
    "no daemon connection",
    "stale_epoch",
    "stale_service",
    "no longer serves this client epoch",
    "runtimelease",
    "stalegeneration",
    "stalerevision",
    "staleservice",
    "runtime ownership",
    "generation mismatch",
    "incarnation mismatch",
    "queue custody",
    "internal transport error",
    "unknownoutcome",
    "workerfailed",
    "notrunning",
    "observation unavailable",
    "observation failed",
    "files observation",
    "git selection sequence",
    "resubscription changed",
    "owner retired",
    "pipe closed",
    "receipt disconnected",
    "do not replay",
    "the daemon did not answer",
    "the daemon frame",
    "the daemon answer",
    "the daemon result",
    "the daemon handshake",
    "the client already",
    "exceeds the ",
    "chunked-operation limit",
];

const LINK_FAILURE_PATTERNS: &[&str] = &[
    "the daemon lane failed",
    "transport io failed",
    "tls handshake",
    "connection refused",
    "connection reset",
    "broken pipe",
    "unexpected eof",
    "end of stream",
    "transport is closed",
    "daemon connection was disconnected",
    "daemon connection unavailable",
    "daemon connection ended",
    "the daemon connection ended",
    "no daemon connection",
    "heartbeat probe timed out",
    "stale_epoch",
    "stale_service",
    "no longer serves this client epoch",
    "observation unavailable",
    "observation failed",
    "files observation changed",
    "files observation unavailable",
    "owner retired",
    "pipe closed",
    "socket closed",
    "lane closed",
    "not connected",
    "host is offline",
];

/// Whether text contains internal transport, TLS, or runtime ownership wording.
pub fn contains_internal_jargon(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    INTERNAL_JARGON.iter().any(|term| lower.contains(term))
}

/// Whether an error code indicates a broken or replaced host connection.
pub fn is_link_failure_code(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::Closed
            | ErrorCode::NotRunning
            | ErrorCode::StaleService
            | ErrorCode::WorkerFailed
    )
}

/// Whether raw error text indicates a broken, closed, or stale host connection.
pub fn is_link_failure_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    LINK_FAILURE_PATTERNS
        .iter()
        .any(|pattern| lower.contains(pattern))
}

/// Whether an error code means an operation may have executed without a confirmed receipt.
pub fn is_uncertain_outcome_code(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::UnknownOutcome | ErrorCode::PartialTeardown | ErrorCode::SynchronizationFailed
    )
}

fn link_failure_kind(link_phase: LinkPhase) -> RequestFailureKind {
    if link_phase.is_recovering() {
        RequestFailureKind::Reconnecting
    } else {
        RequestFailureKind::Disconnected
    }
}

fn clean_detail(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .strip_prefix("the daemon refused the operation:")
        .unwrap_or(raw)
        .trim();
    let stripped = match trimmed.split_once(": ") {
        Some((code, rest))
            if !code.is_empty()
                && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !rest.trim().is_empty() =>
        {
            rest.trim()
        }
        _ => trimmed,
    };
    if stripped.is_empty() || contains_internal_jargon(stripped) {
        return None;
    }
    Some(stripped.to_owned())
}

/// Classify a typed [`BackendError`] into a normalized user-facing failure kind.
pub fn classify_backend_error(error: &BackendError, link_phase: LinkPhase) -> RequestFailureKind {
    if is_uncertain_outcome_code(error.code) {
        return RequestFailureKind::UncertainOutcome;
    }
    if is_link_failure_code(error.code) || is_link_failure_text(&error.detail) {
        return link_failure_kind(link_phase);
    }
    match error.code {
        ErrorCode::StaleGeneration
        | ErrorCode::StaleRevision
        | ErrorCode::ChangedDuringOperation
        | ErrorCode::HistoryResetRequired => RequestFailureKind::StateChanged,
        ErrorCode::Busy | ErrorCode::QueueFull | ErrorCode::Backpressure => {
            RequestFailureKind::Busy
        }
        ErrorCode::DeadlineExceeded => RequestFailureKind::Timeout,
        ErrorCode::Denied => RequestFailureKind::Unauthorized,
        ErrorCode::NotFound | ErrorCode::SourceMissing => RequestFailureKind::NotFound,
        ErrorCode::Unsupported
        | ErrorCode::WrongBackend
        | ErrorCode::UnsupportedEncoding
        | ErrorCode::Binary
        | ErrorCode::Oversized
        | ErrorCode::TooManyLines
        | ErrorCode::NotRegularFile => RequestFailureKind::Unsupported,
        ErrorCode::Conflict => RequestFailureKind::Conflict,
        ErrorCode::ReadFailed | ErrorCode::WriteFailed => RequestFailureKind::StorageFailed,
        ErrorCode::Cancelled => RequestFailureKind::Cancelled,
        ErrorCode::Rejected
        | ErrorCode::InvalidInput
        | ErrorCode::ExpiredExtension
        | ErrorCode::NotOpen
        | ErrorCode::Starting
        | ErrorCode::Stopping => RequestFailureKind::Rejected(clean_detail(&error.detail)),
        ErrorCode::Closed
        | ErrorCode::NotRunning
        | ErrorCode::StaleService
        | ErrorCode::WorkerFailed
        | ErrorCode::UnknownOutcome
        | ErrorCode::PartialTeardown
        | ErrorCode::SynchronizationFailed => unreachable!("handled above"),
    }
}

/// Classify raw error text into a normalized user-facing failure kind.
pub fn classify_error_text(raw: &str, link_phase: LinkPhase) -> RequestFailureKind {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("receipt disconnected")
        || lower.contains("outcome is unknown")
        || lower.contains("outcome unknown")
        || lower.contains("do not replay")
        || lower.contains("could not confirm")
    {
        return RequestFailureKind::UncertainOutcome;
    }
    if is_link_failure_text(raw) {
        return link_failure_kind(link_phase);
    }
    if lower.contains("timed out") || lower.contains("deadline") || lower.contains("did not answer")
    {
        return RequestFailureKind::Timeout;
    }
    if lower.contains("auth_required")
        || lower.contains("unauthorized")
        || lower.contains("authentication")
        || lower.contains("permission denied")
        || lower.contains("access denied")
        || lower.contains("revoked")
    {
        return RequestFailureKind::Unauthorized;
    }
    if lower.contains("unsupported") || lower.contains("does not serve") {
        return RequestFailureKind::Unsupported;
    }
    if lower.contains("conflict") || lower.contains("already exists") {
        return RequestFailureKind::Conflict;
    }
    if lower.contains("not found") || lower.contains("no such file") || lower.contains("missing") {
        return RequestFailureKind::NotFound;
    }
    if lower.contains("cancelled") || lower.contains("canceled") {
        return RequestFailureKind::Cancelled;
    }
    if lower.contains("busy") || lower.contains("queue full") || lower.contains("backpressure") {
        return RequestFailureKind::Busy;
    }
    if lower.contains("stale")
        || lower.contains("state changed")
        || lower.contains("changed during")
        || lower.contains("list changed")
    {
        return RequestFailureKind::StateChanged;
    }
    if lower.contains("read failed") || lower.contains("write failed") {
        return RequestFailureKind::StorageFailed;
    }
    RequestFailureKind::Rejected(clean_detail(raw))
}

/// Convert a normalized failure kind into localized [`UiText`].
pub fn failure_to_ui_text(failure: &RequestFailureKind) -> UiText {
    match failure {
        RequestFailureKind::Reconnecting => UiText::message(MessageId::RequestErrorReconnecting),
        RequestFailureKind::Disconnected => UiText::message(MessageId::RequestErrorDisconnected),
        RequestFailureKind::UncertainOutcome => {
            UiText::message(MessageId::RequestErrorUncertainOutcome)
        }
        RequestFailureKind::StateChanged => UiText::message(MessageId::RequestErrorStateChanged),
        RequestFailureKind::Busy => UiText::message(MessageId::RequestErrorBusy),
        RequestFailureKind::Timeout => UiText::message(MessageId::RequestErrorTimeout),
        RequestFailureKind::Unauthorized => UiText::message(MessageId::RequestErrorUnauthorized),
        RequestFailureKind::NotFound => UiText::message(MessageId::RequestErrorNotFound),
        RequestFailureKind::Unsupported => UiText::message(MessageId::RequestErrorUnsupported),
        RequestFailureKind::Conflict => UiText::message(MessageId::RequestErrorConflict),
        RequestFailureKind::StorageFailed => UiText::message(MessageId::RequestErrorStorageFailed),
        RequestFailureKind::Cancelled => UiText::message(MessageId::RequestErrorCancelled),
        RequestFailureKind::Rejected(Some(detail)) => UiText::verbatim(detail.clone()),
        RequestFailureKind::Rejected(None) => UiText::message(MessageId::RequestErrorRejected),
    }
}

/// Whether a failure represents a major unrecoverable condition that still
/// warrants alerting the user even while background reconnect is active.
pub fn is_major_unrecoverable_failure(failure: &RequestFailureKind) -> bool {
    matches!(
        failure,
        RequestFailureKind::Unauthorized
            | RequestFailureKind::Conflict
            | RequestFailureKind::Unsupported
            | RequestFailureKind::UncertainOutcome
    )
}

/// Decide whether a normalized failure stays silent, wakes reconnect, or notifies.
pub fn evaluate_failure(
    kind: RequestKind,
    failure: RequestFailureKind,
    link_phase: LinkPhase,
) -> FailureDisposition {
    if failure == RequestFailureKind::Cancelled {
        return FailureDisposition::Silent;
    }
    let is_link = matches!(
        failure,
        RequestFailureKind::Disconnected | RequestFailureKind::Reconnecting
    );
    match kind {
        RequestKind::BackgroundRead => match failure {
            RequestFailureKind::Disconnected => FailureDisposition::WakeSilently,
            RequestFailureKind::Reconnecting
            | RequestFailureKind::Timeout
            | RequestFailureKind::StateChanged
            | RequestFailureKind::Busy
            | RequestFailureKind::UncertainOutcome => FailureDisposition::Silent,
            RequestFailureKind::Unauthorized => {
                FailureDisposition::Notify(failure_to_ui_text(&failure))
            }
            RequestFailureKind::NotFound
            | RequestFailureKind::Unsupported
            | RequestFailureKind::Conflict
            | RequestFailureKind::StorageFailed
            | RequestFailureKind::Rejected(_) => {
                if link_phase.is_recovering() {
                    FailureDisposition::Silent
                } else {
                    FailureDisposition::Notify(failure_to_ui_text(&failure))
                }
            }
            RequestFailureKind::Cancelled => unreachable!("handled above"),
        },
        RequestKind::InteractiveRead => match failure {
            RequestFailureKind::StateChanged => FailureDisposition::Silent,
            RequestFailureKind::Reconnecting => FailureDisposition::WakeSilently,
            RequestFailureKind::Disconnected => {
                if link_phase.is_recovering() {
                    FailureDisposition::WakeSilently
                } else {
                    FailureDisposition::WakeAndNotify(failure_to_ui_text(&failure))
                }
            }
            RequestFailureKind::Timeout
            | RequestFailureKind::Busy
            | RequestFailureKind::UncertainOutcome => {
                if link_phase.is_recovering() {
                    FailureDisposition::WakeSilently
                } else {
                    FailureDisposition::Notify(failure_to_ui_text(&failure))
                }
            }
            RequestFailureKind::Unauthorized
            | RequestFailureKind::NotFound
            | RequestFailureKind::Unsupported
            | RequestFailureKind::Conflict
            | RequestFailureKind::StorageFailed
            | RequestFailureKind::Rejected(_) => {
                FailureDisposition::Notify(failure_to_ui_text(&failure))
            }
            RequestFailureKind::Cancelled => unreachable!("handled above"),
        },
        RequestKind::Mutation => {
            let text = failure_to_ui_text(&failure);
            if is_link {
                FailureDisposition::WakeAndNotify(text)
            } else {
                FailureDisposition::Notify(text)
            }
        }
    }
}

/// Classify and evaluate a typed [`BackendError`].
pub fn evaluate_backend_error(
    kind: RequestKind,
    error: &BackendError,
    link_phase: LinkPhase,
) -> FailureDisposition {
    evaluate_failure(kind, classify_backend_error(error, link_phase), link_phase)
}

/// Classify and evaluate raw error text.
pub fn evaluate_error_text(
    kind: RequestKind,
    raw: &str,
    link_phase: LinkPhase,
) -> FailureDisposition {
    evaluate_failure(kind, classify_error_text(raw, link_phase), link_phase)
}

/// Format any raw failure text into localized, jargon-free [`UiText`].
pub fn format_user_error_text(raw: &str, link_phase: LinkPhase) -> UiText {
    failure_to_ui_text(&classify_error_text(raw, link_phase))
}

/// Whether a background read error should be absorbed silently during recovery.
pub fn should_silence_background_error(raw: &str, link_phase: LinkPhase) -> bool {
    matches!(
        evaluate_error_text(RequestKind::BackgroundRead, raw, link_phase),
        FailureDisposition::Silent | FailureDisposition::WakeSilently
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_ERROR_CODES: &[ErrorCode] = &[
        ErrorCode::QueueFull,
        ErrorCode::Closed,
        ErrorCode::Busy,
        ErrorCode::InvalidInput,
        ErrorCode::Unsupported,
        ErrorCode::WrongBackend,
        ErrorCode::StaleService,
        ErrorCode::StaleGeneration,
        ErrorCode::StaleRevision,
        ErrorCode::NotFound,
        ErrorCode::SourceMissing,
        ErrorCode::Denied,
        ErrorCode::NotOpen,
        ErrorCode::NotRunning,
        ErrorCode::Starting,
        ErrorCode::Stopping,
        ErrorCode::Backpressure,
        ErrorCode::Cancelled,
        ErrorCode::DeadlineExceeded,
        ErrorCode::Rejected,
        ErrorCode::ReadFailed,
        ErrorCode::WriteFailed,
        ErrorCode::SynchronizationFailed,
        ErrorCode::UnknownOutcome,
        ErrorCode::ExpiredExtension,
        ErrorCode::Conflict,
        ErrorCode::ChangedDuringOperation,
        ErrorCode::PartialTeardown,
        ErrorCode::WorkerFailed,
        ErrorCode::HistoryResetRequired,
        ErrorCode::UnsupportedEncoding,
        ErrorCode::Binary,
        ErrorCode::Oversized,
        ErrorCode::TooManyLines,
        ErrorCode::NotRegularFile,
    ];

    #[test]
    fn raw_transport_and_heartbeat_errors_never_leak_jargon() {
        for raw in [
            "the daemon lane failed: transport io failed: tls handshake eof",
            "Heartbeat probe timed out after 3 consecutive misses",
            "Daemon connection was disconnected",
            "the daemon no longer serves this client epoch; reconnect and resnapshot: old",
            "Terminal operation outcome is unknown: receipt disconnected; do not replay",
        ] {
            let ui = format_user_error_text(raw, LinkPhase::Disconnected);
            assert!(matches!(ui, UiText::Message { .. }), "raw leaked: {raw}");
            assert!(contains_internal_jargon(raw));
        }
    }

    #[test]
    fn request_kind_matrix_silences_background_and_wakes_interactive_and_mutations() {
        let raw = "the daemon lane failed: transport io failed: tls handshake eof";
        assert_eq!(
            evaluate_error_text(RequestKind::BackgroundRead, raw, LinkPhase::Reconnecting),
            FailureDisposition::Silent
        );
        assert_eq!(
            evaluate_error_text(RequestKind::BackgroundRead, raw, LinkPhase::Disconnected),
            FailureDisposition::WakeSilently
        );
        assert_eq!(
            evaluate_error_text(RequestKind::InteractiveRead, raw, LinkPhase::Reconnecting),
            FailureDisposition::WakeSilently
        );
        assert_eq!(
            evaluate_error_text(RequestKind::InteractiveRead, raw, LinkPhase::Disconnected),
            FailureDisposition::WakeAndNotify(UiText::message(MessageId::RequestErrorDisconnected))
        );
        assert_eq!(
            evaluate_error_text(RequestKind::Mutation, raw, LinkPhase::Disconnected),
            FailureDisposition::WakeAndNotify(UiText::message(MessageId::RequestErrorDisconnected))
        );
        assert_eq!(
            evaluate_error_text(
                RequestKind::Mutation,
                "branch already exists",
                LinkPhase::Connected
            ),
            FailureDisposition::Notify(UiText::message(MessageId::RequestErrorConflict))
        );
        for kind in [
            RequestKind::BackgroundRead,
            RequestKind::InteractiveRead,
            RequestKind::Mutation,
        ] {
            assert_eq!(
                evaluate_failure(kind, RequestFailureKind::Cancelled, LinkPhase::Connected),
                FailureDisposition::Silent
            );
            assert_eq!(
                evaluate_failure(
                    kind,
                    RequestFailureKind::Unauthorized,
                    LinkPhase::Reconnecting
                ),
                FailureDisposition::Notify(UiText::message(MessageId::RequestErrorUnauthorized))
            );
        }
        assert!(is_major_unrecoverable_failure(
            &RequestFailureKind::Unauthorized
        ));
        assert!(is_major_unrecoverable_failure(
            &RequestFailureKind::Conflict
        ));
        assert!(is_major_unrecoverable_failure(
            &RequestFailureKind::Unsupported
        ));
        assert!(is_major_unrecoverable_failure(
            &RequestFailureKind::UncertainOutcome
        ));
        assert!(!is_major_unrecoverable_failure(
            &RequestFailureKind::Disconnected
        ));
        assert!(!is_major_unrecoverable_failure(
            &RequestFailureKind::Timeout
        ));
    }

    #[test]
    fn all_error_codes_classify_without_leaking_jargon() {
        for &code in ALL_ERROR_CODES {
            let err = BackendError::new(
                code,
                "RuntimeLease generation mismatch during queue custody release",
            );
            let ui = failure_to_ui_text(&classify_backend_error(&err, LinkPhase::Connected));
            if let UiText::Verbatim(text) = ui {
                assert!(
                    !contains_internal_jargon(&text),
                    "jargon leaked for {code:?}: {text}"
                );
            }
        }
    }

    #[test]
    fn readable_domain_rejection_is_preserved_without_protocol_prefix() {
        let ui = format_user_error_text(
            "the daemon refused the operation: invalid_input: Branch name cannot be empty",
            LinkPhase::Connected,
        );
        assert_eq!(ui, UiText::verbatim("Branch name cannot be empty"));
    }

    #[test]
    fn link_phase_helpers_match_unified_vocabulary() {
        assert!(LinkPhase::Connected.is_connected());
        assert!(LinkPhase::Syncing.is_connected());
        assert!(!LinkPhase::Reconnecting.is_connected());
        assert!(LinkPhase::Connecting.is_recovering());
        assert!(LinkPhase::Reconnecting.is_recovering());
        assert!(LinkPhase::Syncing.is_recovering());
        assert!(!LinkPhase::Disconnected.is_recovering());
        assert_eq!(LinkPhase::Connected.panel_notice_message(), None);
        assert_eq!(
            LinkPhase::Reconnecting.short_message(),
            MessageId::NavigatorHostReconnecting
        );
        assert_eq!(
            LinkPhase::Disconnected.short_message(),
            MessageId::ShellNotConnected
        );
    }
}
