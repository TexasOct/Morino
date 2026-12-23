//! Correlate workspace publication with the admitted selection request.

use std::sync::Arc;

use octarium_api::{BackendSnapshot, ServiceId, SessionKey, WorkspaceKey};

use crate::{ObservationError, SourceError, WorkspaceLease, WorkspaceOwner};

/// One startup attempt, deferred until the saved workspace's registry answers.
#[derive(Default)]
pub struct StartupSelection {
    settled: bool,
}

impl StartupSelection {
    /// `None` means preferences are pending, and `Some(None)` means they are
    /// loaded with no saved workspace.
    pub fn observe(
        &mut self,
        selected_or_explicit: bool,
        saved: Option<Option<&WorkspaceKey>>,
        present: impl FnOnce(&WorkspaceKey) -> Option<bool>,
    ) -> Option<WorkspaceKey> {
        if self.settled {
            return None;
        }
        if selected_or_explicit {
            self.settled = true;
            return None;
        }
        let Some(workspace) = saved? else {
            self.settled = true;
            return None;
        };
        let exists = present(workspace)?;
        self.settled = true;
        exists.then(|| workspace.clone())
    }
}

/// Borrowed factual projection from the original worker. No commands are issued.
pub struct SelectionPublication<'a> {
    pub request: u64,
    pub workspace: Option<&'a WorkspaceKey>,
    pub service: Option<&'a ServiceId>,
    pub connected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSelection {
    request: u64,
    selected: Option<WorkspaceKey>,
}

impl WorkspaceSelection {
    pub fn connecting(request: u64) -> Self {
        Self {
            request,
            selected: None,
        }
    }

    pub fn request(&self) -> u64 {
        self.request
    }

    pub fn selected(&self) -> Option<&WorkspaceKey> {
        self.selected.as_ref()
    }

    pub fn accept_archived(&mut self, request: u64, workspace: &WorkspaceKey) {
        if self.request == request && self.selected.as_ref() == Some(workspace) {
            self.selected = None;
        }
    }

    pub fn record_admitted(&mut self, request: u64, workspace: WorkspaceKey) {
        self.request = request;
        self.selected = Some(workspace);
    }

    /// Accept only the currently admitted request and target, including A→B→A.
    ///
    /// The worker validates actual acquisition/snapshot authority. This boundary
    /// rejects inconsistent presentation facts without adopting a foreign model.
    /// Original edit proofs and created-session outcomes are separate channels;
    /// callers must drain those even when this method returns false.
    pub fn publish(&self, publication: SelectionPublication<'_>) -> bool {
        publication.request == self.request
            && publication.workspace == self.selected.as_ref()
            && publication.service.is_none_or(|service| {
                publication.connected
                    && service.epoch != 0
                    && publication
                        .workspace
                        .is_some_and(|workspace| workspace.backend == service.backend)
            })
    }
}

/// Identity and restore demand carried with a foreground open, including when
/// the work was originally started by prewarm.
pub struct SelectionRequest {
    pub request: u64,
    pub key: WorkspaceKey,
    pub hints: Vec<SessionKey>,
}

pub struct Opening<'a> {
    pub admitted_request: u64,
    pub worker_request: u64,
    pub target: Option<&'a WorkspaceKey>,
}

impl Opening<'_> {
    pub fn accepts(&self, selection: &SelectionRequest) -> bool {
        self.matches(selection.request, &selection.key)
    }

    /// Check both the admitted and staged request before exposing the workspace.
    pub fn matches(&self, request: u64, key: &WorkspaceKey) -> bool {
        self.admitted_request == request
            && self.worker_request == request
            && self.target == Some(key)
    }
}

/// A validated observation held while its feature owners attach to the lease.
#[must_use]
pub struct ObservedLease<W> {
    lease: Arc<W>,
    request: u64,
}

impl<W: WorkspaceLease> ObservedLease<W> {
    pub fn validate(
        lease: &Arc<W>,
        selection: &SelectionRequest,
        daemon: &ServiceId,
        service: &ServiceId,
        snapshot: Option<&BackendSnapshot>,
    ) -> Result<Self, ObservationError<W::Error>> {
        let actual = lease
            .daemon_service()
            .map_err(|error| ObservationError::Source(SourceError::Lease(error)))?;
        if lease.key() != &selection.key || &actual != daemon {
            return Err(ObservationError::Source(SourceError::Changed));
        }
        if let Some(snapshot) = snapshot {
            validate_snapshot(snapshot, service, &selection.key)
                .map_err(ObservationError::Snapshot)?;
        }
        Ok(Self {
            lease: lease.clone(),
            request: selection.request,
        })
    }

    /// Publish only a live lease still owned by the admitted foreground selection.
    pub fn publish(self, owner: &WorkspaceOwner<W>, opening: Opening<'_>) -> bool {
        if !opening.matches(self.request, self.lease.key()) || self.lease.is_invalidated() {
            return false;
        }
        owner.remember(&self.lease);
        true
    }
}

pub fn validate_snapshot(
    snapshot: &BackendSnapshot,
    service: &ServiceId,
    key: &WorkspaceKey,
) -> Result<(), String> {
    if &snapshot.cursor.service != service
        || service.epoch == 0
        || service.backend != key.backend
        || snapshot
            .sessions
            .iter()
            .any(|session| session.key.workspace != *key)
    {
        return Err("Daemon returned a foreign service or workspace snapshot".into());
    }
    Ok(())
}

pub fn retain_readings(
    selected: Option<&WorkspaceKey>,
    target: &WorkspaceKey,
    has_service: bool,
    connected: bool,
    has_readings: bool,
) -> bool {
    selected == Some(target) && (!has_service || !connected) && has_readings
}

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;

    use super::*;

    #[test]
    fn startup_selection_waits_for_registry_and_settles_once() {
        let key = WorkspaceKey {
            backend: BackendId::parse("backend").unwrap(),
            workspace: WorkspaceId::parse("saved").unwrap(),
        };
        let mut startup = StartupSelection::default();
        assert_eq!(startup.observe(false, None, |_| unreachable!()), None);
        assert_eq!(startup.observe(false, Some(Some(&key)), |_| None), None);
        assert_eq!(
            startup.observe(false, Some(Some(&key)), |_| Some(true)),
            Some(key.clone())
        );
        assert_eq!(
            startup.observe(false, Some(Some(&key)), |_| unreachable!()),
            None
        );
        let mut startup = StartupSelection::default();
        assert_eq!(
            startup.observe(true, Some(Some(&key)), |_| unreachable!()),
            None
        );
        assert_eq!(
            startup.observe(false, Some(Some(&key)), |_| unreachable!()),
            None
        );
    }
}
