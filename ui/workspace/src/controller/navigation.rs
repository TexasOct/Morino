use octarium_api::{RequestId, ServiceId, WorkspaceKey, workspace::drafts::ClientWindowId};

use super::{Refusal, WorkspaceController};

/// A window's original observation request, not a session or PTY lease.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub window: ClientWindowId,
    pub workspace: WorkspaceKey,
    pub generation: u64,
    pub request: RequestId,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SwitchEffects {
    /// In order: checkpoint the previous committed layout, withdraw only that
    /// window's panel/observation interest, then acquire `observe`.
    pub previous: Option<Selection>,
    pub observe: Selection,
}

/// Read the most recent committed layout at effect application, not at switch
/// start or from the observation response. Recheck the ticket at publication.
#[derive(Debug, PartialEq, Eq)]
pub struct RestoreLayout(pub Selection);

impl WorkspaceController {
    pub fn switch(
        &mut self,
        window: ClientWindowId,
        workspace: WorkspaceKey,
        request: RequestId,
    ) -> Result<SwitchEffects, Refusal> {
        if workspace.backend != request.service.backend {
            return Err(Refusal::WrongScope);
        }
        self.tab_fence(&workspace)?;
        let observe = Selection {
            window: window.clone(),
            workspace,
            generation: self.next_serial()?,
            request,
        };
        let previous = self.navigation.insert(window, observe.clone());
        Ok(SwitchEffects { previous, observe })
    }

    pub fn observation_ready(
        &self,
        receipt: &Selection,
        current: &ServiceId,
    ) -> Option<RestoreLayout> {
        (current == &receipt.request.service
            && self.navigation.get(&receipt.window) == Some(receipt)
            && self.tab_fence(&receipt.workspace).is_ok())
        .then(|| RestoreLayout(receipt.clone()))
    }

    /// Window closure revokes focus authority without retiring runtime work.
    pub fn close_window(&mut self, window: &ClientWindowId) -> Option<Selection> {
        self.navigation.remove(window)
    }
}
