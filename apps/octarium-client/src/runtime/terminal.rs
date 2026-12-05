//! Terminal binding allocation, reuse and restored identity custody.

use octarium_ui_terminal::binding::SavedTerminal;

use crate::runtime::*;

impl Connection {
    pub(crate) fn restore_terminal_identity(
        &self,
        workspace: WorkspaceKey,
        id: octarium_domain::workspace::WorkspaceTerminalId,
    ) {
        if let Ok(mut registry) = self.terminals.try_lock() {
            registry.restore_identity(workspace, id);
        }
    }

    pub(crate) fn create_terminal(&self) -> Result<TerminalBinding, String> {
        self.with_terminal_authority(|registry, current, opener| {
            Self::check_terminal_owner(&current.owner)?;
            registry.create(current, opener, None)
        })
    }

    pub(crate) fn create_agent_terminal(
        &self,
        kind: octarium_api::terminal_agents::TerminalAgentKind,
    ) -> Result<TerminalBinding, String> {
        self.with_terminal_authority(|registry, current, opener| {
            Self::check_terminal_owner(&current.owner)?;
            registry.create(current, opener, Some(kind))
        })
    }

    pub(crate) fn restore_terminal(&self, saved: SavedTerminal) -> Result<TerminalBinding, String> {
        self.with_terminal_authority(|registry, current, opener| {
            registry.ensure_saved(current, opener, saved, |owner| {
                Self::check_terminal_owner(owner)
            })
        })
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

    fn with_terminal_authority(
        &self,
        apply: impl FnOnce(
            &mut TerminalRegistry,
            &mut TerminalBinding,
            crate::PtyOpener,
        ) -> Result<TerminalBinding, String>,
    ) -> Result<TerminalBinding, String> {
        let mut slot = self
            .terminal
            .try_lock()
            .map_err(|_| "Terminal owner is busy")?;
        let current = slot.as_mut().ok_or("Terminal workspace is unavailable")?;
        if current.authority_request != self.request.load(Ordering::Acquire) {
            return Err(
                "Terminal workspace acquisition changed; wait for the selected workspace".into(),
            );
        }
        let opener = current.owner.pty_opener();
        let mut registry = self
            .terminals
            .try_lock()
            .map_err(|_| "Terminal registry is busy")?;
        apply(&mut registry, current, opener)
    }

    fn check_terminal_owner(owner: &RemoteWorkspace) -> Result<(), String> {
        if owner.invalidation().is_some() {
            return Err(
                "Terminal workspace acquisition changed; wait for the selected workspace".into(),
            );
        }
        Ok(())
    }

    pub(crate) fn terminal_bindings(&self) -> Option<Vec<TerminalBinding>> {
        self.terminals
            .try_lock()
            .map(|mut registry| registry.active_bindings())
            .ok()
    }

    pub(crate) fn retained_terminal(&self, request: u64) -> Option<TerminalBinding> {
        self.terminals.try_lock().ok()?.retained(request)
    }

    pub(crate) fn terminal(&self) -> Option<TerminalBinding> {
        self.terminal.try_lock().ok()?.clone()
    }
}
