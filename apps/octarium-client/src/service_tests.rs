//! Headless surface for the service-level suites in the workspace `tests/` package.
//!
//! Only the `service-tests` feature compiles this module. Every item here is a
//! deliberate seam for a case that drives a real daemon; types that would leak
//! private runtime state behind it are wrapped instead of widened.
#![doc(hidden)]
#![allow(clippy::needless_pass_by_value)]
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool, mpsc::Receiver},
};

use octarium_api::{ServiceId, WorkspaceKey, snapshots::RegistrySnapshot};

use crate::ClientControl;

pub use crate::composition::adapters::SessionDetail;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use crate::ipc::fixtures::scripted_registry_daemon;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use crate::management::{LocalLaunch, LocalProfile, ensure_private_directory};
pub use crate::persistence::preferences::{
    ClientDraftPersistenceHost, LocalFileTreePreferences, load_local_preferences,
    open_profile_preferences, open_remote_preferences,
};
pub use crate::runtime::{ClientInstaller, Feature, FeatureOwner};

/// Run the mounted-sidebar row binding against a published runtime snapshot.
pub fn assert_background_activity_row(
    snapshot: octarium_ui_workspace::snapshot::Snapshot,
    key: &WorkspaceKey,
) {
    crate::nsh::assert_background_activity_row(snapshot, key);
}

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
pub fn is_dead_link(health: Option<crate::LinkHealthSnapshot>) -> bool {
    crate::daemon::is_dead_link(health)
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
        hints: Vec<octarium_api::SessionKey>,
    ) -> Result<u64, String> {
        self.0.select_with_hints(key, hints)
    }

    /// Reconnect the retained workspace.
    pub fn reconnect(&self) -> Result<u64, String> {
        self.0.reconnect()
    }

    /// Take the latest published snapshot.
    pub fn take(&self) -> Option<crate::runtime::Snapshot> {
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

    /// Apply a profile edit and return the resulting catalog.
    pub fn edit_daemon_profiles(
        &self,
        revision: u64,
        change: ProfileChange,
    ) -> Result<Receiver<Result<crate::daemon::ProfileCatalog, String>>, String> {
        self.0.edit_daemon_profiles(revision, change.into_runtime())
    }
}
