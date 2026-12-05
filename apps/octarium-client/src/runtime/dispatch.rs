//! Shared worker mailbox routing and completion of unsent requests on shutdown.

use crate::runtime::*;

impl Worker {
    /// Refuse unsent mailbox work during shutdown. Original executing jobs are
    /// owned separately and are neither canceled nor replayed here.
    pub(super) fn refuse_queued_panes(&mut self) {
        while let Ok(intent) = self.pane_intents.try_recv() {
            match intent {
                PaneIntent::CloseSession(queued) => queued.refuse(),
                PaneIntent::Registry(queued) => queued.refuse(),
                PaneIntent::Daemons(
                    daemons::Command::Connect { result, .. }
                    | daemons::Command::AddUrlAndConnect { result, .. },
                ) => {
                    let _ = result.try_send(Err("The worker stopped before connecting".into()));
                }
                PaneIntent::Daemons(
                    daemons::Command::LoadProfiles { result }
                    | daemons::Command::EditProfiles { result, .. },
                ) => {
                    let _ = result.try_send(Err(
                        "The worker stopped before processing the host profiles".into(),
                    ));
                }
                // Dropping a queued rename completes its unsent ticket.
                _ => {}
            }
        }
    }

    /// Route one bounded batch to the feature that owns each request.
    pub(super) fn pane_commands(&mut self) -> bool {
        let mut changed = false;
        for _ in 0..16 {
            let Ok(intent) = self.pane_intents.try_recv() else {
                break;
            };
            changed = true;
            match intent {
                #[cfg(test)]
                PaneIntent::CreateFile(queued) => queued.dispatch(self),
                PaneIntent::PrepareFileRoot(queued) => queued.dispatch(self),
                PaneIntent::RenameRegistry(queued) => queued.dispatch(self),
                PaneIntent::WorkspaceArchive(action) => self.workspace_archive(action),
                PaneIntent::RemoveProject(action) => self.remove_project(action),
                PaneIntent::HostChange(action) => self.change_host(action),
                PaneIntent::LocalTls(action) => self.local_tls(action),
                PaneIntent::RenameSession(queued) => queued.dispatch(self),
                PaneIntent::CloseSession(queued) => queued.dispatch(&mut self.session_closes),
                PaneIntent::Registry(queued) => queued.dispatch(self),
                PaneIntent::Git(intent) => self.submit_git_intent(*intent),
                PaneIntent::Files(intent) => self.submit_files_intent(intent),
                PaneIntent::Daemons(command) => {
                    let active_disconnect = match &command {
                        daemons::Command::Disconnect { id } => {
                            self.model.selected.as_ref().is_some_and(|key| {
                                self.daemons.profile_backend(id) == Some(&key.backend)
                            })
                        }
                        _ => false,
                    };
                    // An opening workspace has no observation ServiceId yet. Use
                    // its selected backend so removing the host also fences that open.
                    let edited_backend =
                        if matches!(&command, daemons::Command::EditProfiles { .. }) {
                            self.model
                                .selected
                                .as_ref()
                                .map(|key| key.backend.clone())
                                .filter(|backend| self.daemons.owns_backend(backend))
                        } else {
                            None
                        };
                    let detach_startup = self.daemons.handle_command(command, &self.backend);
                    if detach_startup {
                        self.detach_startup_profile();
                    } else if active_disconnect
                        || edited_backend
                            .is_some_and(|backend| !self.daemons.owns_backend(&backend))
                    {
                        self.disconnect_selected_daemon();
                    }
                }
            }
        }
        changed
    }
}
