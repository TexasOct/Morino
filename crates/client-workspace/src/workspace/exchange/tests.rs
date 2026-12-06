use std::future::ready;

use super::*;

#[test]
fn ticketless_busy_retries_acquire_then_polls_the_original_ticket() {
    let workspace = WireWorkspaceKey {
        backend: "local".into(),
        workspace: "fixture".into(),
    };
    let mut replies = [
        WireWorkspacePoll::Failed {
            ticket: 0,
            error: WireBackendError::new(WireErrorCode::Busy, "registry contended"),
        },
        WireWorkspacePoll::Pending { ticket: 7 },
        WireWorkspacePoll::Failed {
            ticket: 7,
            error: WireBackendError::new(WireErrorCode::Denied, "denied on the original ticket"),
        },
    ]
    .into_iter();
    let mut calls = Vec::new();
    let mut may_have_interest = false;
    let result = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(acquire(
            &workspace,
            |operation, args| {
                calls.push((operation, args));
                ready(Ok::<_, ()>(
                    serde_json::to_value(replies.next().unwrap()).unwrap(),
                ))
            },
            |_| false,
            |_| ready(()),
            &mut may_have_interest,
        ));
    let acquire_args = serde_json::json!({ "workspace": workspace });
    assert_eq!(
        calls,
        [
            (OPERATION_WORKSPACE_ACQUIRE, acquire_args.clone()),
            (OPERATION_WORKSPACE_ACQUIRE, acquire_args),
            (OPERATION_WORKSPACE_POLL, serde_json::json!({ "ticket": 7 })),
        ]
    );
    assert!(
        matches!(result, Err(AcquireError::Daemon(error)) if error.code == WireErrorCode::Denied)
    );
    assert!(!may_have_interest);
}
