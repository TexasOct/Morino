//! Original settings, atomic Agent creation and command-discovery custody.
//! Records cross the view seam; only the weak [`SessionHandle`] escapes.
use std::{collections::HashMap, sync::Arc};

use morino_api::{BackendHandle, ServiceId, SessionKey, snapshots::SessionSnapshot};
use morino_domain::workspace::ProjectId;

use crate::controller::custody::SessionHandle;

mod completion;
mod picker;
mod settings;
pub use completion::{
    CommandInventory, CompletionView, DiscoveryIntent, DiscoveryState, DiscoveryTarget,
};
pub use picker::{AgentIntent, AgentTarget, AgentView, CreatedSession, advertised};
pub use settings::{SettingsInput, SettingsSlot, SettingsSubmission, SettingsView};

/// Original handles and their outcome/adoption facts move as one custody bundle.
#[derive(Default)]
pub(crate) struct Actions {
    picker: picker::AgentPicker,
    settings: settings::SessionSettings,
    discoveries: completion::Discoveries,
}
impl Actions {
    pub(crate) fn withdraw(&mut self) {
        self.discoveries.withdraw();
    }

    pub(crate) fn withdrawn(&self) -> bool {
        self.discoveries.withdrawn()
    }

    pub(crate) fn is_settled(&self) -> bool {
        self.picker.is_settled() && self.settings.is_settled() && self.discoveries.is_settled()
    }
}

/// Settings, agent and discovery operations on the one custody allocation.
impl SessionHandle {
    fn with_actions<R>(&self, operation: impl FnOnce(&mut Actions) -> R) -> Result<R, String> {
        self.with(|owner| operation(&mut owner.actions))
    }

    pub fn submit_settings(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        connection: u64,
        project: &ProjectId,
        intent: SettingsSubmission,
    ) -> Result<(), String> {
        self.with_actions(|owner| {
            owner
                .settings
                .submit(backend, snapshot, connection, project, intent)
        })?
    }

    pub fn settings_view(
        &self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
        connection: u64,
        project: Option<&ProjectId>,
    ) -> SettingsView {
        self.with_actions(|owner| owner.settings.view(snapshot, service, connection, project))
            .unwrap_or_default()
    }

    pub(crate) fn settings_replacement(
        &self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
        connection: u64,
        project: Option<&ProjectId>,
        cached: &SettingsView,
    ) -> Option<SettingsView> {
        self.with_actions(|owner| {
            owner
                .settings
                .project(snapshot, service, connection, project, Some(cached))
        })
        .unwrap_or_else(|_| {
            let withdrawn = SettingsView::default();
            (cached != &withdrawn).then_some(withdrawn)
        })
    }

    pub fn submit_agent(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        connection: u64,
        project: &ProjectId,
        intent: AgentIntent,
    ) -> Result<(), String> {
        self.with_actions(|owner| {
            owner
                .picker
                .submit(backend, snapshot, connection, project, intent)
        })?
    }

    pub fn agent_view(
        &self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
        connection: u64,
        project: Option<&ProjectId>,
    ) -> AgentView {
        self.with_actions(|owner| owner.picker.view(snapshot, service, connection, project))
            .unwrap_or_default()
    }

    pub fn take_created(&mut self) -> Vec<CreatedSession> {
        self.with_actions(|owner| owner.picker.take_created())
            .unwrap_or_default()
    }

    pub fn poll_agent_results(&mut self) -> bool {
        self.with_actions(|owner| owner.picker.tick() | owner.settings.tick())
            .unwrap_or(false)
    }

    pub fn submit_discovery(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        connection: u64,
        intent: DiscoveryIntent,
    ) -> Result<(), String> {
        self.with_actions(|owner| {
            owner
                .discoveries
                .submit(backend, snapshot, connection, intent)
        })?
    }

    pub fn completion_view(
        &self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
        connection: u64,
    ) -> CompletionView {
        self.with_actions(|owner| owner.discoveries.view(snapshot, service, connection))
            .unwrap_or_default()
    }

    /// Click processing watermark only; not a discovery result or replay grant.
    pub fn acknowledge_discovery(&mut self, session: &SessionKey, submission: u64) {
        let _ = self.with_actions(|owner| {
            owner
                .discoveries
                .acknowledge_submission(session, submission)
        });
    }

    pub(crate) fn reconcile_discovery(
        &mut self,
        connection: u64,
        service: Option<&ServiceId>,
        snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    ) -> Vec<SessionKey> {
        self.with_actions(|owner| owner.discoveries.reconcile(connection, service, snapshots))
            .unwrap_or_default()
    }

    pub(crate) fn poll_discovery(&mut self) -> bool {
        self.with_actions(|owner| owner.discoveries.tick())
            .unwrap_or(false)
    }
}
