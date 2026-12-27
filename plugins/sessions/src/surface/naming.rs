//! Session rename API ticket submission and polling backing the TSX rename UI.
use std::{rc::Rc, time::Duration};

use morino_api::SessionKey;
use nsh_core::prelude::*;

use super::worker::SessionBinding;
use crate::{
    bridge::types::RenameStatusDto,
    controller::naming::{RenamePhase, SessionCapture, SessionTicket},
};

struct PendingRename {
    session_key_json: String,
    pending: Signal<bool>,
    completed: Signal<bool>,
    error: Signal<Option<String>>,
    ticket: Signal<Option<SessionTicket>>,
}

#[derive(Clone, Copy)]
pub(crate) struct SessionNaming {
    status: Signal<Option<PendingRename>>,
    owner: Owner,
}

impl SessionNaming {
    pub(super) fn new() -> Self {
        Self {
            status: signal_with(None, SignalEquals::Never),
            owner: Owner::current(),
        }
    }

    pub(crate) fn active(&self) -> bool {
        self.status.with(|slot| {
            let Some(s) = slot.as_ref() else {
                return false;
            };
            let _ = s.pending.get();
            let _ = s.completed.get();
            s.error.with(|_| {});
            true
        })
    }

    pub(crate) fn status_dto(&self) -> Option<RenameStatusDto> {
        self.status.with_untracked(|slot| {
            let s = slot.as_ref()?;
            Some(RenameStatusDto {
                session_key_json: s.session_key_json.clone(),
                pending: s.pending.get_untracked(),
                completed: s.completed.get_untracked(),
                error: s.error.get_untracked(),
            })
        })
    }

    pub(crate) fn submit_rename(
        &self,
        state: &Rc<SessionBinding>,
        key: &SessionKey,
        name: String,
    ) -> Result<(), String> {
        let Some(handle) = &state.handle else {
            return Err("Sessions worker unavailable".to_owned());
        };
        if self
            .status
            .with_untracked(|slot| slot.as_ref().is_some_and(|s| s.pending.get_untracked()))
        {
            return Err("Rename already pending".to_owned());
        }
        let trimmed = name.trim().to_owned();
        if !SessionCapture::validate_title(&trimmed) {
            return Err("Please enter a valid session name".to_owned());
        }
        let Some(capture) = capture_untracked(state, key) else {
            return Err("Session unavailable for rename".to_owned());
        };
        let session_key_json = serde_json::to_string(key).unwrap_or_default();
        let ticket = handle.rename_session(capture, trimmed)?;
        let pending = self.owner.run(|| signal(true));
        let completed = self.owner.run(|| signal(false));
        let error = self.owner.run(|| signal(None));
        let ticket_sig = self
            .owner
            .run(|| signal_with(Some(ticket), SignalEquals::Never));
        self.status.set(Some(PendingRename {
            session_key_json,
            pending,
            completed,
            error,
            ticket: ticket_sig,
        }));
        let naming = *self;
        self.owner.run(|| {
            spawn(async move {
                loop {
                    nsh_core::element::timer(Duration::from_millis(30)).await;
                    let still_pending = naming.poll();
                    crate::bridge::bump_subscriber();
                    if !still_pending {
                        break;
                    }
                }
            });
        });
        Ok(())
    }

    pub(crate) fn clear_status(&self) {
        let is_pending = self
            .status
            .with_untracked(|slot| slot.as_ref().is_some_and(|s| s.pending.get_untracked()));
        if !is_pending {
            self.status.set(None);
        }
    }

    pub(super) fn poll(&self) -> bool {
        let Some((ticket, pending_sig, completed_sig, error_sig)) =
            self.status.with_untracked(|slot| {
                let s = slot.as_ref()?;
                let ticket = untracked(|| s.ticket.try_get()).flatten()?;
                Some((ticket, s.pending, s.completed, s.error))
            })
        else {
            return false;
        };
        match ticket.phase() {
            RenamePhase::Pending => true,
            RenamePhase::Completed => {
                let _ = pending_sig.try_set(false);
                let _ = completed_sig.try_set(true);
                let _ = error_sig.try_set(None);
                let _ = self.status.with_untracked(|slot| {
                    if let Some(s) = slot.as_ref() {
                        let _ = s.ticket.try_set(None);
                    }
                });
                false
            }
            RenamePhase::Failed(err) | RenamePhase::Unknown(err) => {
                let _ = pending_sig.try_set(false);
                let _ = completed_sig.try_set(false);
                let _ = error_sig.try_set(Some(err));
                let _ = self.status.with_untracked(|slot| {
                    if let Some(s) = slot.as_ref() {
                        let _ = s.ticket.try_set(None);
                    }
                });
                false
            }
        }
    }
}

fn capture_untracked(state: &SessionBinding, key: &SessionKey) -> Option<SessionCapture> {
    untracked(|| {
        let scope = state.scope.get();
        let service = scope.service?;
        if scope.workspace.as_ref() != Some(&key.workspace)
            || service.backend != key.workspace.backend
        {
            return None;
        }
        state.window.store.with(|store| {
            let mut matching = store.rows.iter().filter(|row| &row.key == key);
            let row = matching.next()?;
            if matching.next().is_some() {
                return None;
            }
            let opening_incarnation = row.incarnation?;
            Some(SessionCapture {
                request: scope.request,
                service,
                session: key.clone(),
                opening_incarnation,
            })
        })
    })
}
