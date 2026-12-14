//! The production `Backend` and `RemoteWorkspace` facade over a daemon connection.

mod remote_backend;
pub(super) mod shared_observation;
mod workspace;

pub use remote_backend::RemoteBackend;
pub(crate) use remote_backend::map_request_error;
#[cfg(any(test, feature = "service-tests"))]
pub(crate) use remote_backend::remote_failed;
pub use workspace::RemoteWorkspace;

#[cfg(test)]
#[cfg(unix)]
#[path = "backend/tests/permission_tests.rs"]
mod permission_tests;
#[cfg(test)]
#[path = "backend/tests/query_tests.rs"]
mod query_tests;

#[cfg(test)]
mod test_imports {
    pub(super) use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::Duration,
    };

    pub(super) use octarium_api::{
        Backend, BackendError, Command, CommandResult, ErrorCode, Query, QueryResult,
        RequestHandle, ServiceId, WorkspaceKey,
        events::{BackendEvent, SubscriptionSource},
        identity::EventCursor,
        requests::RequestSequence,
    };
    pub(super) use octarium_sync::PoisonExt;
    pub(super) use octarium_ui_workspace::transport::{
        commands::QueuedCommand, query_queue::Queries, recovery::Recoveries,
    };
    pub(super) use octarium_wire::{
        ids::WireWorkspaceKey,
        lifecycle::{WireSubscribeResult, WireSubscriptionEventBody},
    };

    pub(super) use super::remote_backend::{
        all_subscription_resources, apply_event, event_loop_async, publish_observation,
        request_failed, validate_fresh_snapshot,
    };
    pub(super) use crate::ipc::remote::{Invalidation, InvalidationReason, RemoteError};
}

#[cfg(test)]
mod tests {
    use super::test_imports::*;
    use super::*;
    #[cfg(unix)]
    mod command_order;
    mod observation;
    mod receipts;
    #[cfg(unix)]
    mod recovery;
    mod session_updates;

    #[test]
    fn failed_observation_is_invalidated_before_closed_subscribers_wake() {
        use std::{num::NonZeroUsize, sync::atomic::AtomicUsize};

        use octarium_api::{events::SubscriptionPoll, identity::BackendId};
        let source = SubscriptionSource::<BackendEvent>::new(EventCursor {
            service: ServiceId {
                backend: BackendId::parse("bridge-test").unwrap(),
                epoch: 1,
            },
            revision: 0,
        });
        let invalidation = Arc::new(Mutex::new(None::<Invalidation>));
        let observed = Arc::new(AtomicUsize::new(0));
        let reader = source
            .subscribe(
                NonZeroUsize::new(1).unwrap(),
                Some(Arc::new({
                    let invalidation = invalidation.clone();
                    let observed = observed.clone();
                    move || {
                        if invalidation.lock().unwrap().is_some() {
                            observed.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                })),
            )
            .unwrap();
        assert!(!publish_observation(
            Err(BackendError::new(
                ErrorCode::SynchronizationFailed,
                "refresh failed"
            )),
            &source,
            &invalidation
        ));
        assert_eq!(
            observed.load(Ordering::Relaxed),
            1,
            "owner must see the failure before close wakes it"
        );
        assert!(matches!(
            reader.try_poll().unwrap(),
            SubscriptionPoll::Closed
        ));
        let failure = invalidation.lock().unwrap().clone().unwrap();
        assert_eq!(failure.reason, InvalidationReason::ObservationFailed);
        assert_eq!(failure.error_code, Some(ErrorCode::SynchronizationFailed));
        assert!(failure.detail.contains("refresh failed"));
    }

    #[test]
    fn remote_failures_keep_actionable_error_codes() {
        assert_eq!(
            remote_failed(RemoteError::Closed("stale".to_owned())).code,
            ErrorCode::Closed
        );
        assert_eq!(
            remote_failed(RemoteError::PendingFull { limit: 256 }).code,
            ErrorCode::Backpressure
        );
        assert_eq!(
            remote_failed(RemoteError::Oversized { limit: 16 }).code,
            ErrorCode::Oversized
        );
        assert_eq!(
            remote_failed(RemoteError::Unsupported("not served".to_owned())).code,
            ErrorCode::Unsupported
        );
        assert_eq!(
            remote_failed(RemoteError::ComposeTimeout {
                workspace: "ws".to_owned(),
                seconds: 60,
            })
            .code,
            ErrorCode::DeadlineExceeded
        );
        assert_eq!(
            remote_failed(RemoteError::Timeout).code,
            ErrorCode::UnknownOutcome
        );
        assert_eq!(
            remote_failed(RemoteError::Transport(
                octarium_transport::TransportError::Closed
            ))
            .code,
            ErrorCode::UnknownOutcome
        );
    }
}
