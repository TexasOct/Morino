//! Workspace window plugin bridging Sessions publications and composer lifecycle.

use nsh_core::prelude::*;
use octarium_ui_plugin::api::workspace_window::{HostFacts, PublishPhase, WorkspaceWindowPlugin};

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
    fn watermarks(model: &M) -> Watermarks;
    fn apply_sessions(model: &mut M, sessions: SessionsPublication, snapshot: bool);
    fn on_model_published(&self);
    fn reconcile_composers(&self);
    fn apply_session_selection(&self, model: &M);
    fn dispatch_created_sessions(&self, created: Vec<CreatedSession>);
    fn poll_creation(&self);
    fn drain_composer_acknowledgements(&self);
}

pub struct SessionsPlugin;

impl<H: SessionsWindowHost<M>, M: Clone + 'static> WorkspaceWindowPlugin<H, M> for SessionsPlugin {
    fn on_pre_frame(&self, host: &H) {
        host.reconcile_composers();
    }

    fn on_before_snapshot(&self, host: &H) {
        host.sessions_state().submit_composers();
    }

    fn on_snapshot(&self, host: &H, model: &mut M, facts: &HostFacts<'_>) {
        if let Some(sessions) = host.sessions_handle() {
            let publication = sessions.take_for_snapshot();
            if publication.scope.request == 0 || publication.scope.request == facts.request {
                H::apply_sessions(model, publication.value, true);
            }
        }
    }

    fn on_publish(&self, host: &H, model: &mut M, phase: PublishPhase) {
        if phase == PublishPhase::After {
            host.reconcile_composers();
            host.sessions_state()
                .observe_composers(H::watermarks(model));
            host.apply_session_selection(model);
        }
    }

    fn on_frame(&self, host: &H, facts: &HostFacts<'_>) {
        if !host.sessions_connection_present() {
            return;
        }
        let sessions = host.sessions_handle();
        let model = host.published_model();
        if !facts.accepted_snapshot
            && let Some(scoped) = sessions.and_then(SessionsHandle::try_take)
            && (scoped.scope.request == 0 || scoped.scope.request == facts.request)
        {
            model.update(|model| H::apply_sessions(model, scoped.value, false));
            host.on_model_published();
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
