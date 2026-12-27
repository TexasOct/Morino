use std::{
    cell::{Cell, RefCell},
    time::Duration,
};

use morino_api::{BackendId, WorkspaceKey};
use morino_domain::workspace::WorkspaceId;
use nsh_core::element::reactive::{Runtime, create_root};

use super::*;
use crate::FilesTreePath;

#[derive(Default)]
struct Ticket {
    ready: Cell<bool>,
    withdrawn: Cell<bool>,
    sent: RefCell<Vec<(String, FileCreateKind)>>,
}

impl Ticket {
    fn progress(&self) -> Result<Option<PreparationSnapshot>, BackendError> {
        Ok(Some(PreparationSnapshot {
            phase: if self.withdrawn.get() {
                PreparationPhase::Finished
            } else if self.ready.get() {
                PreparationPhase::Ready
            } else {
                PreparationPhase::Capturing
            },
            has_authority: self.ready.get(),
            ready_until: Some(Instant::now() + Duration::from_secs(5)),
            error: None,
            execution: None,
        }))
    }

    fn confirm(&self, name: String, kind: FileCreateKind) -> Result<(), BackendError> {
        assert!(self.ready.get() && !self.withdrawn.get());
        self.sent.borrow_mut().push((name, kind));
        Ok(())
    }

    fn withdraw(&self) {
        self.withdrawn.set(true);
    }
}

fn start(controller: &CreateController, ticket: Rc<Ticket>) -> Naming {
    let backend = BackendId::parse("create-test").unwrap();
    let path = FilesTreePath::Root;
    let key = TreeProjectionKey::Node(path.clone());
    let target = CreateTarget {
        scope: FilesScope {
            workspace: WorkspaceKey {
                backend: backend.clone(),
                workspace: WorkspaceId::parse("original").unwrap(),
            },
            request: 3,
            incarnation: 2,
        },
        key: key.clone(),
        path,
        kind: TreeProjectionKind::Directory,
        create_kind: FileCreateKind::Directory,
    };
    controller
        .start(
            ServiceId { backend, epoch: 9 },
            target,
            key,
            Rc::new(|| {}),
            || {
                Ok(Preparation::bind(
                    ticket,
                    Ticket::progress,
                    Ticket::confirm,
                    Ticket::withdraw,
                ))
            },
        )
        .unwrap();
    let naming = controller.active().get_untracked().unwrap();
    naming.value.set("  exact name  ".into());
    naming
}

fn tick(controller: &CreateController, target_current: bool) {
    controller.tick(
        || false,
        |_, _| target_current,
        || false,
        |_| true,
        |_| panic!("no durable success"),
    );
}

#[test]
fn enter_during_capture_confirms_once_with_the_exact_name_and_kind() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (_owner, controller) = create_root(CreateController::default);
    let ticket = Rc::new(Ticket::default());
    start(&controller, ticket.clone());
    controller.submit(false, |_, _| true);
    controller.submit(false, |_, _| true);
    tick(&controller, true);
    assert!(ticket.sent.borrow().is_empty());
    ticket.ready.set(true);
    tick(&controller, true);
    tick(&controller, true);
    assert_eq!(
        &*ticket.sent.borrow(),
        &[("  exact name  ".into(), FileCreateKind::Directory)]
    );
}

#[test]
fn dismissal_or_target_loss_withdraws_queued_confirmation_without_sending() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    for dismiss in [false, true] {
        let (_owner, controller) = create_root(CreateController::default);
        let ticket = Rc::new(Ticket::default());
        let naming = start(&controller, ticket.clone());
        controller.submit(false, |_, _| true);
        if dismiss {
            controller.dismiss(|_, _| false);
        }
        ticket.ready.set(true);
        tick(&controller, dismiss);
        assert!(ticket.withdrawn.get());
        assert!(ticket.sent.borrow().is_empty());
        assert!(!controller.is_current(&naming.token));
        assert!(controller.active().get_untracked().is_none());
    }
}

#[test]
fn ime_composition_does_not_withdraw_active_create_ticket() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (_owner, controller) = create_root(CreateController::default);
    let ticket = Rc::new(Ticket::default());
    let naming = start(&controller, ticket.clone());
    ticket.ready.set(true);
    tick(&controller, true);

    naming.composing.set(true);
    naming.value.set("test".into());
    tick(&controller, true);
    assert!(
        !ticket.withdrawn.get(),
        "IME composition must not withdraw the active file-create ticket"
    );

    controller.submit(true, |_, _| true);
    assert!(
        ticket.sent.borrow().is_empty(),
        "submit must wait while IME composition is active"
    );

    naming.composing.set(false);
    controller.submit(false, |_, _| true);
    assert_eq!(
        &*ticket.sent.borrow(),
        &[("test".into(), FileCreateKind::Directory)]
    );
}
