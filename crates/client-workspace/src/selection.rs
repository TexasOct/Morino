//! Correlate workspace publication with the admitted selection request.

use octarium_api::{ServiceId, WorkspaceKey};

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
