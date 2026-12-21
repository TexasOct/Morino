//! Close admission and retirement for a retained terminal binding.
use std::{cell::RefCell, sync::atomic::Ordering};

use octarium_ui_surface::frame::close::{CloseJob, CloseProgress};

use super::Binding;
use crate::controller::TerminalState;

impl<O: 'static> Binding<O> {
    /// Ask to close this binding. A prompt close waits for confirmation before
    /// the process close is admitted; a direct close starts immediately.
    pub fn close(self, id: u64, prompt: bool) -> Result<Option<Box<dyn CloseJob>>, String> {
        let generation = self.controller.generation();
        let state = self.controller.latest().map(|view| view.state);
        if state == Some(TerminalState::Closed) {
            self.retired.store(true, Ordering::Release);
            self.controller.dispose();
            return Ok(None);
        }
        if generation == 0 && state.is_none_or(|state| state == TerminalState::Idle) {
            // No process was ever admitted. Stop future launch before retiring.
            self.retired.store(true, Ordering::Release);
            self.controller.dispose();
            return Ok(None);
        }
        let job = TerminalClose {
            binding: Box::new(self),
            request: id,
            generation,
            phase: RefCell::new(Phase::Waiting),
        };
        if !prompt {
            job.confirm()?;
        }
        Ok(Some(Box::new(job)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Waiting,
    Admitted,
    Cancelled,
}

struct TerminalClose<O> {
    binding: Box<Binding<O>>,
    request: u64,
    generation: u64,
    phase: RefCell<Phase>,
}
impl<O: 'static> CloseJob for TerminalClose<O> {
    fn poll(&self) -> CloseProgress {
        match *self.phase.borrow() {
            Phase::Waiting => CloseProgress::Pending,
            Phase::Cancelled => CloseProgress::Cancelled,
            Phase::Admitted => match self.binding.controller.receipts().close.filter(|receipt| {
                receipt.request == self.request && receipt.generation == self.generation
            }) {
                None => CloseProgress::Pending,
                Some(receipt) => match receipt.result {
                    Ok(()) => {
                        self.binding.retired.store(true, Ordering::Release);
                        CloseProgress::Closed
                    }
                    Err(error) => CloseProgress::Failed(error),
                },
            },
        }
    }

    fn confirm(&self) -> Result<(), String> {
        let mut phase = self.phase.borrow_mut();
        if *phase != Phase::Waiting {
            return Err("Terminal close already settled or admitted".into());
        }
        if self.binding.controller.generation() != self.generation {
            return Err("The terminal changed before confirmation".into());
        }
        self.binding
            .controller
            .close(self.request, self.generation)?;
        *phase = Phase::Admitted;
        Ok(())
    }

    fn cancel(&self) -> Result<(), String> {
        let mut phase = self.phase.borrow_mut();
        if *phase == Phase::Waiting {
            *phase = Phase::Cancelled;
        }
        // A close already admitted to the controller cannot be un-admitted;
        // its custody remains with the frame until the receipt settles.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering as AtomicOrdering},
        },
        thread,
        time::{Duration, Instant},
    };

    use octarium_api::{BackendId, ServiceId, WorkspaceKey};
    use octarium_domain::workspace::{WorkspaceId, WorkspaceTerminalId};
    use octarium_ui_surface::frame::close::CloseProgress;

    use super::*;
    use crate::{
        controller::{TerminalController, TerminalScope, TerminalState},
        pty::{Pty, PtyOpen, PtyRead, PtyStatus},
        runtime::TerminalSize,
    };

    struct FakePty(Arc<AtomicUsize>);
    impl Pty for FakePty {
        fn id(&self) -> u64 {
            7
        }
        fn mapped_cursor(&self) -> u64 {
            0
        }
        fn read(&self, cursor: u64) -> Result<PtyRead, String> {
            Ok(PtyRead {
                bytes: Vec::new(),
                next: cursor,
                gap: false,
                replay_prelude: Vec::new(),
                status: PtyStatus::Running,
                program_status: None,
                agent: None,
            })
        }
        fn split_control(&self) -> Option<Box<dyn Pty>> {
            Some(Box::new(Self(self.0.clone())))
        }
        fn write(&self, _: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn resize(&self, _: TerminalSize) -> Result<(), String> {
            Ok(())
        }
        fn close(&self) -> Result<(), String> {
            self.0.fetch_add(1, AtomicOrdering::SeqCst);
            Ok(())
        }
    }

    struct FakeOpen(Arc<AtomicUsize>);
    impl PtyOpen for FakeOpen {
        fn open_terminal(
            &self,
            _: TerminalSize,
            _: &WorkspaceTerminalId,
        ) -> Result<Box<dyn Pty>, String> {
            Ok(Box::new(FakePty(self.0.clone())))
        }
        fn attach(&self, _: u64) -> Result<Box<dyn Pty>, String> {
            Ok(Box::new(FakePty(self.0.clone())))
        }
    }

    fn wait_for(mut predicate: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !predicate() {
            assert!(Instant::now() < deadline, "terminal close fixture deadline");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn running_binding(closes: Arc<AtomicUsize>) -> Binding<()> {
        let backend = BackendId::parse("local").unwrap();
        let workspace = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let scope = TerminalScope::new(workspace, std::env::temp_dir(), WorkspaceTerminalId::new());
        let opener: crate::pty::PtyOpener = Arc::new(FakeOpen(closes));
        let controller = TerminalController::start().unwrap();
        controller.launch(1, scope.clone(), opener.clone()).unwrap();
        wait_for(|| {
            controller
                .latest()
                .is_some_and(|view| view.state == TerminalState::Running)
        });
        Binding {
            request: 1,
            incarnation: 1,
            authority_request: 1,
            retired: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            controller,
            scope,
            opener,
            agent_intent: None,
            owner: (),
            control_service: ServiceId { backend, epoch: 1 },
        }
    }

    #[test]
    fn a_prompt_close_waits_for_confirmation_and_cancel_keeps_the_terminal_running() {
        let closes = Arc::new(AtomicUsize::new(0));
        let binding = running_binding(closes.clone());
        let observer = binding.clone();

        let job = binding.close(11, true).unwrap().expect("close job");
        assert_eq!(job.poll(), CloseProgress::Pending);
        assert_eq!(
            observer.controller.latest().map(|view| view.state),
            Some(TerminalState::Running),
            "a prompt close must not admit the process close early"
        );
        assert!(observer.controller.receipts().close.is_none());
        assert_eq!(closes.load(AtomicOrdering::SeqCst), 0);

        job.cancel().unwrap();
        assert_eq!(job.poll(), CloseProgress::Cancelled);
        drop(job);
        assert_eq!(closes.load(AtomicOrdering::SeqCst), 0);
        assert!(
            !observer.retired.load(Ordering::Acquire),
            "cancelling a prompt close must keep the binding usable"
        );
        assert_eq!(
            observer.controller.latest().map(|view| view.state),
            Some(TerminalState::Running)
        );
    }

    #[test]
    fn confirming_a_prompt_close_admits_and_settles_the_process_close() {
        let closes = Arc::new(AtomicUsize::new(0));
        let binding = running_binding(closes.clone());
        let observer = binding.clone();

        let job = binding.close(12, true).unwrap().expect("close job");
        job.confirm().unwrap();
        wait_for(|| job.poll() == CloseProgress::Closed);
        assert_eq!(closes.load(AtomicOrdering::SeqCst), 1);
        assert!(observer.retired.load(Ordering::Acquire));
        assert_eq!(
            observer.controller.latest().map(|view| view.state),
            Some(TerminalState::Closed)
        );
    }

    #[test]
    fn a_direct_close_admits_without_waiting_for_confirmation() {
        let closes = Arc::new(AtomicUsize::new(0));
        let binding = running_binding(closes.clone());

        let job = binding.close(13, false).unwrap().expect("close job");
        wait_for(|| job.poll() == CloseProgress::Closed);
        assert_eq!(closes.load(AtomicOrdering::SeqCst), 1);
    }
}
