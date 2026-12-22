//! Headless surface for the service-level suites in the workspace `tests/` package.
//!
//! Only the `service-tests` feature compiles this module. Every item here is a
//! deliberate seam for a case that drives a real daemon; types that would leak
//! private runtime state behind it are wrapped instead of widened.
#![doc(hidden)]
#![allow(clippy::needless_pass_by_value)]
use std::sync::Arc;

#[cfg(any(target_os = "macos", target_os = "ios"))]
use std::{
    path::PathBuf,
    sync::{atomic::AtomicBool, mpsc::Receiver},
};

#[cfg(any(target_os = "macos", target_os = "ios"))]
use octarium_api::snapshots::RegistrySnapshot;
use octarium_api::{ServiceId, WorkspaceKey};

#[cfg(any(target_os = "macos", target_os = "ios"))]
use crate::ClientControl;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use crate::ipc::fixtures::scripted_registry_daemon;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use crate::ipc::{CompletedPairing, PairInput, pair_with_host};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use crate::management::{LocalLaunch, LocalProfile, ensure_private_directory};
pub use crate::persistence::preferences::{
    ClientDraftPersistenceHost, DeviceFileTreePreferences, LocalFileTreePreferences,
    load_local_preferences, open_profile_preferences, open_remote_preferences,
};
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use crate::runtime::{ClientInstaller, Feature, FeatureOwner};

/// A backend-owner failure, kept public without widening the runtime's `Failure`.
#[cfg(any(target_os = "macos", target_os = "ios"))]
#[derive(Debug)]
pub struct OwnerFailure {
    /// The diagnostic text the runtime records for this stage.
    pub detail: String,
}

/// The verified daemon link and member-activity stream behind one workspace backend.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub struct BackendOwner(crate::runtime::workspace::backend::BackendOwner);

#[cfg(any(target_os = "macos", target_os = "ios"))]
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
pub fn ios_client_directory(home: &std::path::Path) -> PathBuf {
    let home = home.as_os_str().to_os_string();
    octarium_paths::UserPaths::from_ios_environment(|name| (name == "HOME").then(|| home.clone()))
        .client()
        .to_path_buf()
}

/// The client runtime connection, restricted to the operations a service case drives.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub struct Connection(crate::runtime::Connection);

/// One daemon-profile edit, mirrored from the runtime's crate-private enum.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub enum ProfileChange {
    /// Add a registered profile.
    Add(crate::daemon::ProfileDraft),
    /// Replace a registered profile.
    Update(crate::daemon::ProfileId, crate::daemon::ProfileDraft),
    /// Remove a registered profile.
    Remove(crate::daemon::ProfileId),
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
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
pub fn is_dead_link(health: Option<crate::LinkHealthSnapshot>) -> bool {
    crate::daemon::is_dead_link(health)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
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
        hints: Vec<octarium_api::SessionKey>,
    ) -> Result<u64, String> {
        self.0.select_with_hints(key, hints)
    }

    /// Reconnect the retained workspace.
    pub fn reconnect(&self) -> Result<u64, String> {
        self.0.reconnect()
    }

    /// Take the latest published snapshot.
    pub fn take(&self) -> Option<octarium_ui_workspace::snapshot::Snapshot> {
        self.0.take()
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
    pub fn send_platform_signal(
        &self,
        signal: octarium_ui_core::runtime::activity::PlatformSignal,
    ) {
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
        expected_backend: octarium_api::BackendId,
    ) -> Result<Receiver<Result<(), String>>, String> {
        self.0.add_paired_and_connect(draft, expected_backend)
    }

    /// Return the currently attached workspace lane for `workspace`, if any.
    pub fn workspace_lane(&self, workspace: &WorkspaceKey) -> Option<Arc<crate::RemoteWorkspace>> {
        self.0.workspace_lane(workspace)
    }

    /// Create a workspace on `service` via the runtime's `WorkspaceHandle`.
    pub fn create_workspace(
        &self,
        request: u64,
        service: ServiceId,
        project: octarium_domain::workspace::ProjectId,
        title: String,
        worktree_base: Option<String>,
    ) -> Result<octarium_ui_workspace::runtime::CreateWorkspaceResult, String> {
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
        backend: &octarium_api::BackendId,
        mutation: octarium_wire::surface::WireSurfaceMutation,
    ) -> bool {
        self.0.send_surface_mutation(backend, mutation)
    }
}

impl crate::RemoteWorkspace {
    pub fn git(&self) -> octarium_ui_git::ipc::RemoteGit {
        octarium_ui_git::ipc::RemoteGit::new(self.requests().clone(), self.key().clone(), |error| {
            crate::ipc::backend::remote_failed(error.into())
        })
    }

