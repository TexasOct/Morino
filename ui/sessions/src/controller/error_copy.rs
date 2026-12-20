//! Centralized user-facing error separation so internal runtime ownership
//! and transport jargon never leak to UI copy.

use octarium_api::{BackendError, ErrorCode};
use octarium_i18n::message::{MessageId, UiText};

const FORBIDDEN_TERMS: &[&str] = &[
    "stalegeneration",
    "runtimelease",
    "generation mismatch",
    "runtime ownership",
    "incarnation mismatch",
    "queue custody",
    "internal transport error",
    "stalerevision",
    "staleservice",
    "notrunning",
    "unknownoutcome",
    "workerfailed",
];

pub(crate) fn contains_internal_jargon(text: &str) -> bool {
    if octarium_ui_surface::plugin::contains_internal_jargon(text) {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    FORBIDDEN_TERMS.iter().any(|term| lower.contains(term))
}

fn is_auth_failure(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    lower.contains("auth_required")
        || lower.contains("authentication")
        || lower.contains("unauthorized")
        || lower.contains("sign in")
        || lower.contains("re-authenticate")
        || lower.contains("401")
}

fn is_resume_failure(code: ErrorCode, detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    code == ErrorCode::SourceMissing
        || (code == ErrorCode::Unsupported
            && (lower.contains("resume")
                || lower.contains("restore")
                || lower.contains("savedhistory")))
        || lower.contains("cannot restore")
        || lower.contains("could not be restored")
}

pub(crate) fn classify_error_message(error: &BackendError) -> Option<MessageId> {
    if is_auth_failure(&error.detail) {
        return Some(MessageId::SessionErrorAuthRequired);
    }
    if is_resume_failure(error.code, &error.detail) {
        return Some(MessageId::SessionErrorResumeUnavailable);
    }
    match error.code {
        ErrorCode::StaleGeneration
        | ErrorCode::StaleRevision
        | ErrorCode::StaleService
        | ErrorCode::ChangedDuringOperation => Some(MessageId::SessionErrorStateChanged),
        ErrorCode::NotRunning | ErrorCode::Closed | ErrorCode::WorkerFailed => {
            Some(MessageId::SessionErrorDisconnected)
        }
        ErrorCode::UnknownOutcome
        | ErrorCode::PartialTeardown
        | ErrorCode::SynchronizationFailed => Some(MessageId::SessionErrorUnknownOutcome),
        ErrorCode::Busy | ErrorCode::QueueFull | ErrorCode::Backpressure => {
            Some(MessageId::SessionErrorBusy)
        }
        ErrorCode::DeadlineExceeded => Some(MessageId::SessionErrorTimeout),
        ErrorCode::Stopping | ErrorCode::Starting => Some(MessageId::SessionErrorStopping),
        _ => None,
    }
}

pub(crate) fn user_facing_error_ui_text(error: &BackendError) -> UiText {
    if let Some(id) = classify_error_message(error) {
        return UiText::message(id);
    }
    UiText::verbatim(user_facing_error_summary(error))
}

pub(crate) fn user_facing_error_summary(error: &BackendError) -> String {
    if is_auth_failure(&error.detail) {
        return "Sign in to the agent again and retry.".into();
    }
    if is_resume_failure(error.code, &error.detail) {
        return "This session could not be restored. You can still view its history or start a new session.".into();
    }
    match error.code {
        ErrorCode::StaleGeneration
        | ErrorCode::StaleRevision
        | ErrorCode::StaleService
        | ErrorCode::ChangedDuringOperation => "The session state changed. Please try again.".into(),
        ErrorCode::NotRunning | ErrorCode::Closed | ErrorCode::WorkerFailed => {
            "The agent disconnected. Reconnect or try again.".into()
        }
        ErrorCode::UnknownOutcome
        | ErrorCode::PartialTeardown
        | ErrorCode::SynchronizationFailed => {
            "Could not confirm whether the previous action ran. Check the session history before retrying."
                .into()
        }
        ErrorCode::Busy | ErrorCode::QueueFull | ErrorCode::Backpressure => {
            "The session is busy. Wait a moment and try again.".into()
        }
        ErrorCode::DeadlineExceeded => {
            "The operation timed out. Check the session state and try again.".into()
        }
        ErrorCode::Stopping | ErrorCode::Starting => {
            "The session is stopping. Wait for it to finish.".into()
        }
        ErrorCode::Rejected
        | ErrorCode::InvalidInput
        | ErrorCode::Denied
        | ErrorCode::NotFound
        | ErrorCode::Conflict => sanitize_detail(&error.detail, "The action was refused."),
        ErrorCode::NotOpen => "This session is not open.".into(),
        ErrorCode::Unsupported => "This agent does not support that action.".into(),
        ErrorCode::ReadFailed | ErrorCode::WriteFailed => {
            sanitize_detail(&error.detail, "Session storage access failed. Please try again.")
        }
        ErrorCode::Cancelled => "The operation was cancelled.".into(),
        ErrorCode::ExpiredExtension => {
            "This request expired. Review the current session state and try again.".into()
        }
        _ => sanitize_detail(&error.detail, "The operation could not be completed."),
    }
}

pub(crate) fn sanitize_error_detail(code: ErrorCode, detail: &str) -> String {
    if !detail.trim().is_empty()
        && !contains_internal_jargon(detail)
        && matches!(
            code,
            ErrorCode::Rejected
                | ErrorCode::InvalidInput
                | ErrorCode::Denied
                | ErrorCode::NotFound
                | ErrorCode::Conflict
        )
    {
        return detail.trim().to_owned();
    }
    user_facing_error_summary(&BackendError::new(code, detail))
}

fn sanitize_detail(detail: &str, fallback: &str) -> String {
    let trimmed = detail.trim();
    if trimmed.is_empty() || contains_internal_jargon(trimmed) {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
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
    fn user_facing_error_summary_never_exposes_internal_jargon_across_all_error_codes() {
        for &code in ALL_ERROR_CODES {
            for raw in [
                "retained generation no longer matches actual runtime ownership",
                "RuntimeLease generation mismatch",
                "Incarnation mismatch during Queue custody release",
                "Internal transport error: pipe closed",
                "StaleGeneration",
                "",
            ] {
                let err = BackendError::new(code, raw);
                let summary = user_facing_error_summary(&err);
                assert!(
                    !summary.trim().is_empty(),
                    "empty summary for {code:?} / {raw:?}"
                );
                assert!(
                    !contains_internal_jargon(&summary),
                    "internal jargon leaked for {code:?}: {summary}"
                );
                let ui = user_facing_error_ui_text(&err);
                if let UiText::Verbatim(text) = ui {
                    assert!(
                        !contains_internal_jargon(&text),
                        "internal jargon leaked in UiText for {code:?}: {text}"
                    );
                }
            }
        }
    }

    #[test]
    fn auth_resume_and_unknown_outcome_map_to_distinct_localized_messages() {
        assert_eq!(
            classify_error_message(&BackendError::new(
                ErrorCode::Rejected,
                "auth_required: sign in again"
            )),
            Some(MessageId::SessionErrorAuthRequired)
        );
        assert_eq!(
            classify_error_message(&BackendError::new(
                ErrorCode::SourceMissing,
                "native source absent"
            )),
            Some(MessageId::SessionErrorResumeUnavailable)
        );
        assert_eq!(
            classify_error_message(&BackendError::new(
                ErrorCode::UnknownOutcome,
                "Internal transport error"
            )),
            Some(MessageId::SessionErrorUnknownOutcome)
        );
    }

    #[test]
    fn non_jargon_rejected_details_stay_readable_for_domain_refusals() {
        assert_eq!(
            sanitize_error_detail(ErrorCode::Rejected, "abort refused"),
            "abort refused"
        );
        assert_eq!(
            sanitize_error_detail(ErrorCode::StaleGeneration, "generation mismatch"),
            "The session state changed. Please try again."
        );
    }

    #[test]
    fn shared_transport_jargon_never_leaks_from_session_errors() {
        let raw = "the daemon lane failed: transport io failed: tls handshake eof";
        assert!(contains_internal_jargon(raw));
        let sanitized = sanitize_error_detail(ErrorCode::Rejected, raw);
        assert!(!contains_internal_jargon(&sanitized));
    }
}
