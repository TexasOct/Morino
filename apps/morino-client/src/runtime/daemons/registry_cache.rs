//! Cached host-scoped registry and member-activity projection per daemon.

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
    time::Instant,
};

use morino_api::{
    BackendId, ServiceId, SessionKey, WorkspaceKey,
    notifications::{NotificationBaseline, NotificationDelta},
    observe::summary::{MemberSummary, WorkspaceActivity},
    snapshots::{RegistrySnapshot, RegistryVersion},
};
use morino_ui_core::runtime::activity::{ClientActivityMode, PlatformSyncPolicy};
use morino_ui_workspace::snapshot::{self, MemberFeedState, Snapshot};
use morino_wire::{host_agents::WireHostAgentsSnapshot, surface::WireSurfaceSnapshot};
use tokio::task::JoinHandle;

use crate::{
    ipc::notifications::NotificationStreamUpdate,
    runtime::workspace::backend::{BackendOwner, HostAgentsUpdate, MemberUpdate, SurfaceUpdate},
};

#[derive(Default)]
pub(super) struct CachedRegistry {
    pub(super) service: Option<ServiceId>,
    pub(super) version: Option<RegistryVersion>,
    pub(super) host_name: Option<String>,
    pub(super) projects: Vec<snapshot::ProjectRow>,
    pub(super) workspaces: Vec<snapshot::WorkspaceRow>,
    pub(super) populated_workspaces: HashSet<WorkspaceKey>,
    pub(super) member_backend: Option<BackendId>,
    pub(super) member_feed: MemberFeedState,
    pub(super) member_activity: HashMap<WorkspaceKey, WorkspaceActivity>,
    pub(super) member_summaries: HashMap<SessionKey, MemberSummary>,
    pub(super) surface_snapshot: Option<Arc<WireSurfaceSnapshot>>,
    pub(super) surface_supported: bool,
    pub(super) host_agents_snapshot: Option<Arc<WireHostAgentsSnapshot>>,
    pub(super) host_agents_supported: bool,
    pub(super) notifications_baseline: Option<Arc<NotificationBaseline>>,
    pub(super) notifications_supported: bool,
    pub(super) notifications_push_supported: bool,
    pub(super) pending_notification_deltas: Vec<NotificationDelta>,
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
            self.member_summaries.clear();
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
        self.next_registry_refresh =
            Some(Instant::now() + PlatformSyncPolicy::current().registry_foreground_interval);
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
        self.surface_snapshot = None;
        self.surface_supported = false;
        self.host_agents_snapshot = None;
        self.host_agents_supported = false;
        self.notifications_baseline = None;
        self.notifications_supported = false;
        self.notifications_push_supported = false;
        self.pending_notification_deltas.clear();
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
                let workspace_set_changed = next.activity.len() != self.workspaces.len()
                    || next
                        .activity
                        .keys()
                        .any(|key| !self.workspaces.iter().any(|row| &row.key == key));
                if workspace_set_changed && self.registry_refresh.is_none() {
                    self.next_registry_refresh = Some(Instant::now());
                }
                let changed = self.member_feed != MemberFeedState::Live
                    || self.member_activity != next.activity
                    || self.member_summaries != next.summaries;
                self.member_feed = MemberFeedState::Live;
                self.member_activity = next.activity;
                self.member_summaries = next.summaries;
                changed
            }
        }
    }

    pub(super) fn poll_surface(&mut self, owner: &mut BackendOwner, connected: bool) -> bool {
        let supported = connected && owner.supports_surface_sync();
        let mut changed = self.surface_supported != supported;
        self.surface_supported = supported;
        if !supported {
            if self.surface_snapshot.take().is_some() {
                changed = true;
            }
            return changed;
        }
        let service = self.service.as_ref().filter(|_| connected);
        match owner.poll_surface(service) {
            SurfaceUpdate::Unchanged => changed,
            SurfaceUpdate::Unavailable => changed,
            SurfaceUpdate::Snapshot(next) => {
                let replace = self
                    .surface_snapshot
                    .as_deref()
                    .is_none_or(|current| current.revision != next.revision || current != &next);
                if replace {
                    self.surface_snapshot = Some(Arc::new(next));
                    changed = true;
                }
                changed
            }
        }
    }

    pub(super) fn poll_host_agents(&mut self, owner: &mut BackendOwner, connected: bool) -> bool {
        let supported = connected && owner.supports_host_agents_sync();
        let mut changed = self.host_agents_supported != supported;
        self.host_agents_supported = supported;
        if !supported {
            if self.host_agents_snapshot.take().is_some() {
                changed = true;
            }
            return changed;
        }
        let service = self.service.as_ref().filter(|_| connected);
        match owner.poll_host_agents(service) {
            HostAgentsUpdate::Unchanged | HostAgentsUpdate::Unavailable => changed,
            HostAgentsUpdate::Snapshot(next) => {
                let replace = self
                    .host_agents_snapshot
                    .as_deref()
                    .is_none_or(|current| current != &next);
                if replace {
                    self.host_agents_snapshot = Some(Arc::new(next));
                    changed = true;
                }
                changed
            }
        }
    }

    pub(super) fn poll_notifications(&mut self, owner: &mut BackendOwner, connected: bool) -> bool {
        let supported = connected && owner.supports_notifications();
        let push_supported = connected && owner.supports_notifications_push();
        let mut changed = self.notifications_supported != supported
            || self.notifications_push_supported != push_supported;
        self.notifications_supported = supported;
        self.notifications_push_supported = push_supported;
        if !supported {
            if self.notifications_baseline.take().is_some() {
                changed = true;
            }
            self.pending_notification_deltas.clear();
            return changed;
        }
        let service = self.service.as_ref().filter(|_| connected);
        match owner.poll_notifications(service) {
            NotificationStreamUpdate::Unchanged | NotificationStreamUpdate::Unavailable => changed,
            NotificationStreamUpdate::Events { snapshot, deltas } => {
                if self.notifications_baseline.as_deref() != Some(&snapshot) {
                    self.notifications_baseline = Some(Arc::new(snapshot));
                    changed = true;
                }
                if !deltas.is_empty() {
                    self.pending_notification_deltas.extend(deltas);
                    changed = true;
                }
                changed
            }
        }
    }

    pub(super) fn poll_registry(
        &mut self,
        owner: &BackendOwner,
        connected: bool,
        activity: ClientActivityMode,
        policy: &PlatformSyncPolicy,
        waker: &Waker,
    ) -> bool {
        if !connected || self.service.is_none() {
            self.cancel_registry_refresh();
            return false;
        }
        let interval = match activity {
            ClientActivityMode::ForegroundActive => Some(policy.registry_foreground_interval),
            ClientActivityMode::VisibleUnfocused => Some(policy.registry_unfocused_interval),
            ClientActivityMode::Background | ClientActivityMode::SystemSuspended => None,
        };
        if let Some(task) = &mut self.registry_refresh {
            return match Pin::new(task).poll(&mut Context::from_waker(waker)) {
                Poll::Pending => false,
                Poll::Ready(result) => {
                    self.registry_refresh = None;
                    self.next_registry_refresh = interval.map(|delay| Instant::now() + delay);
                    match result {
                        Ok(Ok((service, snapshot))) => self.refresh(&service, &snapshot),
                        _ => false,
                    }
                }
            };
        }
        let Some(interval) = interval else {
            return false;
        };
        if self.next_registry_refresh.is_none() {
            self.next_registry_refresh = Some(Instant::now() + interval);
            return false;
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
                self.next_registry_refresh = Some(Instant::now() + interval);
            }
        }
        false
    }

    pub(super) fn schedule_registry_refresh_now(&mut self) {
        self.next_registry_refresh = Some(Instant::now());
    }
}
