//! Cached host-scoped registry and member-activity projection per daemon.

use std::collections::HashMap;

use octarium_api::{
    BackendId, ServiceId, WorkspaceKey, observe::summary::WorkspaceActivity,
    snapshots::RegistrySnapshot,
};
use octarium_ui_workspace::snapshot::{self, MemberFeedState, Snapshot};

use crate::runtime::workspace::backend::{BackendOwner, MemberUpdate};

#[derive(Default)]
pub(super) struct CachedRegistry {
    pub(super) service: Option<ServiceId>,
    pub(super) version: Option<octarium_api::snapshots::RegistryVersion>,
    pub(super) host_name: Option<String>,
    pub(super) projects: Vec<snapshot::ProjectRow>,
    pub(super) workspaces: Vec<snapshot::WorkspaceRow>,
    pub(super) member_backend: Option<BackendId>,
    pub(super) member_feed: MemberFeedState,
    pub(super) member_activity: HashMap<WorkspaceKey, WorkspaceActivity>,
}

impl CachedRegistry {
    pub(super) fn set(&mut self, service: ServiceId, registry: &RegistrySnapshot) {
        if self.member_backend.as_ref() != Some(&service.backend) {
            self.member_activity.clear();
            self.member_feed = MemberFeedState::Unknown;
            self.member_backend = Some(service.backend.clone());
        } else if self.service.as_ref() != Some(&service) {
            self.mark_members_stale();
        }
        self.version = registry.version.clone();
        self.host_name.clone_from(&registry.host_name);
        let (projects, workspaces) = snapshot::project_registry_rows(&service.backend, registry);
        self.service = Some(service);
        self.projects = projects;
        self.workspaces = workspaces;
    }

    pub(super) fn refresh(&mut self, service: &ServiceId, registry: &RegistrySnapshot) -> bool {
        if self.service.as_ref() != Some(service) {
            return false;
        }
        if let Some(current) = &self.version
            && !registry.version.as_ref().is_some_and(|incoming| {
                current.generation == incoming.generation && current.revision < incoming.revision
            })
        {
            return false;
        }
        self.set(service.clone(), registry);
        true
    }

    pub(super) fn project_into(&self, model: &mut Snapshot) {
        model.registry_version = self.version.clone();
        model.projects.clone_from(&self.projects);
        model.workspaces.clone_from(&self.workspaces);
    }

    pub(super) fn clear_authority(&mut self) {
        self.mark_members_stale();
        self.service = None;
    }

    pub(super) fn mark_members_stale(&mut self) -> bool {
        if self.member_feed != MemberFeedState::Live {
            return false;
        }
        self.member_feed = MemberFeedState::Stale;
        true
    }

    pub(super) fn poll_members(&mut self, owner: &mut BackendOwner, connected: bool) -> bool {
        let service = self.service.as_ref().filter(|_| connected);
        match owner.poll_member_activity(service) {
            MemberUpdate::Unchanged => false,
            MemberUpdate::Unavailable => self.mark_members_stale(),
            MemberUpdate::Inventory(next) => {
                let changed =
                    self.member_feed != MemberFeedState::Live || self.member_activity != next;
                self.member_feed = MemberFeedState::Live;
                self.member_activity = next;
                changed
            }
        }
    }
}
