//! The one controller-owned custody allocation and its weak handle.
//!
//! Drafts, Stop/recovery, settings/agent/discovery and child-inspection
//! originals share one allocation and one owner. Views and the connection
//! worker receive only a [`SessionHandle`]: cloning or dropping it neither
//! retains custody nor creates a subscription, consumer or second request
//! ledger. The drafts, queue, actions and inspections modules each add their
//! own operations to the handle.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

use morino_api::{BackendError, ErrorCode, SessionKey, snapshots::SessionSnapshot};

use super::{
    SessionController,
    input::{
        actions::Actions,
        drafts::{DraftFactory, composer::Composers},
        queue::{control::Stops, items::Items, recovery::Recoveries},
    },
    interactions::{inspections::Inspections, steering::Steerings},
};

/// Original observers, local persistence transactions, recovery proofs and
/// observed source facts for every retained session of one workspace.
pub(crate) struct Custody {
    pub(crate) composers: Composers,
    pub(crate) actions: Actions,
    pub(crate) inspections: Inspections,
    pub(crate) steerings: Steerings,
    pub(crate) stops: Stops,
    pub(crate) items: Items,
    pub(crate) recoveries: Recoveries,
    pub(crate) retained_snapshots: HashMap<SessionKey, Arc<SessionSnapshot>>,
}

impl Custody {
    fn open(factory: DraftFactory) -> Arc<Mutex<Self>> {
        let open = factory.open;
        Arc::new(Mutex::new(Self {
            composers: Composers::new(move |key| open(key)),
            actions: Actions::default(),
            inspections: Inspections::default(),
            steerings: Steerings::default(),
            stops: Stops::default(),
            items: Items::default(),
            recoveries: Recoveries::default(),
            retained_snapshots: HashMap::new(),
        }))
    }

    /// Revoke the recovery consumer, discovery adoption and inspection
    /// adoption only. Accepted claim/ACK, Stop, settings, agent and inspection
    /// observers and their receipts remain.
    fn withdraw(&mut self) {
        self.recoveries.withdraw();
        self.actions.withdraw();
        self.inspections.withdraw();
        self.steerings.withdraw();
    }

    fn withdrawn(&self) -> bool {
        self.recoveries.withdrawn() && self.actions.withdrawn()
    }

    fn is_settled(&self) -> bool {
        self.composers.is_settled()
            && self.queue_settled()
            && self.actions.is_settled()
            && self.inspections.is_settled()
            && self.steerings.is_settled()
    }
}

/// Worker-local weak access to the controller's one custody allocation.
///
/// It is never a second owner of draft state or original requests; dropping
/// every controller owner revokes it.
#[derive(Clone, Default)]
pub struct SessionHandle {
    owner: Weak<Mutex<Custody>>,
}

impl SessionHandle {
    pub fn available(&self) -> bool {
        self.owner.strong_count() != 0
    }

    pub(super) fn with<R>(&self, operation: impl FnOnce(&mut Custody) -> R) -> Result<R, String> {
        let owner = self.owner.upgrade().ok_or("Session owner is unavailable")?;
        let mut owner = owner.try_lock().map_err(|_| "Session owner is busy")?;
        Ok(operation(&mut owner))
    }

    /// Drafts, queue and actions have no unsettled original. An unavailable
    /// owner is settled: there is nothing left that this handle could drain.
    pub fn is_settled(&self) -> bool {
        match self.owner.upgrade() {
            Some(owner) => owner.try_lock().is_ok_and(|owner| owner.is_settled()),
            None => true,
        }
    }

    /// Revoke the recovery consumer and discovery adoption; see [`Custody`].
    pub fn withdraw(&mut self) {
        let _ = self.with(Custody::withdraw);
    }
}

impl SessionController {
    pub fn handle(&self) -> SessionHandle {
        SessionHandle {
            owner: self
                .custody
                .as_ref()
                .map(Arc::downgrade)
                .unwrap_or_default(),
        }
    }

    pub fn has_custody(&self) -> bool {
        self.custody.is_some()
    }

    /// Validate the complete handoff before moving either draft or permission
    /// custody. Failure leaves every old observer, tombstone and factory intact.
    /// No map merge, IO reload or command reconstruction occurs after validation.
    pub fn inherit_custody(
        &mut self,
        previous: &mut [Self],
        factory: &mut Option<DraftFactory>,
    ) -> Result<SessionHandle, BackendError> {
        let sources = previous.iter().filter(|owner| owner.has_custody()).count();
        let withdrawn = previous.iter().all(|owner| {
            owner.observation_withdrawn()
                && owner.custody.as_ref().is_none_or(|custody| {
                    custody.try_lock().is_ok_and(|custody| custody.withdrawn())
                })
        });
        if !withdrawn
            || self.custody.is_some()
            || sources > 1
            || (sources == 0 && factory.is_none())
            || (sources == 1 && factory.is_some())
        {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "Session custody transfer is unavailable; original owners retained",
            ));
        }
        self.custody = Some(if sources == 1 {
            previous
                .iter_mut()
                .find_map(|owner| owner.custody.take())
                .expect("validated single custody owner")
        } else {
            Custody::open(factory.take().expect("validated unopened factory"))
        });
        // No remaining fallible admission after ownership starts moving.
        for owner in previous {
            self.permission_decisions
                .inherit(&mut owner.permission_decisions);
            self.extension_responses
                .inherit(&mut owner.extension_responses);
        }
        self.record_permission_removals();
        Ok(self.handle())
    }

    /// Poll only already-owned draft/Open/Send/IO observers; no observation or
    /// permission/recovery registration is created by this call.
    pub fn poll_draft_receipts(&mut self) -> bool {
        !self.poll_draft_changes().is_empty()
    }

    /// Exact sessions changed by already-owned asynchronous draft receipts.
    /// Callers publishing cached rows must invalidate these keys even when the
    /// backend observation cursor did not advance.
    pub fn poll_draft_changes(&mut self) -> Vec<SessionKey> {
        self.custody
            .as_ref()
            .map(|owner| {
                owner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .composers
                    .tick()
            })
            .unwrap_or_default()
    }
}
