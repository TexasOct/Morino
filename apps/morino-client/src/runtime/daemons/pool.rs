//! Multi-daemon connection pool: primary/secondary coordination, dial admission, and health polling.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    future::Future,
    path::Path,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
    time::Instant,
};

use morino_api::{
    BackendId, ServiceId, SessionKey, WorkspaceKey,
    notifications::NotificationBaseline,
    observe::summary::{MemberSummary, WorkspaceActivity},
    snapshots::RegistrySnapshot,
};
use morino_ui_core::{
    ipc::{outbound::LinkHealthSnapshot, request::Requests},
    runtime::{
        activity::{ClientActivityMode, PlatformSyncPolicy},
        clock,
        reconnect::{ReconnectSnapshot, ReconnectState},
        scope::BackendRequests,
    },
};
use morino_ui_workspace::snapshot::{self, SequencedNotificationDelta, Snapshot};
use morino_wire::{host_agents::WireHostAgentsSnapshot, surface::WireSurfaceSnapshot};

use super::{
    commands::{Command, DialReply, ProfileChange},
    is_dead_link,
    registry_cache::CachedRegistry,
    secondary::{DialAdmission, PollReport, SecondaryDaemon, SecondaryDial},
};
use crate::{
    daemon::{
        DaemonTarget, ProfileCatalog, ProfileEdit, ProfileEndpoint, ProfileError, ProfileId,
        ProfileRecord,
    },
    ipc::ClientControl,
    management::LocalProfile,
    runtime::{DAEMON_DISCONNECTED, workspace::backend::BackendOwner},
};

const MAX_OPEN_DAEMONS: usize = 8;
const MAX_NOTIFICATION_DELTAS: usize = 256;

/// Manages primary daemon projection metadata and any registered secondary daemons.
#[derive(Default)]
pub(in crate::runtime) struct DaemonPool {
    startup_profile: Option<ProfileId>,
    startup_label: Option<String>,
    local_color: Option<String>,
    primary_cached: CachedRegistry,
    last_primary_backend: Option<BackendId>,
    primary_hostname: Option<String>,
    primary_app_version: Option<String>,
    primary_install_mode: Option<String>,
    primary_can_upgrade: bool,
    primary_update_channel: Option<String>,
    primary_link_health: Option<LinkHealthSnapshot>,
    primary_error: Option<String>,
    primary_reconnect: ReconnectSnapshot,
    pub(super) secondary: Vec<SecondaryDaemon>,
    pub(super) dials: Vec<SecondaryDial>,
    route_streams: HashMap<String, crate::ipc::DeviceRoutesStream>,
    route_stream_tasks:
        Vec<tokio::task::JoinHandle<Option<(String, crate::ipc::DeviceRoutesStream)>>>,
    route_sync_seq: u64,
    route_sync_tx: Option<std::sync::mpsc::Sender<RouteSyncEvent>>,
    route_sync_rx: Option<std::sync::mpsc::Receiver<RouteSyncEvent>>,
    member_activity: Arc<HashMap<WorkspaceKey, WorkspaceActivity>>,
    member_summaries: Arc<HashMap<SessionKey, MemberSummary>>,
    populated_workspaces: Arc<HashSet<WorkspaceKey>>,
    surface_snapshots: Arc<HashMap<BackendId, Arc<WireSurfaceSnapshot>>>,
    surface_sync_backends: Arc<HashSet<BackendId>>,
    host_agents_snapshots: Arc<HashMap<BackendId, Arc<WireHostAgentsSnapshot>>>,
    host_agents_sync_backends: Arc<HashSet<BackendId>>,
    notification_baselines: Arc<HashMap<BackendId, Arc<NotificationBaseline>>>,
    // DEPRECATED(notifications-legacy): capability cutover flag for legacy client-side notification fallback.
    authoritative_notification_backends: Arc<HashSet<BackendId>>,
    push_supported_backends: Arc<HashSet<BackendId>>,
    notification_deltas: VecDeque<SequencedNotificationDelta>,
    notification_deltas_snapshot: Arc<Vec<SequencedNotificationDelta>>,
    next_notification_seq: u64,
    stopping: bool,
    dirty: bool,
}

enum RouteSyncEvent {
    Bundle {
        device_id: String,
        bundle: morino_wire::pairing::WireDeviceRouteBundle,
    },
    DiscoveredLan {
        device_id: String,
        endpoints: Vec<String>,
        port: u16,
    },
    PromoteReady {
        profile_id: ProfileId,
    },
    RegistryRefreshed {
        service: ServiceId,
        registry: RegistrySnapshot,
    },
}

impl DaemonPool {
    pub(in crate::runtime) fn with_startup_profile(startup_profile: Option<ProfileId>) -> Self {
        Self {
            startup_profile,
            ..Self::default()
        }
    }

