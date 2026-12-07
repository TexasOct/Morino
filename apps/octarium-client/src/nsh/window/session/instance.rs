//! A logical tab can outlive every native composer attached to it. Layout owns
//! placement; the instance owns the identity of the retained reading subtree.
use octarium_api::SessionKey;
pub(crate) use octarium_ui_sessions::window::SessionInstance;

use super::ViewState;

impl ViewState {
    pub(crate) fn session_instances(&self) -> Vec<SessionInstance> {
        self.sessions_window().instances.get()
    }

    pub(in crate::nsh) fn session_hosts_for(
        &self,
        instance: &SessionInstance,
    ) -> nsh_core::prelude::Memo<Vec<crate::nsh::window::session::hosts::SessionHost>> {
        instance.hosts(self.sessions_window().hosts)
    }

    pub(super) fn ensure_instance(&self, key: &SessionKey) {
        let instances = self.sessions_window().instances;
        if !instances.with_untracked(|all| all.iter().any(|instance| instance.key == *key)) {
            instances.update(|all| all.push(SessionInstance { key: key.clone() }));
        }
    }

    // Confirmed close removes the logical reader. A draining native host still
    // requires its mount for IME/ack custody, and a same-key replacement wins.
    pub(super) fn collect_instances(&self) {
        let sessions = self.sessions_window();
        SessionInstance::collect(sessions.instances, sessions.hosts, self.placements);
    }
}
