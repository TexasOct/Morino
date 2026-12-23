//! External consumer: do not depend on imports or private paths at expansion sites.
use std::{
    cell::Cell,
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use octarium_logging::{
    self as logging, EmitOutcome, IdentityKind, LogContext, LogScope, Logger, LoggingGuard,
    LoggingOptions, start,
};
use serde_json::Value;

mod consumer {
    // Deliberately no EventSpec/FieldSpec/FieldKind/Level imports.
    use octarium_logging::{self as logging, EmitOutcome};
    logging::events! {
        pub static INVENTORY = {
            pub COMPLETE: Info, "octarium::app", "macro.complete", "Operation completed", {
                "count" => Unsigned, "known" => Boolean,
                "outcome" => Label(&["completed", "cancelled"]), "object_ref" => Reference
            };
            pub DETAIL: Trace, "octarium::runtime::wire", "macro.detail", "Observation detail", {};
            pub NOTICE: Warn, "octarium::app", "macro.notice", "Bounded notice", {} advisory true;
            pub FAILURE: Error, "octarium::app", "macro.failure", "Safe failure", {};
            pub DECISION: Debug, "octarium::app", "macro.decision", "Safe decision", {};
        }
    }
    pub fn shadowed_prelude() -> EmitOutcome {
        #[allow(non_snake_case)]
        fn Some(_: u8) -> u8 {
            0
        }
        #[allow(non_upper_case_globals)]
        const None: u8 = 0;
        let _ = (Some(1), None);
        logging::info!(&COMPLETE, count = unsigned(2))
    }
    pub fn emit() -> EmitOutcome {
        logging::info!(
            &COMPLETE,
            count = unsigned(2),
            known = boolean(true),
            outcome = label("completed")
        )
    }
}

fn logger() -> (tempfile::TempDir, LoggingGuard) {
    let root = tempfile::tempdir().unwrap();
    let guard = start(
        LoggingOptions::new()
            .with_directory(root.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while guard.logger().health().text().written() == 0 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    (root, guard)
}
fn scope(logger: &Logger, name: &str) -> LogScope {
    let reference = logger
        .reference(IdentityKind::Operation, None, name)
        .unwrap();
    LogScope::new(
        logger.clone(),
        LogContext::new().with_reference(IdentityKind::Operation, reference),
    )
}
fn current() -> Option<Value> {
    LogScope::capture().map(|scope| serde_json::to_value(scope.context()).unwrap())
}
fn expected(scope: &LogScope) -> Value {
    serde_json::to_value(scope.context()).unwrap()
}

fn observe_uncontended(mut emit: impl FnMut() -> EmitOutcome) -> EmitOutcome {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let outcome = emit();
        if outcome != EmitOutcome::Contended {
            return outcome;
        }
        assert!(Instant::now() < deadline, "logger remained contended");
        std::thread::yield_now();
    }
}

#[test]
fn external_inventory_levels_hygiene_and_lazy_single_evaluation() {
    logging::validate_inventory(consumer::INVENTORY).unwrap();
    assert_eq!(consumer::COMPLETE.level(), logging::Level::Info);
    let (_root, guard) = logger();
    let logger = guard.logger();
    let context = LogContext::new();
    let fields = Cell::new(0);
    let metadata = Cell::new(0);
    assert_eq!(
        logging::event!(
            &consumer::COMPLETE,
            count = unsigned({
                fields.set(1);
                1
            })
        ),
        EmitOutcome::MissingScope
    );
    assert_eq!(consumer::shadowed_prelude(), EmitOutcome::MissingScope);
    assert_eq!(fields.get(), 0);
    assert_eq!(
        logging::event!(&consumer::COMPLETE, {
            fields.set(99);
            |_: &mut logging::EventFields| {}
        }),
        EmitOutcome::MissingScope
    );
    assert_eq!(fields.get(), 0);
    let bound = scope(&logger, "PRIVATE_OPERATION_SENTINEL");
    bound.run(|| {
        assert_eq!(
            logging::warn!(
                &consumer::COMPLETE,
                count = unsigned({
                    fields.set(1);
                    1
                })
            ),
            EmitOutcome::LevelMismatch
        );
        assert_eq!(
            observe_uncontended(|| logging::trace!(&consumer::DETAIL, {
                fields.set(99);
                |_: &mut logging::EventFields| {}
            })),
            EmitOutcome::Filtered
        );
        assert_eq!(fields.get(), 0);
        let _ = logging::warn!(&consumer::NOTICE);
        let _ = logging::error!(&consumer::FAILURE);
        assert_eq!(
            observe_uncontended(|| logging::debug!(&consumer::DECISION)),
            EmitOutcome::Filtered
        );
        observe_uncontended(|| {
            metadata.set(0);
            let outcome = logging::info!(
                {
                    metadata.set(metadata.get() + 1);
                    &consumer::COMPLETE
                },
                count = unsigned({
                    fields.set(fields.get() + 1);
                    3
                })
            );
            assert_eq!(metadata.get(), 1);
            outcome
        });
    });
    assert_eq!(fields.get(), 1);
    let logger_evals = Cell::new(0);
    let context_evals = Cell::new(0);
    let _ = logging::event!(logger: { logger_evals.set(logger_evals.get() + 1); &logger }, context: { context_evals.set(context_evals.get() + 1); &context }; &consumer::COMPLETE, count = unsigned(1));
    assert_eq!(logger_evals.get(), 1);
    assert_eq!(context_evals.get(), 1);
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
}

#[test]
fn nested_return_and_panic_restore_outer_scope_without_borrowing_tls_across_user_code() {
    let (_root, guard) = logger();
    let logger = guard.logger();
    let outer = scope(&logger, "outer");
    let inner = scope(&logger, "inner");
    assert!(current().is_none());
    outer.run(|| {
        assert_eq!(current(), Some(expected(&outer)));
        inner.run(|| {
            assert_eq!(current(), Some(expected(&inner)));
            let _ = consumer::emit();
        });
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            inner.run(|| panic!("controlled unwind"))
        }));
        assert!(panic.is_err());
        assert_eq!(current(), Some(expected(&outer)));
        let captured = LogScope::capture().unwrap();
        std::thread::spawn(move || {
            assert!(current().is_none());
            captured.run(|| assert_eq!(current(), Some(expected(&captured))));
            assert!(current().is_none());
        })
        .join()
        .unwrap();
    });
    assert!(current().is_none());
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
}

