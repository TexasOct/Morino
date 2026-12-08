use std::cell::{Cell, RefCell};

use super::*;
use crate::window::close::{CloseDecision, CloseHost, CloseJob};

#[derive(Clone, Debug, PartialEq)]
struct Capture(u64);

#[test]
fn window_requirement_reports_unsettled_closes_after_registered_items() {
    let mut queue = CloseQueue::default();
    let prompt = ClosePrompt::default();
    let capture = Capture(1);
    let id = queue.request(3, capture.clone(), prompt.clone()).unwrap();
    assert!(matches!(
        queue.window_requirement(prompt.clone(), vec![]),
        CloseKind::Direct
    ));
    assert_eq!(queue.confirm(id), Some(capture.clone()));
    assert!(queue.fail(id, &capture, "receipt lost".into(), true));

    let registered = ClosePromptItem {
        icon: "loader-circle",
        label: UiText::verbatim("Pending work"),
        danger: false,
    };
    let CloseKind::Confirm(requirement) =
        queue.window_requirement(prompt, vec![registered.clone()])
    else {
        panic!("an unresolved close must require confirmation");
    };
    assert_eq!(
        requirement.items,
        [
            registered,
            ClosePromptItem {
                icon: "clock",
                label: UiText::message(MessageId::WindowCloseClosingPending),
                danger: false,
            }
        ]
    );
}

#[test]
fn unknown_close_keeps_the_original_and_does_not_admit_a_replacement() {
    let scope = 3;
    let original = Capture(1);
    let replacement = Capture(2);
    let mut queue = CloseQueue::default();
    let id = queue
        .request(scope, original.clone(), ClosePrompt::default())
        .unwrap();
    assert_eq!(queue.confirm(id), Some(original.clone()));
    assert_eq!(queue.confirm(id), None);
    assert!(queue.fail(id, &original, "receipt lost".into(), true));
    queue.cancel(id);
    assert_eq!(
        queue.request(scope, replacement.clone(), ClosePrompt::default()),
        None
    );
    assert!(!queue.resolve(id, &replacement));
    assert!(queue.resolve(id, &original));
    assert!(queue.requests.is_empty());
}

#[test]
fn save_decisions_sort_before_process_closes() {
    let mut kinds = [
        CloseKind::Confirm(ClosePrompt::default()),
        CloseKind::Direct,
        CloseKind::Decide(ClosePrompt::default()),
    ];
    kinds.sort_by_key(CloseKind::order);
    assert!(matches!(kinds[0], CloseKind::Decide(_)));
}

struct DecisionJob(Cell<Option<CloseDecision>>);

impl CloseJob for DecisionJob {
    fn poll(&self) -> CloseProgress {
        match self.0.get() {
            None => CloseProgress::Pending,
            Some(CloseDecision::KeepOpen) => CloseProgress::Cancelled,
            Some(_) => CloseProgress::Closed,
        }
    }

    fn decide(&self, decision: CloseDecision) -> Result<(), String> {
        self.0.set(Some(decision));
        Ok(())
    }

    fn needs_decision(&self) -> bool {
        self.0.get().is_none()
    }
}

#[test]
fn erased_handle_polls_the_same_job_across_a_decision() {
    let handle = CloseHandle::new(DecisionJob(Cell::new(None)));
    assert!(handle.needs_decision());
    assert_eq!(handle.poll(), CloseProgress::Pending);
    assert_eq!(handle.poll(), CloseProgress::Pending);
    handle.decide(CloseDecision::KeepOpen).unwrap();
    assert!(!handle.needs_decision());
    assert_eq!(handle.poll(), CloseProgress::Cancelled);
}

struct Receipt(CloseProgress);

impl CloseJob for Receipt {
    fn poll(&self) -> CloseProgress {
        self.0.clone()
    }

    fn decide(&self, _: CloseDecision) -> Result<(), String> {
        unreachable!()
    }
}

#[derive(Default)]
struct Host {
    calls: RefCell<Vec<(&'static str, u8)>>,
    settle_ready: Cell<bool>,
    retained: Cell<bool>,
}

impl CloseHost<u8> for Host {
    fn retained(&self) -> bool {
        self.retained.get()
    }

    fn admit(&self, resource: &u8) -> Result<Option<CloseHandle>, String> {
        self.calls.borrow_mut().push(("admit", *resource));
        let progress = if *resource == 2 {
            CloseProgress::Closed
        } else {
            CloseProgress::Failed {
                error: "original outcome lost".into(),
                unknown: true,
            }
        };
        Ok(Some(CloseHandle::new(Receipt(progress))))
    }

    fn settle(&self, resource: &u8) -> bool {
        self.calls.borrow_mut().push(("settle", *resource));
        self.settle_ready.get()
    }

    fn settle_host(&self, resource: &u8) {
        self.calls.borrow_mut().push(("settle_host", *resource));
    }

    fn cancel(&self) -> bool {
        unreachable!()
    }

    fn fail(&self, error: String, unknown: bool) {
        assert_eq!(error, "original outcome lost");
        assert!(unknown);
        self.calls.borrow_mut().push(("fail", 1));
    }

    fn resolve(&self, _: &[u8]) -> bool {
        unreachable!("unknown outcomes must retain the original close")
    }
}

#[test]
fn settlement_precedes_the_next_admission_and_unknown_does_not_replay() {
    let host = Host::default();
    host.retained.set(true);
    let mut close = CloseExecution::new(vec![1, 2]);
    assert!(close.poll(&host));
    assert!(close.poll(&host));
    assert!(close.completed().is_empty());
    host.settle_ready.set(true);
    assert!(close.poll(&host));
    assert_eq!(close.completed(), &[2]);
    assert!(close.poll(&host));
    assert!(close.poll(&host));
    assert_eq!(close.active().map(|(resource, _)| *resource), Some(1));
    assert_eq!(
        *host.calls.borrow(),
        [
            ("admit", 2),
            ("settle", 2),
            ("settle", 2),
            ("settle_host", 2),
            ("admit", 1),
            ("fail", 1)
        ]
    );
    host.retained.set(false);
    assert!(!close.poll(&host));
}

#[test]
fn duplicate_start_cannot_replace_a_job_with_an_uncertain_outcome() {
    let host = Host::default();
    host.retained.set(true);
    let jobs = CloseJobs::default();
    jobs.start(3, "original", |_| vec![(CloseOrder::Process, 1)]);
    let poll = |id, capture: &&str, execution: &mut CloseExecution<u8>| {
        assert_eq!((id, *capture), (3, "original"));
        execution.poll(&host)
    };
    jobs.poll(poll);
    jobs.poll(poll);
    jobs.start(3, "replacement", |_| {
        panic!("a retained ID must not prepare again")
    });
    jobs.poll(poll);
    assert_eq!(*host.calls.borrow(), [("admit", 1), ("fail", 1)]);

    host.retained.set(false);
    jobs.poll(poll);
    jobs.start(3, "new", |_| vec![(CloseOrder::Process, 2)]);
    jobs.poll(|id, capture, execution| {
        assert_eq!((id, *capture), (3, "new"));
        execution.poll(&host)
    });
    assert_eq!(host.calls.borrow().last(), Some(&("admit", 2)));
}
