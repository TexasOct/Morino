//! Headless surface for the service-level suites in the workspace `tests/` package.
//!
//! Only the `service-tests` feature compiles this module. Every item here is a
//! deliberate seam for a case that drives a real daemon; types that would leak
//! private runtime state behind it are wrapped instead of widened.
#![doc(hidden)]
#![allow(clippy::needless_pass_by_value)]
use std::sync::{atomic::AtomicBool, mpsc::Receiver};
use std::{
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::Arc,
};

use morino_api::snapshots::RegistrySnapshot;
use morino_api::{
    BackendError, ErrorCode, ServiceId, SessionKey, WorkspaceKey,
    observe::{Status, StreamId},
    snapshots::{SessionSnapshot, ViewportSource},
};
use morino_domain::workspace::ClientFormFactor;
use morino_paths::UserPaths;
use morino_ui_core::ipc::request::RequestError;
use morino_ui_git::ipc::RemoteGit;
use morino_ui_terminal::daemon::PtyLane;
use morino_wire::surface::{WireSurfaceMutateReply, WireSurfaceMutation, WireSurfaceSnapshot};

use crate::ClientControl;
pub use crate::persistence::preferences::{
    ClientDraftPersistenceHost, DeviceFileTreePreferences, LocalFileTreePreferences,
    load_local_preferences, open_profile_preferences, open_remote_preferences,
};
use crate::{
    LinkHealthSnapshot, RemoteClient, RemoteError, RemoteWorkspace, ipc::surface::SurfaceStream,
};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use crate::{
    ipc::fixtures::scripted_registry_daemon,
    management::{LocalLaunch, LocalProfile, ensure_private_directory},
};
pub use crate::{
    ipc::{CompletedPairing, PairInput, pair_with_host, pair_with_host_with_relay},
    runtime::{ClientInstaller, Feature, FeatureOwner},
};

/// A backend-owner failure, kept public without widening the runtime's `Failure`.
#[derive(Debug)]
pub struct OwnerFailure {
    /// The diagnostic text the runtime records for this stage.
    pub detail: String,
}

/// The verified daemon link and member-activity stream behind one workspace backend.
pub struct BackendOwner(crate::runtime::workspace::backend::BackendOwner);

impl BackendOwner {
    /// Own one daemon profile's link and client directory.
    pub fn new(profile: crate::management::LocalProfile, client_directory: PathBuf) -> Self {
        Self(crate::runtime::workspace::backend::BackendOwner::new(
            profile,
            client_directory,
        ))
    }

    /// Verify the link and read the initial workspace registry.
    pub fn connect(&mut self) -> Result<(RegistrySnapshot, ServiceId), OwnerFailure> {
        self.0
            .service_connect()
            .map_err(|detail| OwnerFailure { detail })
    }

    /// Establish only the authenticated, bootstrap-verified link.
    pub fn connect_link(&mut self) -> Result<ServiceId, OwnerFailure> {
        self.0
            .service_connect_link()
            .map_err(|detail| OwnerFailure { detail })
    }

    /// Read the initial registry over an already-verified link.
    pub fn read_initial_registry(
        &mut self,
        service: &ServiceId,
    ) -> Result<RegistrySnapshot, OwnerFailure> {
        self.0
            .service_read_initial_registry(service)
            .map_err(|detail| OwnerFailure { detail })
    }

    /// The control lane this owner holds, if any.
    pub fn control(&self) -> Result<&ClientControl, &'static str> {
        self.0.control()
    }

    /// Drop the current link and its member stream.
    pub fn disconnect(&mut self) {
        self.0.disconnect();
    }
}

/// Derive the client data directory under an iOS app container root.
pub fn ios_client_directory(home: &Path) -> PathBuf {
    let home = home.as_os_str().to_os_string();
    UserPaths::from_ios_environment(|name| (name == "HOME").then(|| home.clone()))
        .client()
        .to_path_buf()
}

/// The client runtime connection, restricted to the operations a service case drives.
pub struct Connection(crate::runtime::Connection);

/// One daemon-profile edit, mirrored from the runtime's crate-private enum.
pub enum ProfileChange {
    /// Add a registered profile.
    Add(crate::daemon::ProfileDraft),
    /// Replace a registered profile.
    Update(crate::daemon::ProfileId, crate::daemon::ProfileDraft),
    /// Remove a registered profile.
    Remove(crate::daemon::ProfileId),
}