    pub(in crate::runtime) fn detach_startup_profile(&mut self, primary: &mut BackendOwner) {
        let id = self.startup_profile.take();
        let socket = primary.local_socket().map(Path::to_path_buf);
        let client_directory = primary.client_directory().to_path_buf();
        let profiles_directory = primary.profiles_directory().to_path_buf();
        let credentials_directory = primary.credentials_directory().to_path_buf();
        primary.disconnect();
        // An explicit launch remains attach-only, including its local fallback.
        *primary = BackendOwner::new_in(
            LocalProfile::attach(crate::default_socket_path()),
            client_directory,
            profiles_directory,
            credentials_directory,
        );
        let cached = std::mem::take(&mut self.primary_cached);
        let hostname = self.primary_hostname.take();
        self.startup_label = None;
        self.primary_error = None;
        self.primary_link_health = None;
        self.primary_reconnect = Default::default();
        self.last_primary_backend = None;
        // On Disconnect the profile remains saved. Retain its read-only snapshot,
        // but never hand it to a registration whose endpoint or pin was changed.
        if let Ok(catalog) = primary.profile_store().and_then(|store| store.load()) {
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

    pub(in crate::runtime) fn registry_refresh_callback(
        &mut self,
    ) -> impl FnOnce(ServiceId, RegistrySnapshot) + Send + 'static {
        let tx = self.route_sync_sender();
        move |service, registry| {
            let _ = tx.send(RouteSyncEvent::RegistryRefreshed { service, registry });
        }
    }

    fn route_sync_sender(&mut self) -> std::sync::mpsc::Sender<RouteSyncEvent> {
        if let Some(tx) = &self.route_sync_tx {
            return tx.clone();
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.route_sync_tx = Some(tx.clone());
        self.route_sync_rx = Some(rx);
        tx
    }

    pub(in crate::runtime) fn set_primary_connected(
        &mut self,
        service: ServiceId,
        registry: &RegistrySnapshot,
        hostname: Option<String>,
    ) {
        self.last_primary_backend = Some(service.backend.clone());
        self.primary_cached.set(service, registry);
        self.primary_hostname = hostname;
        self.primary_error = None;
        self.dirty = true;
    }

    pub(in crate::runtime) fn set_primary_error(&mut self, error: Option<String>) {
        if self.primary_error != error {
            self.primary_error = error;
            self.dirty = true;
        }
    }

    pub(in crate::runtime) fn clear_primary_authority(&mut self) {
        self.primary_cached.clear_authority();
        self.primary_link_health = None;
        self.dirty = true;
    }

    pub(in crate::runtime) fn sync_rows_into(
        &mut self,
        primary: &BackendOwner,
        primary_reconnect: &ReconnectState,
        model: &mut Snapshot,
    ) {
        self.primary_reconnect = primary_reconnect.snapshot();
        let primary_connected = primary
            .control()
            .is_ok_and(|control| control.client().closed_reason().is_none());
        model.daemons = self.build_rows(primary, primary_connected);
        self.dirty = false;
    }

    pub(in crate::runtime) fn primary_backend(&self) -> Option<&BackendId> {
        self.primary_cached
            .service
            .as_ref()
            .map(|service| &service.backend)
    }

    pub(in crate::runtime) fn last_primary_backend(&self) -> Option<&BackendId> {
        self.last_primary_backend.as_ref()
    }

    pub(in crate::runtime) fn profile_backend(&self, id: &ProfileId) -> Option<&BackendId> {
        self.secondary
            .iter()
            .find(|sec| &sec.record.id == id)?
            .backend_id()
    }

    pub(in crate::runtime) fn owns_backend(&self, backend: &BackendId) -> bool {
        self.secondary
            .iter()
            .any(|sec| sec.backend_id() == Some(backend))
    }

    pub(in crate::runtime) fn mark_secondary_link_lost(
        &mut self,
        backend: &BackendId,
        reason: String,
    ) {
        if let Some(sec) = self
            .secondary
            .iter_mut()
            .find(|sec| sec.backend_id() == Some(backend))
        {
            sec.mark_link_lost(reason);
            self.dirty = true;
        }
    }

    pub(in crate::runtime) fn probe_backend_now(&mut self, backend: &BackendId) {
        let now = Instant::now();
        if let Some(sec) = self
            .secondary
            .iter_mut()
            .find(|sec| sec.backend_id() == Some(backend))
        {
            let in_flight = self
                .dials
                .iter()
                .any(|dial| dial.admission.is_some() && dial.attempted.id == sec.record.id);
            if !sec.connected
                && !sec.explicitly_disconnected
                && (sec.cached.service.is_some() || sec.record.expected_backend.is_some())
                && !sec.record.configuration.endpoint.is_unsupported()
                && !in_flight
            {
                sec.reconnect.retry_now(now);
                self.dirty = true;
            }
        }
    }

    pub(in crate::runtime) fn apply_primary_to_model(&self, model: &mut Snapshot) -> bool {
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

    pub(in crate::runtime) fn update_registry_for(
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

    pub(in crate::runtime) fn project_registry_for(
        &self,
        service: &ServiceId,
        model: &mut Snapshot,
    ) {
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

    pub(in crate::runtime) fn sync_catalog(&mut self, primary: &BackendOwner) {
        let Ok(store) = primary.profile_store() else {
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
            let _ = self.start_secondary(&id, primary, None, true);
        }
    }

    fn is_primary_endpoint(endpoint: &ProfileEndpoint, primary: &BackendOwner) -> bool {
        matches!((endpoint, primary.local_socket()),
            (ProfileEndpoint::Unix { socket }, Some(local)) if socket.as_path() == local)
    }

    fn reconcile_catalog(&mut self, catalog: ProfileCatalog, primary: &BackendOwner) {
        self.local_color = catalog.local_color.as_ref().map(|c| c.as_str().to_owned());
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
                    // A label or color change does not revoke a live lane.
                    existing.record = record;
                    next.push(existing);
                    continue;
                }
                existing.disconnect(false);
            }
            next.push(SecondaryDaemon::from_record(
                record,
                primary.client_directory(),
                primary.credentials_directory(),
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
        let store = primary.profile_store()?;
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
            ProfileChange::UpdateAppearance { id, label, color } => {
                ProfileEdit::UpdateAppearance { id, label, color }
            }
            ProfileChange::SetLocalColor(color) => ProfileEdit::SetLocalColor { color },
            ProfileChange::Remove(id) => ProfileEdit::Remove { id },
        };
        let catalog = store.edit(revision, edit)?;
        self.reconcile_catalog(catalog.clone(), primary);
        Ok(catalog)
    }

    /// Returns true when the runtime must detach its explicit startup connection.
    pub(in crate::runtime) fn handle_command(
        &mut self,
        command: Command,
        primary: &BackendOwner,
    ) -> bool {
        match command {
            Command::Connect { id, result } => {
                self.request_secondary(&id, primary, result);
            }
            Command::AddPairedAndConnect {
                draft,
                expected_backend,
                result,
            } => {
                let saved = primary
                    .profile_store()
                    .and_then(|store| store.add_paired(draft, expected_backend))
                    .map_err(|error| error.to_string());
                match saved {
                    Ok((id, catalog)) => {
                        self.reconcile_catalog(catalog, primary);
                        self.request_secondary(&id, primary, result);
                    }
                    Err(error) => {
                        let _ = result.try_send(Err(error));
                    }
                }
            }
            #[cfg(feature = "service-tests")]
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
            Command::ProbeOffline => {
                if self.secondary.is_empty() {
                    self.sync_catalog(primary);
                }
                let now = Instant::now();
                for sec in &mut self.secondary {
                    let in_flight = self
                        .dials
                        .iter()
                        .any(|dial| dial.admission.is_some() && dial.attempted.id == sec.record.id);
                    if !sec.connected
                        && !sec.explicitly_disconnected
                        && (sec.cached.service.is_some() || sec.record.expected_backend.is_some())
                        && !sec.record.configuration.endpoint.is_unsupported()
                        && !in_flight
                    {
                        sec.reconnect.retry_now(now);
                        self.dirty = true;
                    }
                }
            }
            Command::ProbeLatency => {
                if primary
                    .control()
                    .is_ok_and(|control| control.client().closed_reason().is_none())
                {
                    primary.probe_latency_now();
                }
                for sec in &self.secondary {
                    if sec.connected
                        && let Some(owner) = &sec.owner
                        && owner
                            .control()
                            .is_ok_and(|control| control.client().closed_reason().is_none())
                    {
                        owner.probe_latency_now();
                    }
                }
            }
            #[cfg(any(test, feature = "service-tests"))]
            Command::Reload => {
                self.sync_catalog(primary);
            }
            Command::LoadProfiles { result } => {
                let reply = primary
                    .profile_store()
                    .and_then(|store| store.load())
                    .map_err(|error| error.to_string());
                let _ = result.try_send(reply);
            }
            Command::NotificationsCommand {
                backend,
                command,
                result,
            } => {
                let control = match self.control_for_backend(primary, &backend) {
                    Ok(control) => control.clone(),
                    Err(err) => {
                        let _ = result.try_send(Err(err.to_owned()));
                        return false;
                    }
                };
                let service = match control.daemon_service_id() {
                    Ok(service) => service,
                    Err(err) => {
                        let _ = result.try_send(Err(err.to_string()));
                        return false;
                    }
                };
                let _ = crate::async_runtime::spawn(async move {
                    let reply = control
                        .notifications_command_at(&service, &command)
                        .await
                        .map_err(|err| err.to_string());
                    let _ = result.try_send(reply);
                });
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
            Command::RevalidateNow => {}
        }
        false
    }

    #[cfg(feature = "service-tests")]
    fn add_url(
        &mut self,
        id: &ProfileId,
        label: String,
        url: &str,
        primary: &BackendOwner,
    ) -> Result<(), String> {
        let draft = crate::daemon::ProfileDraft::from_url(label, url).map_err(|e| e.to_string())?;
        let store = primary.profile_store().map_err(|e| e.to_string())?;
        let catalog = store.load().map_err(|e| e.to_string())?;
        let edit = if catalog.get(id).is_some() {
            ProfileEdit::Update {
                id: id.clone(),
                configuration: draft,
            }
        } else {
            ProfileEdit::Add {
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
                let result = primary
                    .profile_store()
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
        let target =
            match DaemonTarget::from_profile_record_in(&attempted, primary.credentials_directory())
            {
                Ok(target) => target,
                Err(error) => {
                    let message = error.to_string();
                    self.secondary[index].error = Some(message.clone());
                    self.dirty = true;
                    return Err(message);
                }
            };
        if let Some(socket) = target.local_socket()
            && primary.local_socket().is_some_and(|p| p == socket)
        {
            let message = ProfileError::DuplicateBackend.to_string();
            self.secondary[index].error = Some(message.clone());
            self.dirty = true;
            return Err(message);
        }
        let mut owner = BackendOwner::new_target_in(
            target,
            primary.client_directory().to_path_buf(),
            primary.profiles_directory().to_path_buf(),
            primary.credentials_directory().to_path_buf(),
        );
        let sec = &mut self.secondary[index];
        let reconnect = reconnect || sec.reconnect.next_at.take().is_some();
        sec.explicitly_disconnected = false;
        self.dirty = true;
        self.dials.push(SecondaryDial {
            attempted,
            started_clock: clock::sample(),
            admission: Some(DialAdmission {
                reconnect,
                replies: reply.cloned().into_iter().collect(),
            }),
            task: crate::async_runtime::spawn_blocking(move || {
                let service = owner.connect_link().map_err(|error| error.detail)?;
                let registry = match owner.read_initial_registry(&service) {
                    Ok(registry) => registry,
                    Err(error) => {
                        owner.disconnect();
                        return Err(error.detail);
                    }
                };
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
        let installed = primary
            .profile_store()
            .and_then(|store| store.validate_dial(attempted, &service.backend))
            .map_err(|error| error.to_string())?;
        let backend = service.backend.clone();
        let hostname = owner.server_hostname().flatten();
        let link_health = owner.link_health();
        let paired_device = match &installed.configuration.endpoint {
            ProfileEndpoint::PairedTls { device_id, .. } => Some(device_id.clone()),
            _ => None,
        };
        let sync_target = paired_device.as_ref().and_then(|device_id| {
            let control = owner.control().ok()?.clone();
            let bootstrap_rev = control.bootstrap().route_revision;
            let creds_dir = primary.credentials_directory().to_path_buf();
            Some((
                device_id.clone(),
                control,
                service.clone(),
                bootstrap_rev,
                creds_dir,
            ))
        });
        let sec = &mut self.secondary[index];
        sec.record = installed;
        sec.capture_bootstrap_info(&owner);
        sec.upstream_auth = None;
        sec.owner = Some(owner);
        sec.cached.set(service, &registry);
        sec.hostname = hostname;
        sec.connected = true;
        sec.link_health = link_health;
        sec.wake_verified_seq = link_health.map_or(0, |h| h.wake_verified_seq);
        sec.reconnect.clear();
        sec.error = None;
        if let Some((device_id, control, svc, bootstrap_rev, creds_dir)) = sync_target {
            let tx = self.route_sync_sender();
            let device_id_for_get = device_id.clone();
            let control_for_get = control.clone();
            let svc_for_get = svc.clone();
            let _ = crate::async_runtime::spawn_blocking(move || {
                let stored_rev = crate::daemon::credentials::CredentialStore::new(&creds_dir)
                    .load(&device_id_for_get)
                    .map(|c| c.route_revision)
                    .unwrap_or(0);
                if bootstrap_rev > stored_rev
                    && let Ok(bundle) = control_for_get.device_routes_get(&svc_for_get)
                {
                    let _ = tx.send(RouteSyncEvent::Bundle {
                        device_id: device_id_for_get,
                        bundle,
                    });
                }
            });
            self.route_streams.remove(&device_id);
            let task = crate::async_runtime::spawn_blocking(move || {
                control
                    .observe_device_routes(&svc)
                    .ok()
                    .map(|stream| (device_id, stream))
            });
            self.route_stream_tasks.push(task);
        }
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
        if let Some(hint) = crate::daemon::dial::parse_upstream_auth_error(error) {
            sec.error = Some(format!("{} authorization required", hint.network_label));
            sec.upstream_auth = Some(hint);
        } else {
            sec.error = Some(error.to_owned());
        }
        if (reconnect || sec.record.expected_backend.is_some())
            && !sec.explicitly_disconnected
            && error != ProfileError::Conflict.to_string()
        {
            sec.reconnect.schedule_keepalive(Instant::now());
        }
        self.dirty = true;
    }

    pub(in crate::runtime) fn set_suspended(&mut self, suspended: bool) {
        if suspended {
            for dial in &mut self.dials {
                dial.cancel("System suspended before connection completed");
            }
        }
        for sec in &mut self.secondary {
            sec.reconnect.set_suspended(suspended);
        }
        self.dirty = true;
    }

    pub(in crate::runtime) fn park_all_secondary(&mut self) {
        for dial in &mut self.dials {
            dial.cancel("Connection parked while backgrounded");
        }
        for sec in &mut self.secondary {
            if !sec.explicitly_disconnected {
                sec.park();
            }
        }
        self.dirty = true;
    }

    pub(in crate::runtime) fn unpark_all_secondary(&mut self, primary: &BackendOwner) {
        let now = Instant::now();
        let mut ids = Vec::new();
        for sec in &mut self.secondary {
            sec.reconnect.set_suspended(false);
            if !sec.connected
                && !sec.explicitly_disconnected
                && (sec.cached.service.is_some() || sec.record.expected_backend.is_some())
                && !sec.record.configuration.endpoint.is_unsupported()
            {
                sec.reconnect.reset_and_retry_now(now);
                ids.push(sec.record.id.clone());
            }
        }
        for id in ids {
            let _ = self.start_secondary(&id, primary, None, true);
        }
        self.dirty = true;
    }

    pub(in crate::runtime) fn on_wake_or_network_change(
        &mut self,
        _primary: &BackendOwner,
        cancel_stale_dials: bool,
    ) {
        let now = Instant::now();
        let wake_clock = clock::sample();
        if cancel_stale_dials {
            for dial in &mut self.dials {
                if dial.started_clock.continuous <= wake_clock.continuous {
                    dial.cancel("Connection attempt superseded by wake or network change");
                }
            }
        }
        let mut dhcp_heal_targets = Vec::new();
        for sec in &mut self.secondary {
            sec.reconnect.set_suspended(false);
            if sec.connected {
                if let Some(owner) = &sec.owner {
                    owner.probe_wake_now();
                }
                if let ProfileEndpoint::PairedTls { device_id, .. } =
                    &sec.record.configuration.endpoint
                    && crate::daemon::dial::should_promote_to_lan(device_id)
                {
                    sec.lan_promote_at = Some(now + std::time::Duration::from_millis(1500));
                }
            } else if !sec.explicitly_disconnected
                && (sec.cached.service.is_some() || sec.record.expected_backend.is_some())
                && !sec.record.configuration.endpoint.is_unsupported()
            {
                if let ProfileEndpoint::PairedTls {
                    device_id,
                    server_pin,
                    ..
                } = &sec.record.configuration.endpoint
                {
                    dhcp_heal_targets.push((device_id.clone(), server_pin.clone()));
                }
                sec.reconnect.reset_and_retry_now(now);
            }
        }
        if !dhcp_heal_targets.is_empty() {
            let tx = self.route_sync_sender();
            for (device_id, pin) in dhcp_heal_targets {
                let tx_clone = tx.clone();
                let _ = crate::async_runtime::spawn_blocking(move || {
                    if let Some((endpoints, port)) = crate::ipc::discover_host_by_pin(
                        &pin,
                        std::time::Duration::from_millis(1500),
                    ) {
                        let _ = tx_clone.send(RouteSyncEvent::DiscoveredLan {
                            device_id,
                            endpoints,
                            port,
                        });
                    }
                });
            }
        }
        self.dirty = true;
    }

    pub(in crate::runtime) fn schedule_all_registry_refresh_now(&mut self) {
        self.primary_cached.schedule_registry_refresh_now();
        for sec in &mut self.secondary {
            if sec.connected {
                sec.cached.schedule_registry_refresh_now();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::runtime) fn poll(
        &mut self,
        primary: &mut BackendOwner,
        primary_health: Option<LinkHealthSnapshot>,
        primary_reconnect: &ReconnectState,
        active_backend: Option<&BackendId>,
        activity: ClientActivityMode,
        policy: &PlatformSyncPolicy,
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
        } else if self.primary_cached.service.is_some() && !primary_connected {
            let reason = primary
                .control()
                .ok()
                .and_then(|control| control.client().closed_reason())
                .unwrap_or_else(|| DAEMON_DISCONNECTED.to_owned());
            report.primary_dead_link = Some(reason);
            self.dirty = true;
        }
        if self.primary_link_health != primary_health {
            self.primary_link_health = primary_health;
            self.dirty = true;
        }
        if primary_connected
            && self.primary_app_version.is_none()
            && let Ok(control) = primary.control()
        {
            let bootstrap = control.bootstrap();
            let info = &bootstrap.host_info;
            if !info.app_version.is_empty() {
                self.primary_app_version = Some(info.app_version.clone());
                self.primary_install_mode =
                    Some(super::secondary::format_install_mode(info.install_mode));
                self.primary_can_upgrade = info.can_upgrade;
                self.primary_update_channel =
                    Some(super::secondary::format_update_channel(info.channel));
                self.dirty = true;
            } else if let Some(version) = control.client().server().app_version.clone() {
                self.primary_app_version = Some(version);
                self.dirty = true;
            }
        }
        // Drain background route stream opens, live broadcast events, and DHCP self-healing.
        let mut idx = 0;
        while idx < self.route_stream_tasks.len() {
            let Poll::Ready(res) =
                Pin::new(&mut self.route_stream_tasks[idx]).poll(&mut Context::from_waker(waker))
            else {
                idx += 1;
                continue;
            };
            self.route_stream_tasks.swap_remove(idx);
            if let Ok(Some((device_id, stream))) = res {
                self.route_streams.insert(device_id, stream);
            }
        }
        let mut dead_streams = Vec::new();
        let mut incoming_bundles = Vec::new();
        for (device_id, stream) in &mut self.route_streams {
            match stream.poll() {
                Ok(Some(bundle)) => incoming_bundles.push((device_id.clone(), bundle)),
                Ok(None) => {}
                Err(()) => dead_streams.push(device_id.clone()),
            }
        }
        for device_id in dead_streams {
            self.route_streams.remove(&device_id);
        }
        let mut promote_ids = Vec::new();
        let mut refreshed_registries = Vec::new();
        if let Some(rx) = self.route_sync_rx.as_ref() {
            while let Ok(event) = rx.try_recv() {
                match event {
                    RouteSyncEvent::Bundle { device_id, bundle } => {
                        incoming_bundles.push((device_id, bundle));
                    }
                    RouteSyncEvent::DiscoveredLan {
                        device_id,
                        endpoints,
                        port,
                    } => {
                        crate::daemon::dial::inject_discovered_direct(&device_id, endpoints, port);
                    }
                    RouteSyncEvent::PromoteReady { profile_id } => {
                        promote_ids.push(profile_id);
                    }
                    RouteSyncEvent::RegistryRefreshed { service, registry } => {
                        refreshed_registries.push((service, registry));
                    }
                }
            }
        }
        for (service, registry) in refreshed_registries {
            if self.update_registry_for(&service, &registry)
                && model.registry_service.as_ref() == Some(&service)
            {
                model.registry(&service.backend, &registry);
                report.changed = true;
            }
        }
        for (device_id, bundle) in incoming_bundles {
            if let Ok(updated) =
                crate::daemon::credentials::CredentialStore::new(primary.credentials_directory())
                    .apply_route_bundle(&device_id, &bundle)
            {
                let normalized = morino_wire::pairing::WireDeviceRouteBundle {
                    schema: morino_wire::WIRE_SCHEMA_VERSION,
                    device_id: updated.device_id,
                    route_revision: updated.route_revision,
                    direct: updated.direct,
                    relays: updated.relays,
                };
                crate::daemon::dial::apply_live_routes(&device_id, &normalized);
                self.route_sync_seq = self.route_sync_seq.wrapping_add(1);
                model.route_sync_seq = self.route_sync_seq;
                self.dirty = true;
                report.changed = true;
            }
        }
        // Trigger 1.5s-debounced Wi-Fi return promotion probes.
        let mut due_promotes = Vec::new();
        for sec in &mut self.secondary {
            if sec.lan_promote_at.is_some_and(|at| at <= now) {
                sec.lan_promote_at = None;
                if sec.connected
                    && let ProfileEndpoint::PairedTls { device_id, .. } =
                        &sec.record.configuration.endpoint
                {
                    due_promotes.push((sec.record.id.clone(), device_id.clone()));
                }
            }
        }
        for (profile_id, device_id) in due_promotes {
            let tx = self.route_sync_sender();
            let _ = crate::async_runtime::spawn_blocking(move || {
                if crate::daemon::dial::probe_direct_identity(
                    &device_id,
                    std::time::Duration::from_secs(3),
                )
                .is_some()
                {
                    let _ = tx.send(RouteSyncEvent::PromoteReady { profile_id });
                }
            });
        }
        for profile_id in promote_ids {
            if let Some(sec) = self
                .secondary
                .iter_mut()
                .find(|s| s.record.id == profile_id && s.connected)
            {
                sec.disconnect(false);
                let _ = self.start_secondary(&profile_id, primary, None, true);
                self.dirty = true;
            }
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
                if let Some(snap) = health
                    && snap.wake_verified_seq > sec.wake_verified_seq
                {
                    sec.wake_verified_seq = snap.wake_verified_seq;
                    if let Some(backend) = sec.backend_id().cloned() {
                        report.wake_verified_backends.push(backend);
                    }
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
            self.dirty |= self.primary_cached.poll_surface(primary, primary_connected);
            self.dirty |= self
                .primary_cached
                .poll_host_agents(primary, primary_connected);
            self.dirty |= self
                .primary_cached
                .poll_notifications(primary, primary_connected);
            for sec in &mut self.secondary {
                if let Some(owner) = &mut sec.owner {
                    self.dirty |= sec.cached.poll_members(owner, sec.connected);
                    self.dirty |= sec.cached.poll_surface(owner, sec.connected);
                    self.dirty |= sec.cached.poll_host_agents(owner, sec.connected);
                    self.dirty |= sec.cached.poll_notifications(owner, sec.connected);
                }
            }
            if self.primary_cached.poll_registry(
                primary,
                primary_connected,
                activity,
                policy,
                waker,
            ) {
                self.dirty = true;
                if let Some(service) = &self.primary_cached.service
                    && model.registry_service.as_ref() == Some(service)
                {
                    self.primary_cached.project_into(model);
                    if model.status == snapshot::Status::NoWorkspaces
                        && !model.workspaces.is_empty()
                    {
                        model.status = snapshot::Status::SelectWorkspace;
                    }
                    report.changed = true;
                }
            }
            for sec in &mut self.secondary {
                if let Some(owner) = &sec.owner
                    && sec
                        .cached
                        .poll_registry(owner, sec.connected, activity, policy, waker)
                {
                    self.dirty = true;
                    if let Some(service) = &sec.cached.service
                        && model.registry_service.as_ref() == Some(service)
                    {
                        sec.cached.project_into(model);
                        if model.status == snapshot::Status::NoWorkspaces
                            && !model.workspaces.is_empty()
                        {
                            model.status = snapshot::Status::SelectWorkspace;
                        }
                        report.changed = true;
                    }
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
                self.member_activity = Arc::new(activity);
            }
            let summaries = std::iter::once(&self.primary_cached)
                .chain(self.secondary.iter().map(|sec| &sec.cached))
                .flat_map(|cached| {
                    cached
                        .member_summaries
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone()))
                })
                .collect();
            if *self.member_summaries != summaries {
                self.member_summaries = Arc::new(summaries);
            }
            let populated: HashSet<WorkspaceKey> = primary_connected
                .then_some(&self.primary_cached)
                .into_iter()
                .chain(
                    self.secondary
                        .iter()
                        .filter(|sec| sec.connected)
                        .map(|sec| &sec.cached),
                )
                .flat_map(|cached| cached.populated_workspaces.iter().cloned())
                .collect();
            if *self.populated_workspaces != populated {
                self.populated_workspaces = Arc::new(populated);
            }
            let mut next_surface_snapshots = HashMap::new();
            let mut next_surface_backends = HashSet::new();
            if primary_connected
                && self.primary_cached.surface_supported
                && let Some(service) = &self.primary_cached.service
            {
                next_surface_backends.insert(service.backend.clone());
                if let Some(snapshot) = &self.primary_cached.surface_snapshot {
                    next_surface_snapshots.insert(service.backend.clone(), snapshot.clone());
                }
            }
            for sec in self.secondary.iter().filter(|sec| sec.connected) {
                if sec.cached.surface_supported
                    && let Some(service) = &sec.cached.service
                {
                    next_surface_backends.insert(service.backend.clone());
                    if let Some(snapshot) = &sec.cached.surface_snapshot {
                        next_surface_snapshots.insert(service.backend.clone(), snapshot.clone());
                    }
                }
            }
            if *self.surface_snapshots != next_surface_snapshots {
                self.surface_snapshots = Arc::new(next_surface_snapshots);
            }
            if *self.surface_sync_backends != next_surface_backends {
                self.surface_sync_backends = Arc::new(next_surface_backends);
            }
            let mut next_host_agents_snapshots = HashMap::new();
            let mut next_host_agents_backends = HashSet::new();
            if primary_connected
                && self.primary_cached.host_agents_supported
                && let Some(service) = &self.primary_cached.service
            {
                next_host_agents_backends.insert(service.backend.clone());
                if let Some(snapshot) = &self.primary_cached.host_agents_snapshot {
                    next_host_agents_snapshots.insert(service.backend.clone(), snapshot.clone());
                }
            }
            for sec in self.secondary.iter().filter(|sec| sec.connected) {
                if sec.cached.host_agents_supported
                    && let Some(service) = &sec.cached.service
                {
                    next_host_agents_backends.insert(service.backend.clone());
                    if let Some(snapshot) = &sec.cached.host_agents_snapshot {
                        next_host_agents_snapshots
                            .insert(service.backend.clone(), snapshot.clone());
                    }
                }
            }
            if *self.host_agents_snapshots != next_host_agents_snapshots {
                self.host_agents_snapshots = Arc::new(next_host_agents_snapshots);
            }
            if *self.host_agents_sync_backends != next_host_agents_backends {
                self.host_agents_sync_backends = Arc::new(next_host_agents_backends);
            }
            let mut next_notification_baselines = HashMap::new();
            let mut next_authoritative_backends = HashSet::new();
            let mut next_push_backends = HashSet::new();
            let mut drained_deltas = false;
            if primary_connected
                && let Some(service) = &self.primary_cached.service
            {
                if self.primary_cached.notifications_push_supported {
                    next_push_backends.insert(service.backend.clone());
                }
            }
            if primary_connected
                && self.primary_cached.notifications_supported
                && let Some(service) = &self.primary_cached.service
            {
                next_authoritative_backends.insert(service.backend.clone());
                if let Some(baseline) = &self.primary_cached.notifications_baseline {
                    next_notification_baselines.insert(service.backend.clone(), baseline.clone());
                }
                for delta in self.primary_cached.pending_notification_deltas.drain(..) {
                    self.next_notification_seq = self.next_notification_seq.wrapping_add(1).max(1);
                    self.notification_deltas.push_back(SequencedNotificationDelta {
                        seq: self.next_notification_seq,
                        backend: service.backend.clone(),
                        delta,
                    });
                    drained_deltas = true;
                }
            } else {
                self.primary_cached.pending_notification_deltas.clear();
            }
            for sec in self.secondary.iter_mut() {
                if sec.connected
                    && sec.cached.notifications_push_supported
                    && let Some(service) = &sec.cached.service
                {
                    next_push_backends.insert(service.backend.clone());
                }
                if sec.connected
                    && sec.cached.notifications_supported
                    && let Some(service) = &sec.cached.service
                {
                    next_authoritative_backends.insert(service.backend.clone());
                    if let Some(baseline) = &sec.cached.notifications_baseline {
                        next_notification_baselines
                            .insert(service.backend.clone(), baseline.clone());
                    }
                    for delta in sec.cached.pending_notification_deltas.drain(..) {
                        self.next_notification_seq =
                            self.next_notification_seq.wrapping_add(1).max(1);
                        self.notification_deltas.push_back(SequencedNotificationDelta {
                            seq: self.next_notification_seq,
                            backend: service.backend.clone(),
                            delta,
                        });
                        drained_deltas = true;
                    }
                } else {
                    sec.cached.pending_notification_deltas.clear();
                }
            }
            while self.notification_deltas.len() > MAX_NOTIFICATION_DELTAS {
                self.notification_deltas.pop_front();
            }
            if drained_deltas {
                self.notification_deltas_snapshot =
                    Arc::new(self.notification_deltas.iter().cloned().collect());
            }
            if *self.notification_baselines != next_notification_baselines {
                self.notification_baselines = Arc::new(next_notification_baselines);
            }
            if *self.authoritative_notification_backends != next_authoritative_backends {
                self.authoritative_notification_backends = Arc::new(next_authoritative_backends);
            }
            if *self.push_supported_backends != next_push_backends {
                self.push_supported_backends = Arc::new(next_push_backends);
            }
            model.daemons = self.build_rows(primary, primary_connected);
            self.dirty = false;
            report.changed = true;
        }
        if !Arc::ptr_eq(&self.member_activity, &model.member_activity) {
            model.member_activity = self.member_activity.clone();
            report.changed = true;
        }
        if !Arc::ptr_eq(&self.member_summaries, &model.member_summaries) {
            model.member_summaries = self.member_summaries.clone();
            report.changed = true;
        }
        if !Arc::ptr_eq(&self.populated_workspaces, &model.populated_workspaces) {
            model.populated_workspaces = self.populated_workspaces.clone();
            report.changed = true;
        }
        if !Arc::ptr_eq(&self.surface_snapshots, &model.surface_snapshots) {
            model.surface_snapshots = self.surface_snapshots.clone();
            report.changed = true;
        }
        if !Arc::ptr_eq(&self.surface_sync_backends, &model.surface_sync_backends) {
            model.surface_sync_backends = self.surface_sync_backends.clone();
            report.changed = true;
        }
        if !Arc::ptr_eq(&self.host_agents_snapshots, &model.host_agents_snapshots) {
            model.host_agents_snapshots = self.host_agents_snapshots.clone();
            report.changed = true;
        }
        if !Arc::ptr_eq(
            &self.host_agents_sync_backends,
            &model.host_agents_sync_backends,
        ) {
            model.host_agents_sync_backends = self.host_agents_sync_backends.clone();
            report.changed = true;
        }
        if !Arc::ptr_eq(&self.notification_baselines, &model.notification_baselines) {
            model.notification_baselines = self.notification_baselines.clone();
            report.changed = true;
        }
        if !Arc::ptr_eq(
            &self.notification_deltas_snapshot,
            &model.notification_deltas,
        ) {
            model.notification_deltas = self.notification_deltas_snapshot.clone();
            report.changed = true;
        }
        if !Arc::ptr_eq(
            &self.authoritative_notification_backends,
            &model.authoritative_notification_backends,
        ) {
            model.authoritative_notification_backends =
                self.authoritative_notification_backends.clone();
            report.changed = true;
        }
        if !Arc::ptr_eq(
            &self.push_supported_backends,
            &model.push_supported_backends,
        ) {
            model.push_supported_backends = self.push_supported_backends.clone();
            report.changed = true;
        }
        report
    }

    fn primary_is_local(&self, primary: &BackendOwner) -> bool {
        primary.is_default_local_socket()
    }

    fn build_rows(
        &self,
        primary: &BackendOwner,
        primary_connected: bool,
    ) -> Vec<snapshot::DaemonRow> {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            let _ = (primary, primary_connected);
            let mut rows = Vec::with_capacity(self.secondary.len());
            for sec in &self.secondary {
                rows.push(
                    sec.to_row(
                        self.dials
                            .iter()
                            .any(|dial| dial.admission.is_some() && dial.attempted == sec.record),
                    ),
                );
            }
            return rows;
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            use snapshot::{ATTACHED_DAEMON_ROW, LOCAL_DAEMON_ROW};
            let local = self.primary_is_local(primary);
            let id = self.startup_profile.clone();
            let key = if local {
                LOCAL_DAEMON_ROW
            } else {
                id.as_ref().map_or(ATTACHED_DAEMON_ROW, ProfileId::as_str)
            };
            let (can_manage_host, can_manage_pairing) = if primary_connected {
                primary
                    .control()
                    .ok()
                    .map(|control| {
                        let bootstrap = control.bootstrap();
                        (bootstrap.can_manage_host, bootstrap.can_manage_pairing)
                    })
                    .unwrap_or((false, false))
            } else {
                (false, false)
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
                endpoint: primary.endpoint_summary(),
                service: self.primary_cached.service.clone(),
                hostname: self
                    .primary_cached
                    .host_name
                    .clone()
                    .or_else(|| self.primary_hostname.clone()),
                verified_backend: self
                    .primary_backend()
                    .or(self.primary_cached.member_backend.as_ref())
                    .cloned(),
                connecting: self.primary_reconnect.active,
                connected: primary_connected,
                connect_supported: false,
                can_manage_host,
                can_manage_pairing,
                member_feed: self.primary_cached.member_feed,
                link_health: self.primary_link_health,
                reconnect: self.primary_reconnect,
                error: self.primary_error.clone(),
                color: self.local_color.clone(),
                app_version: self.primary_app_version.clone(),
                install_mode: self.primary_install_mode.clone(),
                can_upgrade: self.primary_can_upgrade,
                update_channel: self.primary_update_channel.clone(),
                upstream_auth_endpoint_id: None,
                upstream_auth_label: None,
                upstream_auth_url: None,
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
                    can_manage_host: false,
                    can_manage_pairing: false,
                    member_feed: Default::default(),
                    link_health: None,
                    reconnect: Default::default(),
                    error: None,
                    color: self.local_color.clone(),
                    app_version: self.primary_app_version.clone(),
                    install_mode: self.primary_install_mode.clone(),
                    can_upgrade: self.primary_can_upgrade,
                    update_channel: self.primary_update_channel.clone(),
                    upstream_auth_endpoint_id: None,
                    upstream_auth_label: None,
                    upstream_auth_url: None,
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
    }

    pub(in crate::runtime) fn control_for_backend<'a>(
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
        if self.primary_backend() == Some(backend) {
            primary.control()
        } else {
            Err("Daemon connection unavailable")
        }
    }

    pub(in crate::runtime) fn local_control_at<'a>(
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

    pub(in crate::runtime) fn pairing_control_at<'a>(
        &'a self,
        primary: &'a BackendOwner,
        service: &ServiceId,
    ) -> Result<&'a ClientControl, &'static str> {
        if let Some(sec) = self.secondary.iter().find(|sec| {
            sec.connected
                && sec.cached.service.as_ref() == Some(service)
                && matches!(
                    sec.record.configuration.endpoint,
                    ProfileEndpoint::Unix { .. } | ProfileEndpoint::PairedTls { .. }
                )
        }) {
            return sec
                .owner
                .as_ref()
                .ok_or("Daemon connection unavailable")?
                .control();
        }
        if primary.supports_host_pairing() && self.primary_cached.service.as_ref() == Some(service)
        {
            primary.control()
        } else {
            Err("Host pairing is only available on a connected local or paired host")
        }
    }

    pub(in crate::runtime) fn control_for_service<'a>(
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

    pub(in crate::runtime) fn has_connected_service(&self, service: &ServiceId) -> bool {
        self.primary_cached.service.as_ref() == Some(service)
            || self
                .secondary
                .iter()
                .any(|sec| sec.connected && sec.cached.service.as_ref() == Some(service))
    }

    pub(in crate::runtime) fn connected_services(&self, primary: &BackendOwner) -> Vec<ServiceId> {
        let mut services = Vec::new();
        if let Some(service) = &self.primary_cached.service
            && primary
                .control()
                .is_ok_and(|control| control.client().closed_reason().is_none())
        {
            services.push(service.clone());
        }
        for sec in &self.secondary {
            if sec.connected
                && let Some(service) = &sec.cached.service
                && sec
                    .owner
                    .as_ref()
                    .and_then(|owner| owner.control().ok())
                    .is_some_and(|control| control.client().closed_reason().is_none())
                && !services.contains(service)
            {
                services.push(service.clone());
            }
        }
        services
    }

    pub(in crate::runtime) fn connected_requests(
        &self,
        primary: &BackendOwner,
    ) -> Vec<BackendRequests> {
        let mut entries = Vec::new();
        if let Some(service) = &self.primary_cached.service
            && let Ok(control) = primary.control()
            && control.client().closed_reason().is_none()
        {
            entries.push(BackendRequests {
                backend: service.backend.clone(),
                requests: control.client().requests().clone(),
            });
        }
        for sec in &self.secondary {
            if sec.connected
                && let Some(service) = &sec.cached.service
                && let Some(owner) = &sec.owner
                && let Ok(control) = owner.control()
                && control.client().closed_reason().is_none()
                && !entries.iter().any(|entry| entry.backend == service.backend)
            {
                entries.push(BackendRequests {
                    backend: service.backend.clone(),
                    requests: control.client().requests().clone(),
                });
            }
        }
        entries
    }

    pub(in crate::runtime) fn surface_capable_requests(
        &self,
        primary: &BackendOwner,
    ) -> Vec<(BackendId, Arc<Requests>)> {
        let mut entries = Vec::new();
        if primary.supports_surface_sync()
            && let Some(service) = &self.primary_cached.service
            && let Ok(control) = primary.control()
            && control.client().closed_reason().is_none()
        {
            entries.push((service.backend.clone(), control.client().requests().clone()));
        }
        for sec in &self.secondary {
            if sec.connected
                && let Some(service) = &sec.cached.service
                && let Some(owner) = &sec.owner
                && owner.supports_surface_sync()
                && let Ok(control) = owner.control()
                && control.client().closed_reason().is_none()
                && !entries
                    .iter()
                    .any(|(backend, _)| backend == &service.backend)
            {
                entries.push((service.backend.clone(), control.client().requests().clone()));
            }
        }
        entries
    }

    pub(in crate::runtime) fn projects_for_backend<'a>(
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

    pub(in crate::runtime) fn workspaces_for_backend<'a>(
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

    pub(in crate::runtime) fn apply_secondary_to_model(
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
        model.registry_service = sec.cached.service.clone();
        model.registry_version = sec.cached.version.clone();
        model.projects = sec.cached.projects.clone();
        model.workspaces = sec.cached.workspaces.clone();
        model.server_hostname = sec.hostname.clone();
        model.link_health = sec.link_health;
        true
    }

    pub(in crate::runtime) fn next_deadline(&self) -> Option<Instant> {
        if self.stopping {
            return None;
        }
        self.secondary
            .iter()
            .filter_map(|sec| sec.reconnect.next_at)
            .min()
    }

    pub(in crate::runtime) fn cancel_dials(&mut self) {
        self.stopping = true;
        self.primary_cached.cancel_registry_refresh();
        for sec in &mut self.secondary {
            sec.cached.cancel_registry_refresh();
        }
        for dial in &mut self.dials {
            dial.cancel("The worker stopped before connecting");
        }
    }

    #[cfg(test)]
    pub(super) fn schedule_primary_registry_refresh_now(&mut self) {
        self.primary_cached.schedule_registry_refresh_now();
    }

    pub(in crate::runtime) fn disconnect_all(&mut self) {
        self.cancel_dials();
        for sec in &mut self.secondary {
            sec.disconnect(true);
        }
    }
}
