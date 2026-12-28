//! Typed connection failures survive until the diagnostic publication boundary.

use morino_api::BackendError;
use morino_transport::TransportError;

use crate::{InvalidationReason, RemoteError, logging::FailureCause};

pub(super) struct Failure {
    pub(super) cause: FailureCause,
    pub(super) detail: String,
}

impl Failure {
    pub(super) fn new(cause: FailureCause, detail: impl Into<String>) -> Self {
        Self {
            cause,
            detail: detail.into(),
        }
    }
}

impl From<String> for Failure {
    fn from(detail: String) -> Self {
        Self::new(FailureCause::LocalState, detail)
    }
}

impl From<&str> for Failure {
    fn from(detail: &str) -> Self {
        Self::from(detail.to_owned())
    }
}

impl From<BackendError> for Failure {
    fn from(error: BackendError) -> Self {
        Self::new(FailureCause::Api(error.code), error.to_string())
    }
}

impl From<RemoteError> for Failure {
    fn from(error: RemoteError) -> Self {
        use morino_api::ErrorCode;
        let cause = match &error {
            RemoteError::Transport(TransportError::Closed) => {
                FailureCause::Link(InvalidationReason::EndOfStream, None)
            }
            RemoteError::Transport(_) => FailureCause::Link(InvalidationReason::Transport, None),
            RemoteError::Protocol(_) | RemoteError::Decode(_) => {
                FailureCause::Link(InvalidationReason::Protocol, None)
            }
            RemoteError::Handshake(error) => {
                use morino_protocol::RefusalReason;
                use morino_transport::HandshakeError;
                match error {
                    HandshakeError::Transport(TransportError::Closed) => {
                        FailureCause::Link(InvalidationReason::EndOfStream, None)
                    }
                    HandshakeError::Transport(_) => {
                        FailureCause::Link(InvalidationReason::Transport, None)
                    }
                    HandshakeError::Protocol(_) | HandshakeError::UnexpectedFrame { .. } => {
                        FailureCause::Link(InvalidationReason::Protocol, None)
                    }
                    HandshakeError::Refused(refusal) => FailureCause::Api(match refusal.reason {
                        RefusalReason::Unauthorized => ErrorCode::Denied,
                        RefusalReason::VersionMismatch { .. } => ErrorCode::Unsupported,
                        RefusalReason::Busy => ErrorCode::Busy,
                        RefusalReason::ShuttingDown => ErrorCode::Stopping,
                        RefusalReason::InvalidRequest => ErrorCode::InvalidInput,
                    }),
                }
            }
            RemoteError::Operation(error) => FailureCause::Api(error.code),
            RemoteError::Management(error) => FailureCause::Management(error.kind()),
            RemoteError::Timeout => FailureCause::Api(ErrorCode::UnknownOutcome),
            RemoteError::ComposeTimeout { .. } => FailureCause::Api(ErrorCode::DeadlineExceeded),
            RemoteError::Unauthorized(_) => FailureCause::Api(ErrorCode::Denied),
            RemoteError::PendingFull { .. } => FailureCause::Api(ErrorCode::Backpressure),
            RemoteError::Oversized { .. } => FailureCause::Api(ErrorCode::Oversized),
            RemoteError::Unsupported(_) => FailureCause::Api(ErrorCode::Unsupported),
            RemoteError::Closed(_) => FailureCause::Api(ErrorCode::Closed),
            RemoteError::Startup(_) => FailureCause::LocalState,
        };
        Self::new(cause, error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use morino_api::ErrorCode;
    use morino_protocol::{Refusal, RefusalReason};
    use morino_transport::{HandshakeError, TransportError};

    use super::*;

    #[test]
    fn handshake_refusals_keep_configuration_and_transport_causes_distinct() {
        for (reason, expected) in [
            (RefusalReason::Unauthorized, ErrorCode::Denied),
            (RefusalReason::Busy, ErrorCode::Busy),
            (RefusalReason::ShuttingDown, ErrorCode::Stopping),
            (RefusalReason::InvalidRequest, ErrorCode::InvalidInput),
        ] {
            let failure = Failure::from(RemoteError::Handshake(HandshakeError::Refused(Refusal {
                reason,
                message: Some("SECRET must remain presentation only".into()),
                wire_schema: None,
                server_app_version: None,
            })));
            assert!(matches!(failure.cause, FailureCause::Api(code) if code == expected));
        }
        let failure = Failure::from(RemoteError::Handshake(HandshakeError::Transport(
            TransportError::Closed,
        )));
        assert!(matches!(
            failure.cause,
            FailureCause::Link(InvalidationReason::EndOfStream, None)
        ));
    }
}