impl ProfileChange {
    fn into_runtime(self) -> crate::runtime::ProfileChange {
        match self {
            Self::Add(draft) => crate::runtime::ProfileChange::Add(draft),
            Self::Update(id, draft) => crate::runtime::ProfileChange::Update(id, draft),
            Self::Remove(id) => crate::runtime::ProfileChange::Remove(id),
        }
    }
}

/// A daemon link that should be treated as dead after its misses.
pub fn is_dead_link(health: Option<LinkHealthSnapshot>) -> bool {
    crate::daemon::is_dead_link(health)
}

/// Persists a freshly paired remote profile in `client_directory` and opens its
/// authenticated control lane without widening `daemon::dial` or `DaemonTarget`.
pub fn connect_paired_control(
    client_directory: &Path,
    credentials_directory: &Path,
    draft: crate::daemon::ProfileDraft,
    expected_backend: morino_api::BackendId,
) -> Result<ClientControl, String> {
    let store = crate::daemon::ProfileStore::new(client_directory.join("hosts"))
        .map_err(|error| error.to_string())?
        .with_credentials_dir(credentials_directory);
    let (profile_id, catalog) = store
        .add_paired(draft, expected_backend)
        .map_err(|error| error.to_string())?;
    let record = catalog
        .get(&profile_id)
        .ok_or_else(|| "paired profile missing after insert".to_owned())?;
    let target = crate::daemon::DaemonTarget::from_profile_record_in(record, credentials_directory)
        .map_err(|error| error.to_string())?;
    crate::daemon::dial::connect_target(&target, "probe-client", "test")
        .map(|admitted| admitted.control)
        .map_err(|error| error.to_string())
}

impl Connection {
    /// Start an isolated connection to an already running daemon socket.
    pub fn start_isolated(socket: PathBuf, client_directory: PathBuf) -> std::io::Result<Self> {
        crate::runtime::Connection::start_isolated(socket, client_directory).map(Self)
    }

    /// Same as [`Self::start_isolated`] with a feature installer.
    pub fn start_isolated_with(
        socket: PathBuf,
        client_directory: PathBuf,
        installer: crate::runtime::ClientInstaller,
    ) -> std::io::Result<Self> {
        crate::runtime::Connection::start_isolated_with(socket, client_directory, installer)
            .map(Self)
    }

    /// Start with an explicit management profile and startup selection.
    pub fn start_with_profile(
        profile: crate::management::LocalProfile,
        client_directory: PathBuf,
        startup_profile: Option<crate::daemon::ProfileId>,
        local_ready: Arc<AtomicBool>,
        installer: crate::runtime::ClientInstaller,
    ) -> std::io::Result<Self> {
        crate::runtime::Connection::start_with_profile(
            profile,
            client_directory,
            startup_profile,
            local_ready,
            installer,
        )
        .map(Self)
    }

    /// Start an isolated connection against a profile.
    pub fn start_in(
        profile: crate::management::LocalProfile,
        client_directory: PathBuf,
        local_ready: Arc<AtomicBool>,
    ) -> std::io::Result<Self> {
        crate::runtime::Connection::start_in(profile, client_directory, local_ready).map(Self)
    }

    /// Start with an explicit management profile and feature installer.
    pub fn start_in_with(
        profile: crate::management::LocalProfile,
        client_directory: PathBuf,
        local_ready: Arc<AtomicBool>,
        installer: crate::runtime::ClientInstaller,
    ) -> std::io::Result<Self> {
        crate::runtime::Connection::start_in_with(profile, client_directory, local_ready, installer)
            .map(Self)
    }

    /// Select a workspace and return the request revision.
    pub fn select(&self, key: WorkspaceKey) -> Result<u64, String> {
        self.0.select(key)
    }

    /// Select a workspace with session hints.
    pub fn select_with_hints(
        &self,
        key: WorkspaceKey,
        hints: Vec<SessionKey>,
    ) -> Result<u64, String> {
        self.0.select_with_hints(key, hints)
    }

