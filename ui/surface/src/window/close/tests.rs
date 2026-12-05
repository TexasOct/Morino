use std::cell::Cell;

use super::*;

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
