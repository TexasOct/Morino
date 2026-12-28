//! Reclaim composers after exact retirement or under the window's soft limit.
use nsh_core::prelude::untracked;

use super::{HostId, SessionComposerHost, SessionsWindowState};
use crate::reading::row::SessionRow;

pub enum ComposerReclaim<'a> {
    Retired {
        host: &'a SessionComposerHost,
        published: &'a [SessionRow],
    },
    SoftLimit {
        host: &'a SessionComposerHost,
        required: &'a dyn Fn(&HostId) -> bool,
    },
}

impl ComposerReclaim<'_> {
    pub(super) fn allowed(self) -> bool {
        match self {
            Self::Retired { host, published } => {
                // A frame can still have the revocation effects queued in a batch.
                // Unmounted retired hosts (e.g. after an incarnation transition)
                // can never receive a native revocation callback; reclaim them
                // once no worker-side receipts or IME composition remain.
                let host_gone = !published
                    .iter()
                    .any(|row| row.key == host.id.key && row.incarnation == host.id.incarnation)
                    && host.model.with_untracked(|model| model.sessions.is_empty());
                if !host.retired.get_untracked() || !host_gone {
                    return false;
                }
                if !host.is_mounted() {
                    !host.composer.composing().get_untracked()
                        && !host.composer.has_worker_pending()
                } else {
                    !host.composer.editor_request().editable && !host.composer.retention_pending()
                }
            }
            Self::SoftLimit { host, required } => {
                host.live()
                    && !host.retired.get_untracked()
                    && !host.composer.composing().get_untracked()
                    && !host.composer.retention_pending()
                    && !required(&host.id)
            }
        }
    }
}

impl SessionsWindowState {
    pub fn collect_retired_composers(&self, published: &[SessionRow]) {
        self.hosts.with_untracked(|hosts| {
            for host in hosts {
                if published.iter().any(|row| {
                    row.key == host.id.key
                        && row.incarnation.is_some()
                        && row.incarnation != host.id.incarnation
                }) {
                    host.retired.set(true);
                }
            }
        });
        let removed = self.hosts.with_untracked(|hosts| {
            hosts
                .iter()
                .filter(|host| ComposerReclaim::Retired { host, published }.allowed())
                .cloned()
                .collect()
        });
        self.remove_composers(removed);
    }

    pub fn reclaim_composers(&self, limit: usize, required: impl Fn(&HostId) -> bool) {
        while self.hosts.with_untracked(Vec::len) > limit {
            let victim = self.hosts.with_untracked(|hosts| {
                hosts
                    .iter()
                    .enumerate()
                    .filter(|(_, host)| {
                        ComposerReclaim::SoftLimit {
                            host,
                            required: &required,
                        }
                        .allowed()
                    })
                    .min_by_key(|(index, host)| (host.last_used(), *index))
                    .map(|(_, host)| host.clone())
            });
            let Some(victim) = victim else { return };
            self.remove_composers(vec![victim]);
        }
    }

    fn remove_composers(&self, removed: Vec<SessionComposerHost>) {
        if removed.is_empty() {
            return;
        }
        // Invalidate callbacks before the keyed rows or their owners are disposed.
        for host in &removed {
            host.deactivate();
        }
        untracked(|| {
            self.hosts.update(|hosts| {
                hosts.retain(|host| !removed.iter().any(|old| old.id == host.id));
            });
        });
        self.host_custody
            .borrow_mut()
            .retain(|host| !removed.iter().any(|old| old.id == host.id));
        // Mounted rows dispose their owner in keyed cleanup. Unmounted rows
        // have no keyed lifetime left to wait for.
        for host in removed {
            if !host.is_mounted() {
                host.dispose();
            }
        }
    }
}