    /// Reconnect the retained workspace.
    pub fn reconnect(&self) -> Result<u64, String> {
        self.0.reconnect()
    }

    /// Take the latest published snapshot.
    pub fn take(&self) -> Option<morino_ui_workspace::snapshot::Snapshot> {
        self.0.take()
    }

    /// Wake the runtime worker loop immediately.
    pub fn wake_worker(&self) {
        self.0.wake_worker();
    }

    /// Install the client presentation store so prewarm and layout sync can run.
    pub fn install_presentation_store(&self, store: morino_ui_core::store::ClientStore) {
        self.0.install_presentation_store(store);
    }

    /// Signal that initial window layout is ready so background prewarm begins.
    pub fn prewarm_after_window_layout(&self) {
        self.0.prewarm_after_window_layout();
    }

    /// Stop the worker and its feature gates.
    pub fn stop(&self) {
        self.0.stop();
    }

    /// A feature handle installed by the feature installer.
    pub fn feature<H: crate::runtime::Feature>(&self) -> Option<&H> {
        self.0.feature::<H>()
    }

    /// Connect a registered daemon profile.
    pub fn connect_daemon(
        &self,
        id: crate::daemon::ProfileId,
    ) -> Result<Receiver<Result<(), String>>, String> {
        self.0.connect_daemon(id)
    }

    /// Disconnect a registered daemon profile.
    pub fn disconnect_daemon(&self, id: crate::daemon::ProfileId) -> Result<(), String> {
        self.0.disconnect_daemon(id)
    }

    /// Reload the daemon profile catalog.
    pub fn reload_daemons(&self) -> Result<(), String> {
        self.0.reload_daemons()
    }

    /// Forward a normalized platform lifecycle, power, network, or memory signal.
    pub fn send_platform_signal(&self, signal: morino_ui_core::runtime::activity::PlatformSignal) {
        self.0.send_platform_signal(signal);
    }

    /// Load the registered daemon profile catalog.
    pub fn load_daemon_profiles(
        &self,
    ) -> Result<Receiver<Result<crate::daemon::ProfileCatalog, String>>, String> {
        self.0.load_daemon_profiles()
    }

    /// Add a daemon URL profile and connect it inside the worker.
    pub fn add_daemon_url(
        &self,
        id: crate::daemon::ProfileId,
        label: String,
        url: String,
    ) -> Result<Receiver<Result<(), String>>, String> {
        self.0.add_daemon_url(id, label, url)
    }

    /// Persist a freshly paired TLS profile and connect it inside the worker.
    pub fn add_paired_and_connect(
        &self,
        draft: crate::daemon::ProfileDraft,
        expected_backend: morino_api::BackendId,
    ) -> Result<Receiver<Result<(), String>>, String> {
        self.0.add_paired_and_connect(draft, expected_backend)
    }

    /// Return the currently attached workspace lane for `workspace`, if any.
    pub fn workspace_lane(&self, workspace: &WorkspaceKey) -> Option<Arc<RemoteWorkspace>> {
        self.0.workspace_lane(workspace)
    }

    /// Create a workspace on `service` via the runtime's `WorkspaceHandle`.
    pub fn create_workspace(
        &self,
        request: u64,
        service: ServiceId,
        project: morino_domain::workspace::ProjectId,
        title: String,
        worktree_base: Option<String>,
    ) -> Result<morino_ui_workspace::runtime::CreateWorkspaceResult, String> {
        let handle = self
            .0
            .feature::<crate::runtime::WorkspaceHandle>()
            .ok_or_else(|| "workspace handle not installed".to_owned())?;
        handle.create_workspace(request, service, project, title, worktree_base)
    }

    /// Apply a profile edit and return the resulting catalog.
    pub fn edit_daemon_profiles(
        &self,
        revision: u64,
        change: ProfileChange,
    ) -> Result<Receiver<Result<crate::daemon::ProfileCatalog, String>>, String> {
        self.0.edit_daemon_profiles(revision, change.into_runtime())
    }

    /// Queue a non-blocking `surface.mutate.v1` mutation for `backend`.
    pub fn send_surface_mutation(
        &self,
        backend: &morino_api::BackendId,
        mutation: WireSurfaceMutation,
    ) -> bool {
        self.0.send_surface_mutation(backend, mutation)
    }
}

