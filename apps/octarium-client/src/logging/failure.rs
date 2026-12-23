//! Finite, privacy-reviewed failure labels; no Display/Debug error parsing.
use octarium_api::ErrorCode;

use crate::{InvalidationReason, management::FailureKind};

macro_rules! api_codes {
    ($($variant:ident => $label:literal),+ $(,)?) => {
        pub(super) const API_CODES: &[&str] = &["none", $($label),+];
        pub(super) fn api_code_label(code: ErrorCode) -> &'static str {
            match code { $(ErrorCode::$variant => $label),+ }
        }
    };
}
api_codes! {
    QueueFull => "queue_full", Closed => "closed", Busy => "busy",
    InvalidInput => "invalid_input", Unsupported => "unsupported",
    WrongBackend => "wrong_backend", StaleService => "stale_service",
    StaleGeneration => "stale_generation", StaleRevision => "stale_revision",
    NotFound => "not_found", SourceMissing => "source_missing", Denied => "denied",
    NotOpen => "not_open", NotRunning => "not_running", Starting => "starting",
    Stopping => "stopping", Backpressure => "backpressure", Cancelled => "cancelled",
    DeadlineExceeded => "deadline_exceeded", Rejected => "rejected",
    ReadFailed => "read_failed", WriteFailed => "write_failed",
    HistoryResetRequired => "history_reset_required",
    SynchronizationFailed => "synchronization_failed", UnknownOutcome => "unknown_outcome",
    ExpiredExtension => "expired_extension", Conflict => "conflict",
    ChangedDuringOperation => "changed_during_operation", PartialTeardown => "partial_teardown",
    WorkerFailed => "worker_failed", UnsupportedEncoding => "unsupported_encoding",
    Binary => "binary", Oversized => "oversized", TooManyLines => "too_many_lines",
    NotRegularFile => "not_regular_file",
}

pub(super) const MANAGEMENT_KINDS: &[&str] = &[
    "none",
    "unavailable",
    "denied",
    "wrong_backend",
    "incompatible",
    "startup",
    "invalid_state",
    "unsupported",
    "io",
    "other",
];

#[derive(Clone, Copy, Debug)]
pub(crate) enum FailureCause {
    Link(InvalidationReason, Option<ErrorCode>),
    Observation(Option<ErrorCode>),
    Api(ErrorCode),
    Management(FailureKind),
    Released,
    LocalState,
}

impl FailureCause {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Link(InvalidationReason::EndOfStream, _) => "end_of_stream",
            Self::Link(InvalidationReason::Protocol, _) => "protocol",
            Self::Link(InvalidationReason::StaleEpoch, _) => "stale_epoch",
            Self::Link(InvalidationReason::Transport, _) => "transport",
            Self::Link(InvalidationReason::ObservationFailed, _) | Self::Observation(_) => {
                "observation_failed"
            }
            Self::Api(_) => "api",
            Self::Management(_) => "management",
            Self::Released => "released",
            Self::LocalState => "local_state",
        }
    }

    pub(super) fn api_code(self) -> Option<ErrorCode> {
        match self {
            Self::Api(code) => Some(code),
            Self::Observation(code) | Self::Link(_, code) => code,
            _ => None,
        }
    }

    pub(super) fn management_kind(self) -> Option<FailureKind> {
        match self {
            Self::Management(kind) => Some(kind),
            _ => None,
        }
    }

    pub(crate) fn is_link(self) -> bool {
        matches!(self, Self::Link(reason, _) if reason != InvalidationReason::ObservationFailed)
    }

    pub(super) fn recovery(self) -> &'static str {
        match self {
            Self::Management(
                FailureKind::Denied | FailureKind::WrongBackend | FailureKind::Incompatible,
            )
            | Self::Api(ErrorCode::Denied | ErrorCode::WrongBackend | ErrorCode::Unsupported) => {
                "review_configuration"
            }
            Self::Observation(_) | Self::Released => "select_again",
            _ => "explicit_reconnect",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_invalidation_retains_the_typed_api_cause() {
        let failure = FailureCause::Link(
            InvalidationReason::StaleEpoch,
            Some(ErrorCode::StaleService),
        );
        assert_eq!(failure.label(), "stale_epoch");
        assert_eq!(failure.api_code(), Some(ErrorCode::StaleService));
        assert!(failure.is_link());
        assert_eq!(failure.recovery(), "explicit_reconnect");
    }
}
