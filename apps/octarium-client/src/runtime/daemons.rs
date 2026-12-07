//! Multi-daemon connection pool, host-scoped registry projection and keepalive health.
//!
//! Each daemon keeps its own `BackendOwner`, `ServiceId`, `ReconnectState`,
//! `LinkHealthSnapshot`, and host-scoped projects/workspaces. Projects on
//! different daemons never merge even when paths or titles match.
use std::collections::HashMap;

use super::{Connection, PaneIntent, Worker};

fn mailbox_command(command: Command) -> PaneIntent {
    PaneIntent::with_refusal(
        command,
        |command, worker| worker.dispatch_daemon_command(command),
        |command| match command {
            Command::Connect { result, .. } | Command::AddUrlAndConnect { result, .. } => {
                let _ = result.try_send(Err("The worker stopped before connecting".into()));
            }
            Command::LoadProfiles { result, .. } | Command::EditProfiles { result, .. } => {
                let _ = result.try_send(Err(
                    "The worker stopped before processing the host profiles".into(),
                ));
            }
            _ => {}
        },
    )
}

impl Worker {
    fn dispatch_daemon_command(&mut self, command: Command) {
        let active_disconnect = match &command {
            Command::Disconnect { id } => self
                .model
                .selected
                .as_ref()
                .is_some_and(|key| self.daemons.profile_backend(id) == Some(&key.backend)),
            _ => false,
        };
        // An opening workspace has no observation ServiceId yet. Use
        // its selected backend so removing the host also fences that open.
        let edited_backend = if matches!(&command, Command::EditProfiles { .. }) {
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
            || edited_backend.is_some_and(|backend| !self.daemons.owns_backend(&backend))
        {
            self.disconnect_selected_daemon();
        }
    }
}

impl Connection {
    pub(crate) fn wake_worker(&self) {
        self.worker_notify.notify_one();
    }

    pub(crate) fn load_daemon_profiles(
        &self,
    ) -> Result<Receiver<Result<crate::daemon::ProfileCatalog, String>>, String> {
        self.daemon_profiles(|result| Command::LoadProfiles { result })
    }

    pub(crate) fn edit_daemon_profiles(
        &self,
        revision: u64,
        change: ProfileChange,
    ) -> Result<Receiver<Result<crate::daemon::ProfileCatalog, String>>, String> {
        self.daemon_profiles(|result| Command::EditProfiles {
            revision,
            change,
            result,
        })
    }

    fn daemon_profiles(
        &self,
        command: impl FnOnce(mpsc::SyncSender<Result<crate::daemon::ProfileCatalog, String>>) -> Command,
    ) -> Result<Receiver<Result<crate::daemon::ProfileCatalog, String>>, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.panes
            .try_send(mailbox_command(command(sender)))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(receiver)
    }

    /// Connect a registered daemon profile inside the worker without touching UI threads.
    #[allow(dead_code)]
    pub(crate) fn connect_daemon(
        &self,
        id: crate::daemon::ProfileId,
    ) -> Result<Receiver<Result<(), String>>, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.panes
            .try_send(mailbox_command(Command::Connect { id, result: sender }))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(receiver)
    }

    #[allow(dead_code)]
    pub(crate) fn add_daemon_url(
        &self,
        id: crate::daemon::ProfileId,
        label: String,
        url: String,
    ) -> Result<Receiver<Result<(), String>>, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.panes
            .try_send(mailbox_command(Command::AddUrlAndConnect {
                id,
                label,
                url,
                result: sender,
            }))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(receiver)
    }

    #[allow(dead_code)]
    pub(crate) fn disconnect_daemon(&self, id: crate::daemon::ProfileId) -> Result<(), String> {
        self.panes
            .try_send(mailbox_command(Command::Disconnect { id }))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(())
    }

    #[allow(dead_code)]
    pub(crate) fn reload_daemons(&self) -> Result<(), String> {
        self.panes
            .try_send(mailbox_command(Command::Reload))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(())
    }
}

use std::{
    future::Future,
    pin::Pin,
    sync::mpsc::SyncSender,
    task::{Context, Poll, Waker},
};

use tokio::task::JoinHandle;

use octarium_api::{
    BackendId, ServiceId, observe::summary::WorkspaceActivity, snapshots::RegistrySnapshot,
};

use crate::{
    LinkHealth, LinkHealthSnapshot,
    daemon::{
        ProfileCatalog, ProfileDraft, ProfileEdit, ProfileEndpoint, ProfileError, ProfileId,
        ProfileRecord, ProfileStore,
    },
    runtime::{snapshot::MemberFeedState, workspace::backend::MemberUpdate, *},
};

/// Three consecutive unanswered `Ping` probes with zero inbound frames and no
/// writer congestion means the physical link is dead and must be recovered.
pub(super) const DEAD_LINK_MISSES: u32 = 3;
const MAX_OPEN_DAEMONS: usize = 8;

#[allow(dead_code)]
pub(in crate::runtime) enum Command {
    Connect {
        id: ProfileId,
        result: SyncSender<Result<(), String>>,
    },
    AddUrlAndConnect {
        id: ProfileId,
        label: String,
        url: String,
        result: SyncSender<Result<(), String>>,
    },
    Disconnect {
        id: ProfileId,
    },
    Reload,
    LoadProfiles {
        result: SyncSender<Result<ProfileCatalog, String>>,
    },
    EditProfiles {
        revision: u64,
        change: ProfileChange,
        result: SyncSender<Result<ProfileCatalog, String>>,
    },
}

pub(crate) enum ProfileChange {
    Add(ProfileDraft),
    Update(ProfileId, ProfileDraft),
    Remove(ProfileId),
}

