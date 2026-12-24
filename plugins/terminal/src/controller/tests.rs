use std::{sync::atomic::AtomicUsize, thread};

use octarium_api::BackendId;
use octarium_domain::workspace::WorkspaceId;

use super::*;
use crate::pty::{Pty, PtyOpen};

struct RejectedOpen(AtomicUsize);
impl PtyOpen for RejectedOpen {
    fn open_terminal(
        &self,
        _: TerminalSize,
        _: &WorkspaceTerminalId,
    ) -> Result<Box<dyn Pty>, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("original uncertain launch receipt".into())
    }
    fn attach(&self, _: u64) -> Result<Box<dyn Pty>, String> {
        panic!("must not attach")
    }
}
#[test]
fn repeated_concurrent_open_retains_first_admission_even_after_failed_publication() {
    let controller = TerminalController::start().unwrap();
    let opener = Arc::new(RejectedOpen(AtomicUsize::new(0)));
    let scope = TerminalScope::new(
        WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        },
        std::env::temp_dir(),
        WorkspaceTerminalId::new(),
    );
    thread::scope(|threads| {
        for _ in 0..16 {
            let controller = &controller;
            let scope = scope.clone();
            let opener = opener.clone();
            threads.spawn(move || controller.launch_once(41, scope, opener).unwrap());
        }
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if controller
            .latest()
            .is_some_and(|view| view.state == TerminalState::Failed)
        {
            break;
        }
        assert!(Instant::now() < deadline, "original launch did not settle");
        thread::sleep(TURN);
    }
    let generation = controller.generation();
    let receipt = controller.receipts();
    for _ in 0..16 {
        controller
            .launch_once(41, scope.clone(), opener.clone())
            .unwrap();
    }
    thread::sleep(TURN * 3);
    assert_eq!(opener.0.load(Ordering::SeqCst), 1);
    assert_eq!(controller.generation(), generation);
    assert_eq!(controller.receipts(), receipt);
    assert!(controller.launch(42, scope, opener).is_err());
}
