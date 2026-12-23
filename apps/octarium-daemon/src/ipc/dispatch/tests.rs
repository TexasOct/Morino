use std::cell::Cell;

use octarium_wire::{
    catalog::WireCommandResult,
    lifecycle::{WireCommandOutcome, WireRetainedOutcome},
};

use super::*;
use crate::ipc::control::ledger::WorkKind;

#[test]
fn original_registry_command_success_and_failure_stay_observable() {
    let receipt = WireCommandResult::Applied { revision: 9 };
    let success = completed(&receipt);
    assert!(matches!(
        retained::retained_outcome(WorkKind::Command, serde_json::to_value(success).unwrap()),
        WireRetainedOutcome::Command { result: WireCommandOutcome::Completed { body } } if *body == receipt
    ));
    let failure = failed(WireBackendError::new(
        WireErrorCode::StaleRevision,
        "original fence changed",
    ));
    assert!(matches!(
        retained::retained_outcome(WorkKind::Command, serde_json::to_value(failure).unwrap()),
        WireRetainedOutcome::Command { result: WireCommandOutcome::Failed { error } }
            if error.code == WireErrorCode::StaleRevision && error.detail == "original fence changed"
    ));
}

#[test]
fn failure_payload_keeps_detail_separate_from_the_error_code() {
    let detail = "the backend did not answer this observation before its deadline";
    let Outcome::Failed { error } = failed(WireBackendError::new(
        WireErrorCode::DeadlineExceeded,
        detail,
    )) else {
        panic!("expected failure");
    };
    assert_eq!(error.message, detail);
}

#[test]
fn a_pre_admission_busy_is_retried_before_a_handle_exists() {
    let attempts = Cell::new(0);
    let admitted = admit_before_handle(|| {
        attempts.set(attempts.get() + 1);
        if attempts.get() < 3 {
            Err(BackendError::new(ErrorCode::Busy, "admission is busy"))
        } else {
            Ok(7)
        }
    })
    .expect("a later admission succeeds");
    assert_eq!(admitted, 7);
    assert_eq!(attempts.get(), 3);
}

#[test]
fn a_non_busy_pre_admission_error_is_not_retried() {
    let attempts = Cell::new(0);
    let error = admit_before_handle::<()>(|| {
        attempts.set(attempts.get() + 1);
        Err(BackendError::new(
            ErrorCode::InvalidInput,
            "invalid request",
        ))
    })
    .expect_err("the request stays refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(attempts.get(), 1);
}

#[tokio::test]
async fn query_observation_timeout_does_not_cancel_original_request() {
    use std::num::NonZeroUsize;

    use octarium_api::{BackendId, ServiceId, requests::RequestQueue};

    let service = ServiceId {
        backend: BackendId::parse("test").unwrap(),
        epoch: 1,
    };
    let (queue, _receiver) = RequestQueue::bounded(service, NonZeroUsize::MIN);
    let (handle, completion) = queue.admit(()).unwrap();
    assert!(completion.begin_execution().unwrap());
    let error = await_result_async(&handle, Instant::now())
        .await
        .unwrap_err();
    assert_eq!(error.code, WireErrorCode::DeadlineExceeded);

    assert!(completion.complete(Ok(7)).unwrap());
    assert_eq!(
        await_result_async(&handle, Instant::now()).await.unwrap(),
        7
    );
}