#[derive(Default)]
struct CachedRegistry {
    service: Option<ServiceId>,
    version: Option<octarium_api::snapshots::RegistryVersion>,
    host_name: Option<String>,
    projects: Vec<snapshot::ProjectRow>,
    workspaces: Vec<snapshot::WorkspaceRow>,
    member_backend: Option<BackendId>,
    member_feed: MemberFeedState,
    member_activity: HashMap<WorkspaceKey, WorkspaceActivity>,
}

impl CachedRegistry {
    fn set(&mut self, service: ServiceId, registry: &RegistrySnapshot) {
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

    fn refresh(&mut self, service: &ServiceId, registry: &RegistrySnapshot) -> bool {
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

    fn project_into(&self, model: &mut Snapshot) {
        model.registry_version = self.version.clone();
        model.projects.clone_from(&self.projects);
        model.workspaces.clone_from(&self.workspaces);
    }

    fn clear_authority(&mut self) {
        self.mark_members_stale();
        self.service = None;
    }

    fn mark_members_stale(&mut self) -> bool {
        if self.member_feed != MemberFeedState::Live {
            return false;
        }
        self.member_feed = MemberFeedState::Stale;
        true
    }

    fn poll_members(&mut self, owner: &mut BackendOwner, connected: bool) -> bool {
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

pub(super) struct SecondaryDaemon {
    record: ProfileRecord,
    owner: Option<BackendOwner>,
    cached: CachedRegistry,
    hostname: Option<String>,
    connected: bool,
    link_health: Option<LinkHealthSnapshot>,
    reconnect: ReconnectState,
    error: Option<String>,
    explicitly_disconnected: bool,
}

impl SecondaryDaemon {
    fn from_record(record: ProfileRecord, client_directory: &std::path::Path) -> Self {
        let expected = record
            .expected_backend
            .as_ref()
            .map(|backend| backend.as_str().to_owned());
        let owner = match &record.configuration.endpoint {
            ProfileEndpoint::Unix { socket } => {
                let mut profile = crate::management::LocalProfile::attach(socket);
                if let Some(backend) = &expected {
                    profile = profile.with_expected_backend(backend.as_str());
                }
                Some(BackendOwner::new(profile, client_directory.to_path_buf()))
            }
            endpoint if endpoint.remote_tcp().is_some() => {
                let (_, host, port) = endpoint.remote_tcp().expect("checked above");
                Some(BackendOwner::new_remote(
                    host,
                    port,
                    expected,
                    client_directory.to_path_buf(),
                ))
            }
            _ => None,
        };
        let error = if record.configuration.endpoint.is_unsupported() {
            Some(ProfileError::Unsupported.to_string())
        } else if record.expected_backend.is_none() {
            Some(
                "Registration has not been verified; run daemons check or connect explicitly"
                    .into(),
            )
        } else {
            None
        };
        Self {
            record,
            owner,
            cached: CachedRegistry::default(),
            hostname: None,
            connected: false,
            link_health: None,
            reconnect: ReconnectState::default(),
            error,
            explicitly_disconnected: false,
        }
    }

    fn backend_id(&self) -> Option<&BackendId> {
        self.cached
            .service
            .as_ref()
            .map(|service| &service.backend)
            .or(self.record.expected_backend.as_ref())
    }

    fn to_row(&self, connecting: bool) -> snapshot::DaemonRow {
        let endpoint = match &self.record.configuration.endpoint {
            ProfileEndpoint::Unix { socket } => snapshot::DaemonEndpointSummary::Unix {
                socket: socket.clone(),
            },
            ProfileEndpoint::Remote { host, port, .. } => snapshot::DaemonEndpointSummary::Remote {
                host: host.clone(),
                port: *port,
            },
            endpoint @ ProfileEndpoint::Url { .. } => {
                let (_, host, port) = endpoint
                    .remote_tcp()
                    .unwrap_or_else(|| ("tcp".into(), String::new(), 0));
                snapshot::DaemonEndpointSummary::Remote { host, port }
            }
        };
        snapshot::DaemonRow {
            id: Some(self.record.id.clone()),
            key: self.record.id.as_str().to_owned(),
            label: self.record.configuration.label.clone(),
            primary: false,
            endpoint,
            service: self.cached.service.clone(),
            hostname: self
                .cached
                .host_name
                .clone()
                .or_else(|| self.hostname.clone()),
            verified_backend: self.record.expected_backend.clone(),
            connecting,
            connected: self.connected,
            connect_supported: !self.record.configuration.endpoint.is_unsupported(),
            member_feed: self.cached.member_feed,
            link_health: self.link_health,
            reconnect: self.reconnect.snapshot(),
            error: self.error.clone(),
            registry_version: self.cached.version.clone(),
            projects: self.cached.projects.clone(),
            workspaces: self.cached.workspaces.clone(),
        }
    }

    fn disconnect(&mut self, explicit: bool) {
        if let Some(owner) = &mut self.owner {
            owner.disconnect();
        }
        self.connected = false;
        self.link_health = None;
        self.cached.clear_authority();
        self.reconnect.clear();
        self.explicitly_disconnected = explicit;
    }

    fn mark_link_lost(&mut self, reason: String) {
        if let Some(owner) = &mut self.owner {
            owner.disconnect();
        }
        self.connected = false;
        self.cached.mark_members_stale();
        self.link_health = Some(LinkHealthSnapshot {
            health: LinkHealth::Closed,
            consecutive_misses: self.link_health.map_or(0, |h| h.consecutive_misses),
            last_round_trip: self.link_health.and_then(|h| h.last_round_trip),
        });
        self.error = Some(reason);
        if self.cached.service.is_some() && !self.explicitly_disconnected {
            self.reconnect.schedule(Instant::now());
        }
    }
}

#[derive(Default)]
pub(super) struct PollReport {
    pub(super) changed: bool,
    pub(super) primary_dead_link: Option<String>,
    pub(super) lost_secondary: Vec<(BackendId, String)>,
    pub(super) reconnected_secondary: Vec<BackendId>,
}

type DialReply = SyncSender<Result<(), String>>;

struct DialAdmission {
    reconnect: bool,
    replies: Vec<DialReply>,
}

struct SecondaryDial {
    attempted: ProfileRecord,
    // A canceled blocking dial may still be running. Keep its slot until it
    // finishes, but revoke its ability to bind or publish anything.
    admission: Option<DialAdmission>,
    task: JoinHandle<Result<(BackendOwner, RegistrySnapshot, ServiceId), String>>,
}

impl SecondaryDial {
    fn cancel(&mut self, reason: &str) {
        if let Some(admission) = self.admission.take() {
            for reply in admission.replies {
                let _ = reply.try_send(Err(reason.to_owned()));
            }
            self.task.abort();
        }
    }
}

/// Manages primary daemon projection metadata and any registered secondary daemons.
#[derive(Default)]
pub(super) struct DaemonPool {
    startup_profile: Option<ProfileId>,
    startup_label: Option<String>,
    primary_cached: CachedRegistry,
    primary_hostname: Option<String>,
    primary_link_health: Option<LinkHealthSnapshot>,
    primary_error: Option<String>,
    primary_reconnect: snapshot::ReconnectSnapshot,
    secondary: Vec<SecondaryDaemon>,
    dials: Vec<SecondaryDial>,
    member_activity: std::sync::Arc<HashMap<WorkspaceKey, WorkspaceActivity>>,
    stopping: bool,
    dirty: bool,
}

impl DaemonPool {
    pub(super) fn with_startup_profile(startup_profile: Option<ProfileId>) -> Self {
        Self {
            startup_profile,
            ..Self::default()
        }
    }

    pub(super) fn detach_startup_profile(&mut self, primary: &mut BackendOwner) {
        let id = self.startup_profile.take();
        let socket = primary.local_socket().map(std::path::Path::to_path_buf);
        let client_directory = primary.client_directory().to_path_buf();
        primary.disconnect();
        // An explicit launch remains attach-only, including its local fallback.
        *primary = BackendOwner::new(
            crate::management::LocalProfile::attach(crate::default_socket_path()),
            client_directory.clone(),
        );
        let cached = std::mem::take(&mut self.primary_cached);
        let hostname = self.primary_hostname.take();
        self.startup_label = None;
        self.primary_error = None;
        self.primary_link_health = None;
        self.primary_reconnect = Default::default();
        // On Disconnect the profile remains saved. Retain its read-only snapshot,
        // but never hand it to a registration whose endpoint or pin was changed.
        if let Ok(catalog) = ProfileStore::new(client_directory).and_then(|store| store.load()) {
            self.reconcile_catalog(catalog, primary);
            if let Some(sec) = self
                .secondary
                .iter_mut()
                .find(|sec| Some(&sec.record.id) == id.as_ref())
            {
                if matches!(&sec.record.configuration.endpoint, ProfileEndpoint::Unix { socket: endpoint } if socket.as_ref() == Some(endpoint))
                    && sec.record.expected_backend.is_some()
                    && sec.record.expected_backend == cached.member_backend
                {
                    sec.cached = cached;
                    sec.hostname = hostname;
                }
                sec.disconnect(true);
                sec.error = None;
            }
        }
        self.dirty = true;
    }

    pub(super) fn set_primary_connected(
        &mut self,
        service: ServiceId,
        registry: &RegistrySnapshot,
        hostname: Option<String>,
    ) {
        self.primary_cached.set(service, registry);
        self.primary_hostname = hostname;
        self.primary_error = None;
        self.dirty = true;
    }

    pub(super) fn set_primary_error(&mut self, error: Option<String>) {
        if self.primary_error != error {
            self.primary_error = error;
            self.dirty = true;
        }
    }

    pub(super) fn clear_primary_authority(&mut self) {
        self.primary_cached.clear_authority();
        self.primary_link_health = None;
        self.dirty = true;
    }

    pub(super) fn primary_backend(&self) -> Option<&BackendId> {
        self.primary_cached
            .service
            .as_ref()
            .map(|service| &service.backend)
    }

    pub(super) fn profile_backend(&self, id: &ProfileId) -> Option<&BackendId> {
        self.secondary
            .iter()
            .find(|sec| &sec.record.id == id)?
            .backend_id()
    }

    pub(super) fn owns_backend(&self, backend: &BackendId) -> bool {
        self.secondary
            .iter()
            .any(|sec| sec.backend_id() == Some(backend))
    }

    pub(super) fn mark_secondary_link_lost(&mut self, backend: &BackendId, reason: String) {
        if let Some(sec) = self
            .secondary
            .iter_mut()
            .find(|sec| sec.backend_id() == Some(backend))
        {
            sec.mark_link_lost(reason);
            self.dirty = true;
        }
    }

    pub(super) fn apply_primary_to_model(&self, model: &mut Snapshot) -> bool {
        let Some(service) = &self.primary_cached.service else {
            return false;
        };
        if model.registry_service.as_ref() == Some(service) {
            return false;
        }
        model.registry_service = Some(service.clone());
        self.primary_cached.project_into(model);
        model.server_hostname = self.primary_hostname.clone();
        model.link_health = self.primary_link_health;
        true
    }

    pub(super) fn update_registry_for(
        &mut self,
        service: &ServiceId,
        registry: &RegistrySnapshot,
    ) -> bool {
        let changed = if self.primary_cached.service.as_ref() == Some(service) {
            self.primary_cached.refresh(service, registry)
        } else {
            self.secondary
                .iter_mut()
                .find(|sec| sec.connected && sec.cached.service.as_ref() == Some(service))
                .is_some_and(|sec| sec.cached.refresh(service, registry))
        };
        self.dirty |= changed;
        changed
    }

    pub(super) fn project_registry_for(&self, service: &ServiceId, model: &mut Snapshot) {
        if self.primary_cached.service.as_ref() == Some(service) {
            self.primary_cached.project_into(model);
        } else if let Some(sec) = self
            .secondary
            .iter()
            .find(|sec| sec.connected && sec.cached.service.as_ref() == Some(service))
        {
            sec.cached.project_into(model);
        }
    }

    pub(super) fn sync_catalog(&mut self, primary: &BackendOwner) {
        let Ok(store) = ProfileStore::new(primary.client_directory().to_path_buf()) else {
            return;
        };
        let Ok(catalog) = store.load() else {
            return;
        };
        self.reconcile_catalog(catalog, primary);

        let ids: Vec<ProfileId> = self
            .secondary
            .iter()
            .filter(|sec| {
                !sec.connected
                    && !sec.explicitly_disconnected
                    && sec.record.expected_backend.is_some()
                    && !sec.record.configuration.endpoint.is_unsupported()
            })
            .map(|sec| sec.record.id.clone())
            .collect();
        for id in ids {
            let _ = self.start_secondary(&id, primary, None, false);
        }
    }

    fn is_primary_endpoint(endpoint: &ProfileEndpoint, primary: &BackendOwner) -> bool {
        matches!((endpoint, primary.local_socket()),
            (ProfileEndpoint::Unix { socket }, Some(local)) if socket.as_path() == local)
    }

    fn reconcile_catalog(&mut self, catalog: ProfileCatalog, primary: &BackendOwner) {
        self.startup_label = self
            .startup_profile
            .as_ref()
            .and_then(|id| catalog.get(id))
            .filter(|record| Self::is_primary_endpoint(&record.configuration.endpoint, primary))
            .map(|record| record.configuration.label.clone());
        let mut next = Vec::with_capacity(catalog.profiles.len());
        for record in catalog.profiles {
            if Self::is_primary_endpoint(&record.configuration.endpoint, primary) {
                continue;
            }
            if let Some(pos) = self
                .secondary
                .iter()
                .position(|existing| existing.record.id == record.id)
            {
                let mut existing = self.secondary.remove(pos);
                if existing.record.configuration.endpoint == record.configuration.endpoint
                    && existing.record.expected_backend == record.expected_backend
                {
                    // A label change does not revoke a live lane. An in-flight
                    // dial is still fenced against the old record below.
                    existing.record = record;
                    next.push(existing);
                    continue;
                }
                existing.disconnect(false);
            }
            next.push(SecondaryDaemon::from_record(
                record,
                primary.client_directory(),
            ));
        }
        for mut removed in self.secondary.drain(..) {
            removed.disconnect(true);
        }
        self.secondary = next;
        for dial in &mut self.dials {
            if !self
                .secondary
                .iter()
                .any(|sec| sec.record == dial.attempted)
            {
                dial.cancel(&ProfileError::Conflict.to_string());
            }
        }
        self.dirty = true;
    }

    fn edit_profiles(
        &mut self,
        primary: &BackendOwner,
        revision: u64,
        change: ProfileChange,
    ) -> Result<ProfileCatalog, ProfileError> {
        let store = ProfileStore::new(primary.client_directory().to_path_buf())?;
        let catalog = store.load()?;
        if catalog.revision != revision {
            return Err(ProfileError::Conflict);
        }
        let check_endpoint = |endpoint: &ProfileEndpoint| {
            if Self::is_primary_endpoint(endpoint, primary) {
                Err(ProfileError::Invalid(
                    "the primary host is not a secondary profile",
                ))
            } else {
                Ok(())
            }
        };
        let edit = match change {
            ProfileChange::Add(configuration) => {
                check_endpoint(&configuration.endpoint)?;
                let mut suffix = 0;
                let id = loop {
                    let id = ProfileId::parse(format!("host-{revision}-{suffix}"))?;
                    if catalog.get(&id).is_none() {
                        break id;
                    }
                    suffix += 1;
                };
                ProfileEdit::Add { id, configuration }
            }
            ProfileChange::Update(id, configuration) => {
                let record = catalog.get(&id).ok_or(ProfileError::NotFound)?;
                if record.configuration.endpoint != configuration.endpoint {
                    check_endpoint(&configuration.endpoint)?;
                }
                ProfileEdit::Update { id, configuration }
            }
            ProfileChange::Remove(id) => ProfileEdit::Remove { id },
        };
        let catalog = store.edit(revision, edit)?;
        self.reconcile_catalog(catalog.clone(), primary);
        Ok(catalog)
    }

    /// Returns true when the runtime must detach its explicit startup connection.
    pub(super) fn handle_command(&mut self, command: Command, primary: &BackendOwner) -> bool {
        match command {
            Command::Connect { id, result } => {
                self.request_secondary(&id, primary, result);
            }
            Command::AddUrlAndConnect {
                id,
                label,
                url,
                result,
            } => match self.add_url(&id, label, &url, primary) {
                Ok(()) => self.request_secondary(&id, primary, result),
                Err(error) => {
                    let _ = result.try_send(Err(error));
                }
            },
            Command::Disconnect { id } => {
                if self.startup_profile.as_ref() == Some(&id) {
                    return !self.primary_is_local(primary);
                }
                for dial in self.dials.iter_mut().filter(|dial| dial.attempted.id == id) {
                    dial.cancel(DAEMON_DISCONNECTED);
                }
                if let Some(sec) = self.secondary.iter_mut().find(|s| s.record.id == id) {
                    sec.disconnect(true);
                    sec.error = None;
                    self.dirty = true;
                }
            }
            Command::Reload => {
                self.sync_catalog(primary);
            }
            Command::LoadProfiles { result } => {
                let reply = ProfileStore::new(primary.client_directory().to_path_buf())
                    .and_then(|store| store.load())
                    .map_err(|error| error.to_string());
                let _ = result.try_send(reply);
            }
            Command::EditProfiles {
                revision,
                change,
                result,
            } => {
                let removes_startup = matches!(&change, ProfileChange::Remove(id) if self.startup_profile.as_ref() == Some(id));
                let reply = self
                    .edit_profiles(primary, revision, change)
                    .map_err(|error| error.to_string());
                let removed_startup = removes_startup && reply.is_ok();
                let _ = result.try_send(reply);
                if removed_startup {
                    if self.primary_is_local(primary) {
                        // The saved alias is gone; the independent built-in row stays.
                        self.startup_profile = None;
                    } else {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn add_url(
        &mut self,
        id: &ProfileId,
        label: String,
        url: &str,
        primary: &BackendOwner,
    ) -> Result<(), String> {
        let draft = crate::daemon::ProfileDraft::from_url(label, url).map_err(|e| e.to_string())?;
        let store = ProfileStore::new(primary.client_directory().to_path_buf())
            .map_err(|e| e.to_string())?;
        let catalog = store.load().map_err(|e| e.to_string())?;
        let edit = if catalog.get(id).is_some() {
            crate::daemon::ProfileEdit::Update {
                id: id.clone(),
                configuration: draft,
            }
        } else {
            crate::daemon::ProfileEdit::Add {
                id: id.clone(),
                configuration: draft,
            }
        };
        store
            .edit(catalog.revision, edit)
            .map_err(|e| e.to_string())?;
        self.sync_catalog(primary);
        Ok(())
    }

    fn active_backend_used_by_other(&self, backend: &BackendId, profile_id: &ProfileId) -> bool {
        if self
            .primary_cached
            .service
            .as_ref()
            .is_some_and(|s| &s.backend == backend)
        {
            return true;
        }
        self.secondary
            .iter()
            .filter(|sec| &sec.record.id != profile_id)
            .any(|sec| {
                sec.connected
                    && sec
                        .cached
                        .service
                        .as_ref()
                        .is_some_and(|s| &s.backend == backend)
            })
    }

    fn open_connections(&self) -> usize {
        1 + self.secondary.iter().filter(|sec| sec.connected).count() + self.dials.len()
    }

    fn request_secondary(&mut self, id: &ProfileId, primary: &BackendOwner, reply: DialReply) {
        if let Err(error) = self.start_secondary(id, primary, Some(&reply), false) {
            let _ = reply.try_send(Err(error));
        }
    }

    fn start_secondary(
        &mut self,
        id: &ProfileId,
        primary: &BackendOwner,
        reply: Option<&DialReply>,
        reconnect: bool,
    ) -> Result<(), String> {
        if self.stopping {
            return Err("The worker stopped before connecting".into());
        }
        // Reload catalog in case profile was just created before the command arrived.
        let index = match self.secondary.iter().position(|sec| &sec.record.id == id) {
            Some(index) => index,
            None => {
                self.sync_catalog(primary);
                self.secondary
                    .iter()
                    .position(|sec| &sec.record.id == id)
                    .ok_or_else(|| ProfileError::NotFound.to_string())?
            }
        };
        if let Some(admission) = self.dials.iter_mut().find_map(|dial| {
            (&dial.attempted.id == id).then_some(())?;
            dial.admission.as_mut()
        }) {
            admission.reconnect |= reconnect;
            if let Some(reply) = reply {
                if admission.replies.len() >= 16 {
                    return Err("Too many requests are waiting for this daemon connection".into());
                }
                admission.replies.push(reply.clone());
            }
            return Ok(());
        }
        let sec = &mut self.secondary[index];
        if sec.connected {
            if sec
                .owner
                .as_ref()
                .and_then(|owner| owner.control().ok())
                .is_some_and(|control| control.client().closed_reason().is_none())
                && let Some(backend) = sec.backend_id()
            {
                let result = ProfileStore::new(primary.client_directory().to_path_buf())
                    .and_then(|store| store.validate_dial(&sec.record, backend));
                match result {
                    Ok(_) => {
                        if let Some(reply) = reply {
                            let _ = reply.try_send(Ok(()));
                        }
                        return Ok(());
                    }
                    Err(error) => {
                        sec.disconnect(false);
                        let message = error.to_string();
                        self.record_dial_failure(index, &message, reconnect);
                        return Err(message);
                    }
                }
            }
            sec.disconnect(false);
            self.dirty = true;
        }
        if self.open_connections() >= MAX_OPEN_DAEMONS {
            let message = "At most 8 daemon connections may be open".to_owned();
            self.secondary[index].error = Some(message.clone());
            self.dirty = true;
            return Err(message);
        }
        let attempted = self.secondary[index].record.clone();
        if reply.is_none() && attempted.expected_backend.is_none() {
            return Err(
                "Registration has not been verified; run daemons check or connect explicitly"
                    .into(),
            );
        }
        let endpoint = &attempted.configuration.endpoint;
        let expected_backend = attempted
            .expected_backend
            .as_ref()
            .map(|b| b.as_str().to_owned());
        let mut owner = match endpoint {
            ProfileEndpoint::Unix { socket } => {
                if primary
                    .local_socket()
                    .is_some_and(|p| p == socket.as_path())
                {
                    let message = ProfileError::DuplicateBackend.to_string();
                    self.secondary[index].error = Some(message.clone());
                    self.dirty = true;
                    return Err(message);
                }
                let mut profile = crate::management::LocalProfile::attach(socket);
                if let Some(backend) = &expected_backend {
                    profile = profile.with_expected_backend(backend.as_str());
                }
                BackendOwner::new(profile, primary.client_directory().to_path_buf())
            }
            _ if endpoint.remote_tcp().is_some() => {
                let (_, host, port) = endpoint.remote_tcp().expect("checked above");
                BackendOwner::new_remote(
                    host,
                    port,
                    expected_backend,
                    primary.client_directory().to_path_buf(),
                )
            }
            _ => {
                let message = ProfileError::Unsupported.to_string();
                self.secondary[index].error = Some(message.clone());
                self.dirty = true;
                return Err(message);
            }
        };
        let sec = &mut self.secondary[index];
        let reconnect = reconnect || sec.reconnect.next_at.take().is_some();
        sec.explicitly_disconnected = false;
        self.dirty = true;
        self.dials.push(SecondaryDial {
            attempted,
            admission: Some(DialAdmission {
                reconnect,
                replies: reply.cloned().into_iter().collect(),
            }),
            task: crate::async_runtime::spawn_blocking(move || {
                let (registry, service) = owner.connect().map_err(|error| error.detail)?;
                Ok((owner, registry, service))
            }),
        });
        Ok(())
    }

    fn publish_secondary(
        &mut self,
        index: usize,
        attempted: &ProfileRecord,
        primary: &BackendOwner,
        owner: BackendOwner,
        registry: RegistrySnapshot,
        service: ServiceId,
    ) -> Result<BackendId, String> {
        if self.active_backend_used_by_other(&service.backend, &attempted.id) {
            return Err(ProfileError::DuplicateBackend.to_string());
        }
        let installed = ProfileStore::new(primary.client_directory().to_path_buf())
            .and_then(|store| store.validate_dial(attempted, &service.backend))
            .map_err(|error| error.to_string())?;
        let backend = service.backend.clone();
        let hostname = owner.server_hostname().flatten();
        let link_health = owner.link_health();
        let sec = &mut self.secondary[index];
        sec.record = installed;
        sec.owner = Some(owner);
        sec.cached.set(service, &registry);
        sec.hostname = hostname;
        sec.connected = true;
        sec.link_health = link_health;
        sec.reconnect.clear();
        sec.error = None;
        self.dirty = true;
        Ok(backend)
    }

    fn settle_dials(&mut self, primary: &BackendOwner, waker: &Waker, report: &mut PollReport) {
        let mut index = 0;
        while index < self.dials.len() {
            let Poll::Ready(result) =
                Pin::new(&mut self.dials[index].task).poll(&mut Context::from_waker(waker))
            else {
                index += 1;
                continue;
            };
            let dial = self.dials.swap_remove(index);
            let Some(admission) = dial.admission else {
                continue;
            };
            let current = self
                .secondary
                .iter()
                .position(|sec| sec.record == dial.attempted);
            let outcome = if let Some(current) = current {
                let result = result
                    .map_err(|_| "Daemon connection task did not complete".to_owned())
                    .and_then(|result| result)
                    .and_then(|(owner, registry, service)| {
                        self.publish_secondary(
                            current,
                            &dial.attempted,
                            primary,
                            owner,
                            registry,
                            service,
                        )
                    });
                match result {
                    Ok(backend) => {
                        report.reconnected_secondary.push(backend);
                        Ok(())
                    }
                    Err(error) => {
                        self.record_dial_failure(current, &error, admission.reconnect);
                        Err(error)
                    }
                }
            } else {
                Err(ProfileError::Conflict.to_string())
            };
            for reply in admission.replies {
                let _ = reply.try_send(outcome.clone());
            }
        }
    }

    fn record_dial_failure(&mut self, index: usize, error: &str, reconnect: bool) {
        let sec = &mut self.secondary[index];
        sec.error = Some(error.to_owned());
        if reconnect && !sec.explicitly_disconnected {
            sec.reconnect.schedule(Instant::now());
        }
        self.dirty = true;
    }

    pub(super) fn poll(
        &mut self,
        primary: &mut BackendOwner,
        primary_health: Option<LinkHealthSnapshot>,
        primary_reconnect: &ReconnectState,
        active_backend: Option<&BackendId>,
        model: &mut Snapshot,
        waker: &Waker,
    ) -> PollReport {
        let mut report = PollReport::default();
        let now = Instant::now();

        let primary_connected = primary
            .control()
            .is_ok_and(|control| control.client().closed_reason().is_none());
        if is_dead_link(primary_health)
            && let Ok(control) = primary.control()
        {
            let reason = "Heartbeat probe timed out after 3 consecutive misses";
            control.client().disconnect(reason);
            report.primary_dead_link = Some(reason.to_owned());
        }
        if self.primary_link_health != primary_health {
            self.primary_link_health = primary_health;
            self.dirty = true;
        }
        let reconnect_snap = primary_reconnect.snapshot();
        if self.primary_reconnect != reconnect_snap {
            self.primary_reconnect = reconnect_snap;
            self.dirty = true;
        }
        if self.primary_hostname != model.server_hostname
            && active_backend.is_some()
            && active_backend
                == self
                    .primary_cached
                    .service
                    .as_ref()
                    .map(|service| &service.backend)
        {
            self.primary_hostname = model.server_hostname.clone();
            self.dirty = true;
        }

        let mut reconnect_ids = Vec::new();
        for sec in &mut self.secondary {
            if sec.connected {
                let closed = sec
                    .owner
                    .as_ref()
                    .and_then(|owner| owner.control().ok())
                    .and_then(|control| control.client().closed_reason());
                if let Some(reason) = closed {
                    let backend = sec.backend_id().cloned();
                    sec.mark_link_lost(reason);
                    self.dirty = true;
                    if let Some(backend) = backend {
                        report
                            .lost_secondary
                            .push((backend, sec.error.clone().unwrap_or_default()));
                    }
                    continue;
                }
                let health = sec.owner.as_ref().and_then(|owner| owner.link_health());
                if is_dead_link(health)
                    && let Some(owner) = &sec.owner
                    && let Ok(control) = owner.control()
                {
                    let reason = "Heartbeat probe timed out after 3 consecutive misses".to_owned();
                    control.client().disconnect(&reason);
                    let backend = sec.backend_id().cloned();
                    sec.mark_link_lost(reason.clone());
                    self.dirty = true;
                    if let Some(backend) = backend {
                        report.lost_secondary.push((backend, reason));
                    }
                    continue;
                }
                if sec.link_health != health {
                    sec.link_health = health;
                    self.dirty = true;
                }
                if let Some(owner) = &sec.owner
                    && let Some(hostname) = owner.server_hostname()
                    && sec.hostname != hostname
                {
                    sec.hostname = hostname;
                    self.dirty = true;
                }
            } else if !self.stopping && sec.reconnect.take_due(now) {
                reconnect_ids.push(sec.record.id.clone());
                self.dirty = true;
            }
        }

        for id in reconnect_ids {
            if let Err(error) = self.start_secondary(&id, primary, None, true)
                && let Some(index) = self.secondary.iter().position(|sec| sec.record.id == id)
            {
                self.record_dial_failure(index, &error, true);
            }
        }
        self.settle_dials(primary, waker, &mut report);
        if !self.stopping {
            self.dirty |= self.primary_cached.poll_members(primary, primary_connected);
            for sec in &mut self.secondary {
                if let Some(owner) = &mut sec.owner {
                    self.dirty |= sec.cached.poll_members(owner, sec.connected);
                }
            }
        }

        // Sync active link_health & reconnect into top-level Snapshot.
        let active_health = if let Some(backend) = active_backend {
            if self
                .primary_cached
                .service
                .as_ref()
                .is_some_and(|s| &s.backend == backend)
            {
                self.primary_link_health
            } else {
                self.secondary
                    .iter()
                    .find(|sec| sec.backend_id() == Some(backend))
                    .and_then(|sec| sec.link_health)
                    .or(self.primary_link_health)
            }
        } else {
            self.primary_link_health
        };
        if model.link_health != active_health {
            model.link_health = active_health;
            report.changed = true;
        }

        if self.dirty || model.daemons.is_empty() {
            let activity = std::iter::once(&self.primary_cached)
                .chain(self.secondary.iter().map(|sec| &sec.cached))
                .flat_map(|cached| {
                    cached
                        .member_activity
                        .iter()
                        .map(|(key, value)| (key.clone(), *value))
                })
                .collect();
            if *self.member_activity != activity {
                self.member_activity = std::sync::Arc::new(activity);
            }
            model.daemons = self.build_rows(primary, primary_connected);
            self.dirty = false;
            report.changed = true;
        }
        if !std::sync::Arc::ptr_eq(&self.member_activity, &model.member_activity) {
            model.member_activity = self.member_activity.clone();
            report.changed = true;
        }
        report
    }

    fn primary_is_local(&self, primary: &BackendOwner) -> bool {
        primary.local_socket() == Some(crate::default_socket_path().as_path())
    }

    fn build_rows(
        &self,
        primary: &BackendOwner,
        primary_connected: bool,
    ) -> Vec<snapshot::DaemonRow> {
        use snapshot::{ATTACHED_DAEMON_ROW, LOCAL_DAEMON_ROW};
        let local = self.primary_is_local(primary);
        let id = self.startup_profile.clone();
        let key = if local {
            LOCAL_DAEMON_ROW
        } else {
            id.as_ref().map_or(ATTACHED_DAEMON_ROW, ProfileId::as_str)
        };
        let primary_row = snapshot::DaemonRow {
            id: id.clone(),
            key: key.to_owned(),
            label: if local {
                "Local".into()
            } else {
                self.startup_label
                    .clone()
                    .unwrap_or_else(|| "Attached host".into())
            },
            primary: true,
            endpoint: snapshot::DaemonEndpointSummary::Unix {
                socket: primary
                    .local_socket()
                    .map(std::path::Path::to_path_buf)
                    .unwrap_or_default(),
            },
            service: self.primary_cached.service.clone(),
            hostname: self
                .primary_cached
                .host_name
                .clone()
                .or_else(|| self.primary_hostname.clone()),
            verified_backend: self.primary_backend().cloned(),
            connecting: self.primary_reconnect.active,
            connected: primary_connected,
            connect_supported: false,
            member_feed: self.primary_cached.member_feed,
            link_health: self.primary_link_health,
            reconnect: self.primary_reconnect,
            error: self.primary_error.clone(),
            registry_version: self.primary_cached.version.clone(),
            projects: self.primary_cached.projects.clone(),
            workspaces: self.primary_cached.workspaces.clone(),
        };
        let mut rows = Vec::with_capacity(2 + self.secondary.len());
        if !local {
            // An explicit attach does not probe or start the default local daemon.
            rows.push(snapshot::DaemonRow {
                id: None,
                key: LOCAL_DAEMON_ROW.to_owned(),
                label: "Local".to_owned(),
                primary: false,
                endpoint: snapshot::DaemonEndpointSummary::Unix {
                    socket: crate::default_socket_path(),
                },
                service: None,
                hostname: None,
                verified_backend: None,
                connecting: false,
                connected: false,
                connect_supported: false,
                member_feed: Default::default(),
                link_health: None,
                reconnect: Default::default(),
                error: None,
                registry_version: None,
                projects: vec![],
                workspaces: vec![],
            });
        }
        rows.push(primary_row);
        for sec in &self.secondary {
            rows.push(
                sec.to_row(
                    self.dials
                        .iter()
                        .any(|dial| dial.admission.is_some() && dial.attempted == sec.record),
                ),
            );
        }
        rows
    }

    pub(super) fn control_for_backend<'a>(
        &'a self,
        primary: &'a BackendOwner,
        backend: &BackendId,
    ) -> Result<&'a ClientControl, &'static str> {
        if let Some(sec) = self
            .secondary
            .iter()
            .find(|sec| sec.backend_id() == Some(backend))
        {
            if !sec.connected {
                return Err("Daemon connection unavailable");
            }
            return sec
                .owner
                .as_ref()
                .ok_or("Daemon connection unavailable")?
                .control();
        }
        primary.control()
    }

    pub(super) fn local_control_at<'a>(
        &self,
        primary: &'a BackendOwner,
        service: &ServiceId,
    ) -> Result<&'a ClientControl, &'static str> {
        if self.primary_is_local(primary) && self.primary_cached.service.as_ref() == Some(service) {
            primary.control()
        } else {
            Err("The local daemon connection changed")
        }
    }

    pub(super) fn control_for_service<'a>(
        &'a self,
        primary: &'a BackendOwner,
        service: &ServiceId,
    ) -> Result<&'a ClientControl, &'static str> {
        if let Some(sec) = self
            .secondary
            .iter()
            .find(|sec| sec.connected && sec.cached.service.as_ref() == Some(service))
        {
            return sec
                .owner
                .as_ref()
                .ok_or("Daemon connection unavailable")?
                .control();
        }
        if self.primary_cached.service.as_ref() == Some(service) {
            primary.control()
        } else {
            Err("Daemon connection unavailable")
        }
    }

    pub(super) fn has_connected_service(&self, service: &ServiceId) -> bool {
        self.primary_cached.service.as_ref() == Some(service)
            || self
                .secondary
                .iter()
                .any(|sec| sec.connected && sec.cached.service.as_ref() == Some(service))
    }

    pub(super) fn projects_for_backend<'a>(
        &'a self,
        backend: &BackendId,
        fallback: &'a [snapshot::ProjectRow],
    ) -> &'a [snapshot::ProjectRow] {
        if self.primary_backend() == Some(backend) {
            return &self.primary_cached.projects;
        }
        if let Some(sec) = self.secondary.iter().find(|sec| {
            sec.cached
                .service
                .as_ref()
                .is_some_and(|s| &s.backend == backend)
        }) {
            return &sec.cached.projects;
        }
        fallback
    }

    pub(super) fn workspaces_for_backend<'a>(
        &'a self,
        backend: &BackendId,
        fallback: &'a [snapshot::WorkspaceRow],
    ) -> &'a [snapshot::WorkspaceRow] {
        if self.primary_backend() == Some(backend) {
            return &self.primary_cached.workspaces;
        }
        if let Some(sec) = self.secondary.iter().find(|sec| {
            sec.cached
                .service
                .as_ref()
                .is_some_and(|s| &s.backend == backend)
        }) {
            return &sec.cached.workspaces;
        }
        fallback
    }

    pub(super) fn apply_secondary_to_model(
        &self,
        backend: &BackendId,
        model: &mut Snapshot,
    ) -> bool {
        let Some(sec) = self.secondary.iter().find(|sec| {
            sec.connected
                && sec
                    .cached
                    .service
                    .as_ref()
                    .is_some_and(|s| &s.backend == backend)
        }) else {
            return false;
        };
        let Some(service) = &sec.cached.service else {
            return false;
        };
        model.registry_service = Some(service.clone());
        model.registry_version = sec.cached.version.clone();
        model.projects = sec.cached.projects.clone();
        model.workspaces = sec.cached.workspaces.clone();
        model.server_hostname = sec.hostname.clone();
        model.link_health = sec.link_health;
        true
    }

    pub(super) fn next_deadline(&self) -> Option<Instant> {
        if self.stopping {
            return None;
        }
        self.secondary
            .iter()
            .filter_map(|sec| sec.reconnect.next_at)
            .min()
    }

    pub(super) fn cancel_dials(&mut self) {
        self.stopping = true;
        for dial in &mut self.dials {
            dial.cancel("The worker stopped before connecting");
        }
    }

    pub(super) fn disconnect_all(&mut self) {
        self.cancel_dials();
        for sec in &mut self.secondary {
            sec.disconnect(true);
        }
    }
}

pub(super) fn is_dead_link(health: Option<LinkHealthSnapshot>) -> bool {
    health.is_some_and(|snapshot| {
        snapshot.health == LinkHealth::Suspect && snapshot.consecutive_misses >= DEAD_LINK_MISSES
    })
}

#[cfg(test)]
mod tests;