fn poll<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    let mut cx = Context::from_waker(Waker::noop());
    future.poll(&mut cx)
}
struct ObservePolls {
    expected: Value,
    polled: bool,
}
impl Future for ObservePolls {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        assert_eq!(current(), Some(self.expected.clone()));
        // Reentrant explicit scopes are legal while the outer future is polling.
        let captured = LogScope::capture().unwrap();
        captured.run(|| assert_eq!(current(), Some(self.expected.clone())));
        if self.polled {
            Poll::Ready(())
        } else {
            self.polled = true;
            Poll::Pending
        }
    }
}

#[test]
fn interleaved_futures_restore_each_poll_and_move_across_threads_without_leakage() {
    let (_root, guard) = logger();
    let logger = guard.logger();
    let a = scope(&logger, "session-a");
    let b = scope(&logger, "session-b");
    let caller = scope(&logger, "poller");
    let mut first = Box::pin(a.instrument(ObservePolls {
        expected: expected(&a),
        polled: false,
    }));
    let mut second = Box::pin(b.instrument(ObservePolls {
        expected: expected(&b),
        polled: false,
    }));
    caller.run(|| {
        assert!(poll(first.as_mut()).is_pending());
        assert_eq!(current(), Some(expected(&caller)));
        assert!(poll(second.as_mut()).is_pending());
        assert_eq!(current(), Some(expected(&caller)));
    });
    assert!(current().is_none());
    std::thread::spawn(move || {
        assert!(poll(first.as_mut()).is_ready());
        assert!(current().is_none());
        assert!(poll(second.as_mut()).is_ready());
        assert!(current().is_none());
    })
    .join()
    .unwrap();
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
}

#[test]
fn async_panic_restores_polling_thread_and_explicit_capture_crosses_channel() {
    let (_root, guard) = logger();
    let logger = guard.logger();
    let bound = scope(&logger, "future");
    let (send, receive) = std::sync::mpsc::channel();
    bound.run(|| send.send(LogScope::capture().unwrap()).unwrap());
    let rebound = receive.recv_timeout(Duration::from_secs(1)).unwrap();
    let mut future = Box::pin(rebound.instrument(async {
        assert!(current().is_some());
        panic!("poll unwind");
    }));
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| poll(future.as_mut()))).is_err()
    );
    assert!(current().is_none());
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
}

#[test]
fn macros_preserve_safe_output_privacy_and_text_json_identity() {
    let (_root, guard) = logger();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    let bound = scope(&logger, "PRIVATE_OPERATION_SENTINEL");
    bound.run(|| {
        let deadline = Instant::now() + Duration::from_secs(1);
        while consumer::emit() != EmitOutcome::Submitted {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    });
    assert_eq!(logger.health().invalid_fields(), 0);
    bound.run(|| {
        let _ = logging::event!(
            &consumer::COMPLETE,
            outcome = label("PRIVATE_UNREVIEWED_LABEL_SENTINEL")
        );
    });
    assert_eq!(logger.health().invalid_fields(), 1);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut text = String::new();
    let mut json = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "log" || e == "jsonl") {
            let data = std::fs::read_to_string(&path).unwrap();
            assert!(!data.contains("PRIVATE_"));
            if path.extension().unwrap() == "log" {
                text.push_str(&data);
            } else {
                json.extend(
                    data.lines()
                        .map(|line| serde_json::from_str::<Value>(line).unwrap()),
                );
            }
        }
    }
    let record = json
        .iter()
        .find(|record| record["event"] == "macro.complete")
        .unwrap();
    assert_eq!(record["context"], expected(&bound));
    assert_eq!(record["fields"]["count"], 2);
    assert_eq!(record["fields"]["known"], true);
    assert!(text.contains(&format!(
        "event=macro.complete record={}",
        record["record_seq"]
    )));
}

#[test]
fn nested_async_await_rebinds_scoped_emission_on_each_poll() {
    let (_root, guard) = logger();
    let logger = guard.logger();
    let outer = scope(&logger, "outer-future");
    let inner = scope(&logger, "inner-future");
    let inner_expected = expected(&inner);
    let outer_expected = expected(&outer);
    let mut future = Box::pin(outer.instrument(async move {
        assert_eq!(current(), Some(outer_expected.clone()));
        inner
            .instrument(async move {
                ObservePolls {
                    expected: inner_expected,
                    polled: false,
                }
                .await;
                let _ = consumer::emit();
            })
            .await;
        assert_eq!(current(), Some(outer_expected));
    }));
    assert!(poll(future.as_mut()).is_pending());
    assert!(current().is_none());
    std::thread::spawn(move || {
        assert!(poll(future.as_mut()).is_ready());
        assert!(current().is_none());
    })
    .join()
    .unwrap();
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
}
