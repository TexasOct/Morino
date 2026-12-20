//! Cached host-scoped registry and member-activity projection per daemon.

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use tokio::task::JoinHandle;

use octarium_api::{
    BackendId, ServiceId, WorkspaceKey, observe::summary::WorkspaceActivity,
    snapshots::RegistrySnapshot,
};
use octarium_ui_workspace::snapshot::{self, MemberFeedState, Snapshot};

use crate::runtime::workspace::backend::{BackendOwner, MemberUpdate};

const REGISTRY_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct CachedRegistry {
    pub(super) service: Option<ServiceId>,
    pub(super) version: Option<octarium_api::snapshots::RegistryVersion>,
    pub(super) host_name: Option<String>,
    pub(super) projects: Vec<snapshot::ProjectRow>,
    pub(super) workspaces: Vec<snapshot::WorkspaceRow>,
    pub(super) populated_workspaces: HashSet<WorkspaceKey>,
    pub(super) member_backend: Option<BackendId>,
    pub(super) member_feed: MemberFeedState,
    pub(super) member_activity: HashMap<WorkspaceKey, WorkspaceActivity>,
    next_registry_refresh: Option<Instant>,
    registry_refresh: Option<JoinHandle<Result<(ServiceId, RegistrySnapshot), ()>>>,
}

impl Drop for CachedRegistry {
    fn drop(&mut self) {
        self.cancel_registry_refresh();
    }
}

impl CachedRegistry {
    pub(super) fn cancel_registry_refresh(&mut self) {
        if let Some(task) = self.registry_refresh.take() {
            task.abort();
        }
        self.next_registry_refresh = None;
    }

    pub(super) fn set(&mut self, service: ServiceId, registry: &RegistrySnapshot) {
        if self.service.as_ref() != Some(&service) {
            self.cancel_registry_refresh();
        }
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
        self.populated_workspaces = registry
            .workspaces
            .iter()
            .filter(|ws| !ws.session_ids.is_empty())
            .map(|ws| WorkspaceKey {
                backend: service.backend.clone(),
                workspace: ws.id.clone(),
            })
            .collect();
        self.service = Some(service);
        self.projects = projects;
        self.workspaces = workspaces;
        self.next_registry_refresh = Some(Instant::now() + REGISTRY_REFRESH_INTERVAL);
    }

    pub(super) fn refresh(&mut self, service: &ServiceId, registry: &RegistrySnapshot) -> bool {
        if self.service.as_ref() != Some(service) {
            return false;
        }
        if let Some(current) = &self.version {
            if !registry.version.as_ref().is_some_and(|incoming| {
                current.generation == incoming.generation && current.revision < incoming.revision
            }) {
                return false;
            }
        } else if registry.version.is_none() {
            let (projects, workspaces) =
                snapshot::project_registry_rows(&service.backend, registry);
            if self.projects == projects
                && self.workspaces == workspaces
                && self.host_name == registry.host_name
            {
                return false;
            }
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
        self.cancel_registry_refresh();
        self.mark_members_stale();
        self.populated_workspaces.clear();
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
                let workspace_set_changed = next.len() != self.workspaces.len()
                    || next
                        .keys()
                        .any(|key| !self.workspaces.iter().any(|row| &row.key == key));
                if workspace_set_changed && self.registry_refresh.is_none() {
                    self.next_registry_refresh = Some(Instant::now());
                }
                let changed =
                    self.member_feed != MemberFeedState::Live || self.member_activity != next;
                self.member_feed = MemberFeedState::Live;
                self.member_activity = next;
                changed
            }
        }
    }

    pub(super) fn poll_registry(
        &mut self,
        owner: &BackendOwner,
        connected: bool,
        waker: &Waker,
    ) -> bool {
        if !connected || self.service.is_none() {
            self.cancel_registry_refresh();
            return false;
        }
        if let Some(task) = &mut self.registry_refresh {
            return match Pin::new(task).poll(&mut Context::from_waker(waker)) {
                Poll::Pending => false,
                Poll::Ready(result) => {
                    self.registry_refresh = None;
                    self.next_registry_refresh = Some(Instant::now() + REGISTRY_REFRESH_INTERVAL);
                    match result {
                        Ok(Ok((service, snapshot))) => self.refresh(&service, &snapshot),
                        _ => false,
                    }
                }
            };
        }
        if let Some(service) = self.service.clone()
            && self
                .next_registry_refresh
                .is_some_and(|due| due <= Instant::now())
        {
            self.next_registry_refresh = None;
            if let Ok(control) = owner.control()
                && control.client().closed_reason().is_none()
            {
                let control = control.clone();
                self.registry_refresh = Some(crate::async_runtime::spawn_blocking(move || {
                    control
                        .registry_snapshot_at(&service)
                        .map(|registry| (service, registry))
                        .map_err(|_| ())
                }));
            } else {
                self.next_registry_refresh = Some(Instant::now() + REGISTRY_REFRESH_INTERVAL);
            }
        }
        false
    }

    #[cfg(test)]
    pub(super) fn schedule_registry_refresh_now(&mut self) {
        self.next_registry_refresh = Some(Instant::now());
    }
}