impl RemoteWorkspace {
    pub fn git(&self) -> RemoteGit {
        RemoteGit::new(self.requests().clone(), self.key().clone(), |error| {
            crate::ipc::backend::remote_failed(error.into())
        })
    }

    pub fn verify_viewport_source(
        &self,
        key: &SessionKey,
        source: &ViewportSource,
    ) -> Result<bool, RemoteError> {
        use morino_ui_sessions::plugin::SessionsWorkspaceOwner as _;
        let Some(receipt) = self
            .detail_workspace()
            .start_viewport_verification(key, source)?
        else {
            return Ok(false);
        };
        receipt.wait(self.requests()).map_err(RemoteError::from)
    }

    pub fn observe_session_detail(
        &self,
        key: SessionKey,
        timeline_limit: NonZeroU64,
    ) -> Result<SessionDetail, RemoteError> {
        if &key.workspace != self.key() {
            return Err(RemoteError::Operation(BackendError::new(
                ErrorCode::Denied,
                "session does not belong to this workspace",
            )));
        }
        self.client()
            .observe_session_detail(&self.backend().identity(), key, timeline_limit)
    }

    #[cfg(unix)]
    pub async fn subscribe_files(&self) -> Result<crate::RemoteSubscription, RemoteError> {
        let (id, stream) = self.client().subscribe_local();
        morino_ui_files::browser::open_directory_stream(self.requests(), id, self.key()).await?;
        Ok(stream)
    }

    #[cfg(unix)]
    pub fn observe_git_overview(
        &self,
    ) -> Result<morino_ui_git::ipc::overview::Overview, RequestError> {
        self.client()
            .observe_git_overview(&self.backend().identity(), self.key().clone())
    }
}

pub struct SessionDetail(morino_ui_sessions::controller::sync::transport::detail::SessionDetail);

impl SessionDetail {
    pub fn id(&self) -> &StreamId {
        self.0.id()
    }

    pub fn status(&self) -> Status {
        self.0.status()
    }

    pub fn viewport_source(&self) -> Option<ViewportSource> {
        self.0.viewport_source()
    }

    pub fn received_revision(&self) -> u64 {
        self.0.received_revision()
    }

    pub fn poll(&mut self) -> Result<Option<&SessionSnapshot>, RemoteError> {
        self.0.poll().map_err(RemoteError::from)
    }
}

pub struct SurfaceObserver(SurfaceStream);

impl SurfaceObserver {
    #[allow(clippy::result_unit_err)]
    pub fn poll(&mut self) -> Result<Option<WireSurfaceSnapshot>, ()> {
        self.0.poll()
    }
}

impl RemoteClient {
    pub fn observe_surface(
        self: &Arc<Self>,
        service: &ServiceId,
        form_factor: ClientFormFactor,
    ) -> Result<SurfaceObserver, RequestError> {
        self.register_surface(service, form_factor)
            .map(SurfaceObserver)
    }

    pub fn mutate_surface(
        &self,
        mutation: WireSurfaceMutation,
    ) -> Result<WireSurfaceMutateReply, RequestError> {
        crate::async_runtime::block_on(crate::ipc::surface::mutate_surface(
            self.requests(),
            mutation,
        ))
    }

    pub fn pty_lane(&self) -> PtyLane {
        self.shared_resource(|requests, connector| PtyLane::new(requests.clone(), connector))
    }

    pub fn observe_session_detail(
        self: &Arc<Self>,
        service: &ServiceId,
        key: SessionKey,
        timeline_limit: NonZeroU64,
    ) -> Result<SessionDetail, RemoteError> {
        morino_ui_sessions::controller::sync::transport::detail::SessionDetail::open(
            self.requests().clone(),
            service,
            key,
            timeline_limit,
            None,
        )
        .map(SessionDetail)
        .map_err(RemoteError::from)
    }

    #[cfg(unix)]
    pub fn observe_git_overview(
        &self,
        service: &ServiceId,
        workspace: WorkspaceKey,
    ) -> Result<morino_ui_git::ipc::overview::Overview, RequestError> {
        morino_ui_git::ipc::overview::Overview::open(
            self.requests().clone(),
            self.control_lane(),
            service,
            workspace,
        )
    }
}
