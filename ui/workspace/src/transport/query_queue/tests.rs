use std::sync::{Mutex, mpsc};

use octarium_api::{BackendId, RequestPoll, ServiceId, SessionKey};
use octarium_domain::{SessionId, workspace::WorkspaceId};

use super::*;

#[test]
fn session_snapshot_is_not_queued_behind_slow_discovery() {
    let backend = BackendId::parse("query-scheduling-test").unwrap();
    let workspace = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::parse("workspace").unwrap(),
    };
    let service = ServiceId { backend, epoch: 1 };
    let (entered, observed) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let gate = Arc::new(Mutex::new(gate));
    let queries = Queries::start_async(
        RequestSequence::new(service),
        NonZeroUsize::new(2).unwrap(),
        Arc::new(move |sequence, query| {
            let entered = entered.clone();
            let gate = gate.clone();
            Box::pin(async move {
                octarium_ui_core::ipc::async_runtime::spawn_blocking(move || {
                    entered
                        .send((sequence, matches!(query, Query::Session { .. })))
                        .unwrap();
                    if matches!(query, Query::DiscoverSessions { .. }) {
                        gate.lock().unwrap().recv().unwrap();
                    }
                    Ok(QueryResult::Sessions(Vec::new()))
                })
                .await
                .unwrap()
            })
        }),
    );
    let discovery = queries
        .submit(Query::DiscoverSessions {
            workspace: workspace.clone(),
        })
        .unwrap();
    let (discovery_sequence, _) = observed.recv_timeout(Duration::from_secs(1)).unwrap();
    let summary = queries
        .submit(Query::Session {
            session: SessionKey {
                workspace,
                session: SessionId::new("new-session"),
            },
        })
        .unwrap();
    let before_release = observed.recv_timeout(Duration::from_secs(1));
    // Always release/join the earlier request, even when the regression fails.
    release.send(()).unwrap();
    assert!(matches!(
        discovery.wait_timeout(Duration::from_secs(1)).unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(matches!(
        summary.wait_timeout(Duration::from_secs(1)).unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let (summary_sequence, is_session) =
        before_release.expect("session summary was blocked behind discovery");
    assert!(is_session);
    assert_ne!(
        summary_sequence, discovery_sequence,
        "both lanes must share correlation IDs"
    );
}
