//! The confirmation belongs to one observation. Only the original mailbox
//! may start the operation, and only after confirmation for a running session.
use std::{cell::RefCell, rc::Rc};

use octarium_api::SessionKey;
use octarium_ui_surface::frame::close::{CloseJob, CloseProgress};

use super::worker::SessionBinding;
use crate::{controller::closing::CloseIntent, window::identity::SessionIdentity};

impl SessionBinding {
    fn identity(&self, key: &SessionKey) -> Option<SessionIdentity> {
        let scope = self.scope.get_untracked();
        if scope.workspace.as_ref() != Some(&key.workspace)
            || scope
                .service
                .as_ref()
                .is_none_or(|service| service.backend != key.workspace.backend)
        {
            return None;
        }
        self.window.store.with_untracked(|store| {
            let row = store.row(key)?;
            Some(SessionIdentity {
                key: key.clone(),
                authority_request: scope.request,
                service: scope.service,
                incarnation: row.incarnation,
                generation: row.generation,
                revision: row.revision,
            })
        })
    }

    pub(super) fn begin_close(
        self: &Rc<Self>,
        key: &SessionKey,
        prompt: bool,
    ) -> Result<Option<Box<dyn CloseJob>>, String> {
        let Some(captured) = self.identity(key) else {
            if self.handle.is_none() {
                return Ok(None);
            }
            let scope = self.scope.get_untracked();
            let snapshot_ready = self
                .window
                .store
                .with_untracked(|store| store.snapshot_ready);
            if scope.workspace.as_ref() == Some(&key.workspace)
                && (scope.service.is_none() || !snapshot_ready)
            {
                return Err(
                    "Workspace is offline or still syncing; reconnect before closing this session"
                        .into(),
                );
            }
            // Authoritative snapshot already omits this session, or tab belongs
            // to an unselected stale scope.
            return Ok(None);
        };
        let job = SessionClose {
            binding: self.clone(),
            captured,
            phase: RefCell::new(Phase::Waiting),
        };
        if !prompt {
            job.confirm()?;
        }
        Ok(Some(Box::new(job)))
    }
}

enum Phase {
    Waiting,
    Running(Box<dyn CloseJob>),
    Cancelled,
}

struct SessionClose {
    binding: Rc<SessionBinding>,
    captured: SessionIdentity,
    phase: RefCell<Phase>,
}

impl CloseJob for SessionClose {
    fn poll(&self) -> CloseProgress {
        match &*self.phase.borrow() {
            Phase::Waiting => CloseProgress::Pending,
            Phase::Running(job) => job.poll(),
            Phase::Cancelled => CloseProgress::Cancelled,
        }
    }

    fn confirm(&self) -> Result<(), String> {
        let mut phase = self.phase.borrow_mut();
        if !matches!(*phase, Phase::Waiting) {
            return Err("Session close already settled or admitted".into());
        }
        let target = &self.captured;
        if self.binding.identity(&target.key).as_ref() != Some(target) {
            return Err("The session changed before confirmation".into());
        }
        let handle = self
            .binding
            .handle
            .as_ref()
            .ok_or("Session worker unavailable")?;
        let (intent, receipt) = CloseIntent::capture(
            target.key.workspace.clone(),
            target.key.clone(),
            target.incarnation,
            target.generation,
            target.authority_request,
            target.service.clone(),
        )?;
        handle.close_session(intent)?;
        *phase = Phase::Running(receipt);
        Ok(())
    }

    fn cancel(&self) -> Result<(), String> {
        let mut phase = self.phase.borrow_mut();
        if let Phase::Running(job) = &*phase {
            return job.cancel();
        }
        *phase = Phase::Cancelled;
        Ok(())
    }
}
