//! Bind Terminal admission to the acquired workspace observation.

use octarium_ui_terminal::binding::{Admission, BindingOwner, SavedTerminal};

use crate::runtime::*;

impl BindingOwner for RemoteWorkspace {
    fn observation_service(&self) -> ServiceId {
        self.backend().identity()
    }

    fn is_live(&self) -> bool {
        self.invalidation().is_none()
    }

    fn pty_opener(&self) -> crate::PtyOpener {
        RemoteWorkspace::pty_opener(self)
    }
}

impl Connection {
    fn terminal_admission(&self) -> Admission<'_, RemoteWorkspace> {
        Admission::new(&self.request, &self.terminal, &self.terminals)
    }

    pub(crate) fn restore_terminal_identity(
        &self,
        workspace: WorkspaceKey,
        id: octarium_domain::workspace::WorkspaceTerminalId,
    ) {
        self.terminal_admission().restore_identity(workspace, id);
    }

    pub(crate) fn create_terminal(&self) -> Result<TerminalBinding, String> {
        self.terminal_admission().create(None)
    }

    pub(crate) fn create_agent_terminal(
        &self,
        kind: octarium_api::terminal_agents::TerminalAgentKind,
    ) -> Result<TerminalBinding, String> {
        self.terminal_admission().create(Some(kind))
    }

    pub(crate) fn restore_terminal(
        &self,
        request: u64,
        workspace: &WorkspaceKey,
        observation_service: &ServiceId,
        saved: SavedTerminal,
    ) -> Result<TerminalBinding, String> {
        self.terminal_admission()
            .restore(request, workspace, observation_service, saved)
    }

    #[cfg(test)]
    pub(crate) fn prepare_terminal(&self) -> Result<TerminalBinding, String> {
        if let Some(current) = self.terminal()
            && !current.retired.load(Ordering::Acquire)
            && current
                .controller
                .latest()
                .is_none_or(|v| v.state != octarium_ui_terminal::controller::TerminalState::Closed)
        {
            return Ok(current);
        }
        self.create_terminal()
    }

    pub(crate) fn terminal_bindings(&self) -> Option<Vec<TerminalBinding>> {
        self.terminal_admission().active_bindings()
    }

    pub(crate) fn retained_terminal(&self, request: u64) -> Option<TerminalBinding> {
        self.terminal_admission().retained(request)
    }

    pub(crate) fn terminal(&self) -> Option<TerminalBinding> {
        self.terminal_admission().current()
    }
}