    pub fn verify_viewport_source(
        &self,
        key: &octarium_api::SessionKey,
        source: &octarium_api::snapshots::ViewportSource,
    ) -> Result<bool, crate::RemoteError> {
        use octarium_ui_sessions::runtime::SessionsWorkspaceOwner as _;
        let Some(receipt) = self
            .detail_workspace()
            .start_viewport_verification(key, source)?
        else {
            return Ok(false);
        };
        receipt
            .wait(self.requests())
            .map_err(crate::RemoteError::from)
    }

    pub fn observe_session_detail(
        &self,
        key: octarium_api::SessionKey,
        timeline_limit: std::num::NonZeroU64,
    ) -> Result<SessionDetail, crate::RemoteError> {
        if &key.workspace != self.key() {
            return Err(crate::RemoteError::Operation(
                octarium_api::BackendError::new(
                    octarium_api::ErrorCode::Denied,
                    "session does not belong to this workspace",
                ),
            ));
        }
        self.client()
            .observe_session_detail(&self.backend().identity(), key, timeline_limit)
    }

    #[cfg(unix)]
    pub async fn subscribe_files(&self) -> Result<crate::RemoteSubscription, crate::RemoteError> {
        let (id, stream) = self.client().subscribe_local();
        octarium_ui_files::browser::open_directory_stream(self.requests(), id, self.key()).await?;
        Ok(stream)
    }

    #[cfg(unix)]
    pub fn observe_git_overview(
        &self,
    ) -> Result<
        octarium_ui_git::ipc::overview::Overview,
        octarium_ui_core::ipc::request::RequestError,
    > {
        self.client()
            .observe_git_overview(&self.backend().identity(), self.key().clone())
    }
}

pub struct SessionDetail(octarium_ui_sessions::controller::transport::detail::SessionDetail);

impl SessionDetail {
    pub fn id(&self) -> &octarium_api::observe::StreamId {
        self.0.id()
    }

    pub fn status(&self) -> octarium_api::observe::Status {
        self.0.status()
    }

    pub fn viewport_source(&self) -> Option<octarium_api::snapshots::ViewportSource> {
        self.0.viewport_source()
    }

    pub fn received_revision(&self) -> u64 {
        self.0.received_revision()
    }

    pub fn poll(
        &mut self,
    ) -> Result<Option<&octarium_api::snapshots::SessionSnapshot>, crate::RemoteError> {
        self.0.poll().map_err(crate::RemoteError::from)
    }
}

pub struct SurfaceObserver(crate::ipc::surface::SurfaceStream);

impl SurfaceObserver {
    #[allow(clippy::result_unit_err)]
    pub fn poll(&mut self) -> Result<Option<octarium_wire::surface::WireSurfaceSnapshot>, ()> {
        self.0.poll()
    }
}

impl crate::RemoteClient {
    pub fn observe_surface(
        self: &Arc<Self>,
        service: &ServiceId,
        form_factor: octarium_domain::workspace::ClientFormFactor,
    ) -> Result<SurfaceObserver, octarium_ui_core::ipc::request::RequestError> {
        self.register_surface(service, form_factor)
            .map(SurfaceObserver)
    }

    pub fn mutate_surface(
        &self,
        mutation: octarium_wire::surface::WireSurfaceMutation,
    ) -> Result<
        octarium_wire::surface::WireSurfaceMutateReply,
        octarium_ui_core::ipc::request::RequestError,
    > {
        crate::async_runtime::block_on(crate::ipc::surface::mutate_surface(
            self.requests(),
            mutation,
        ))
    }

    pub fn pty_lane(&self) -> octarium_ui_terminal::daemon::PtyLane {
        self.shared_resource(|requests, connector| {
            octarium_ui_terminal::daemon::PtyLane::new(requests.clone(), connector)
        })
    }

    pub fn observe_session_detail(
        self: &Arc<Self>,
        service: &ServiceId,
        key: octarium_api::SessionKey,
        timeline_limit: std::num::NonZeroU64,
    ) -> Result<SessionDetail, crate::RemoteError> {
        octarium_ui_sessions::controller::transport::detail::SessionDetail::open(
            self.requests().clone(),
            service,
            key,
            timeline_limit,
            None,
        )
        .map(SessionDetail)
        .map_err(crate::RemoteError::from)
    }

    #[cfg(unix)]
    pub fn observe_git_overview(
        &self,
        service: &ServiceId,
        workspace: WorkspaceKey,
    ) -> Result<
        octarium_ui_git::ipc::overview::Overview,
        octarium_ui_core::ipc::request::RequestError,
    > {
        octarium_ui_git::ipc::overview::Overview::open(
            self.requests().clone(),
            self.control_lane(),
            service,
            workspace,
        )
    }
}
