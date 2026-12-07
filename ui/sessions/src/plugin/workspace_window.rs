//! Workspace window plugin bridging Sessions publications and composer lifecycle.

use nsh_core::prelude::*;
use octarium_ui_plugin::api::workspace_window::WorkspaceWindowPlugin;

use super::{SessionsHandle, SessionsPublication};
use crate::{
    controller::{CreatedSession, mailbox::Watermarks},
    window::SessionsWindowState,
};

pub trait SessionsWindowHost<M: 'static> {
    fn sessions_state(&self) -> &SessionsWindowState;
    fn sessions_connection_present(&self) -> bool;
    fn sessions_handle(&self) -> Option<&SessionsHandle>;
    fn published_model(&self) -> Signal<M>;
    fn request(model: &M) -> u64;
    fn watermarks(model: &M) -> Watermarks;
    fn apply_sessions(model: &mut M, sessions: SessionsPublication, snapshot: bool);
    fn after_model_published(&self);
    fn reconcile_composers(&self);
    fn apply_session_selection(&self, model: &M);
    fn dispatch_created_sessions(&self, created: Vec<CreatedSession>);
    fn poll_creation(&self);
    fn drain_composer_acknowledgements(&self);
}

pub struct SessionsPlugin;

impl<H: SessionsWindowHost<M>, M: Clone + 'static> WorkspaceWindowPlugin<H, M> for SessionsPlugin {
    fn id(&self) -> &'static str {
        "sessions"
    }

    fn on_pre_frame(&self, host: &H) {
        host.reconcile_composers();
    }

    fn on_before_snapshot(&self, host: &H) {
        host.sessions_state().submit_composers();
    }

    fn on_snapshot(&self, host: &H, model: &mut M) {
        if let Some(sessions) = host.sessions_handle() {
            let publication = sessions.take_for_snapshot();
            if publication.scope.request == 0 || publication.scope.request == H::request(model) {
                H::apply_sessions(model, publication.value, true);
            }
        }
    }

    fn after_model_published(&self, host: &H) {
        host.published_model().with_untracked(|model| {
            host.reconcile_composers();
            host.sessions_state()
                .observe_composers(H::watermarks(model));
            host.apply_session_selection(model);
        });
    }

    fn on_frame(&self, host: &H, accepted_snapshot: bool) {
        if !host.sessions_connection_present() {
            return;
        }
        let sessions = host.sessions_handle();
        let model = host.published_model();
        if !accepted_snapshot
            && let Some(scoped) = sessions.and_then(SessionsHandle::try_take)
            && (scoped.scope.request == 0
                || scoped.scope.request == model.with_untracked(H::request))
        {
            model.update(|model| H::apply_sessions(model, scoped.value, false));
            host.after_model_published();
        }
        // Outcomes and editor acknowledgements can arrive even if the frame's
        // workspace publication was rejected.
        let created = sessions
            .map(|sessions| sessions.mailbox().take_created())
            .unwrap_or_default();
        host.dispatch_created_sessions(created);
        host.poll_creation();
        host.drain_composer_acknowledgements();
        host.reconcile_composers();
    }

    fn on_cleanup(&self, host: &H) {
        host.sessions_state().cleanup_composers();
    }
}
