//! Public runtime connection handle and feature-owner attachment contract.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64},
    mpsc::SyncSender,
};

use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_ui_workspace::{WorkspaceOwner, snapshot::Latest};

use super::{PaneIntent, WorkspaceHandle, workspace};
use crate::ipc::backend::RemoteWorkspace;

pub(in crate::runtime) enum Action {
    Connect(u64),
    Select(
        u64,
        WorkspaceKey,
        Option<ProvisionedWorkspace>,
        Vec<SessionKey>,
    ),
}

pub(in crate::runtime) struct ProvisionedWorkspace {
    pub(in crate::runtime) daemon: ServiceId,
    pub(in crate::runtime) project: octarium_domain::workspace::ProjectId,
}

/// Only nonblocking channels/atomics cross the UI boundary. Drop never joins.
pub(crate) struct Connection {
    pub(in crate::runtime) prewarm_window_ready: Arc<AtomicBool>,
    pub(in crate::runtime) presentation:
        Arc<std::sync::OnceLock<octarium_ui_core::store::ClientStore>>,
    pub(in crate::runtime) worker_notify: Arc<tokio::sync::Notify>,
    pub(in crate::runtime) actions: Arc<Mutex<Option<Action>>>,
    pub(in crate::runtime) latest: Arc<Mutex<Latest>>,
    pub(in crate::runtime) request: Arc<AtomicU64>,
    pub(in crate::runtime) stop: Arc<AtomicBool>,
    /// Projection input for locale; features are notified on change.
    pub(in crate::runtime) locale: Arc<Mutex<SupportedLocale>>,
    pub(in crate::runtime) panes: SyncSender<PaneIntent>,
    pub(in crate::runtime) features: Arc<FeatureOwner>,
    #[cfg(test)]
    pub(in crate::runtime) registry_refreshes: workspace::host::Refreshes,
    /// Project roots the user chose to register; never a selection.
    pub(in crate::runtime) projects: SyncSender<workspace::AddProject>,
    /// Active workspace lanes, keyed by backend + workspace so cross-daemon
    /// image and file readers resolve the owning daemon directly.
    pub(crate) workspace_lanes: Arc<WorkspaceOwner<RemoteWorkspace>>,
    /// Non-blocking FIFO sender for `surface.mutate.v1` calls per backend.
    pub(crate) surface_mutations: Arc<crate::ipc::surface::SurfaceMutationSender>,
}

/// The feature handles one connection owns, named explicitly.
///
/// A handle is reached through a typed field, never a `&dyn Any` table. Each
/// feature crate names the handle it exposes; the client decides where it lives.
#[derive(Default)]
pub struct FeatureOwner {
    pub git: Option<octarium_ui_git::plugin::GitHandle>,
    pub files: Option<octarium_ui_files::runtime::FilesHandle<RemoteWorkspace>>,
    pub sessions: Option<octarium_ui_sessions::runtime::SessionsHandle>,
    pub terminal: Option<octarium_ui_terminal::binding::TerminalHandle<RemoteWorkspace>>,
    pub workspace: Option<WorkspaceHandle>,
}

/// A handle a connection exposes without a type-erased table.
///
/// The handle type itself says where the connection keeps it, so lookup is
/// static and no caller can ask for a type the owner does not know.
pub trait Feature: 'static {
    fn from_owner(owner: &FeatureOwner) -> Option<&Self>;
}

impl Feature for octarium_ui_git::plugin::GitHandle {
    fn from_owner(owner: &FeatureOwner) -> Option<&Self> {
        owner.git.as_ref()
    }
}

impl Feature for octarium_ui_files::runtime::FilesHandle<RemoteWorkspace> {
    fn from_owner(owner: &FeatureOwner) -> Option<&Self> {
        owner.files.as_ref()
    }
}

impl Feature for octarium_ui_sessions::runtime::SessionsHandle {
    fn from_owner(owner: &FeatureOwner) -> Option<&Self> {
        owner.sessions.as_ref()
    }
}

impl Feature for octarium_ui_terminal::binding::TerminalHandle<RemoteWorkspace> {
    fn from_owner(owner: &FeatureOwner) -> Option<&Self> {
        owner.terminal.as_ref()
    }
}

impl Feature for WorkspaceHandle {
    fn from_owner(owner: &FeatureOwner) -> Option<&Self> {
        owner.workspace.as_ref()
    }
}

/// The installer runs synchronously before the runtime thread starts.
///
/// It builds each feature's worker and handle together, so the two halves share
/// one mailbox, and it records the handle in the named owner.
pub type ClientInstaller = Box<
    dyn FnOnce(
        &octarium_ui_core::runtime::worker::RuntimeEnv,
        &mut FeatureOwner,
        &mut octarium_ui_workspace::workers::WorkspaceWorkers,
    ) -> std::io::Result<()>,
>;

impl Connection {
    pub(crate) fn feature<H: Feature>(&self) -> Option<&H> {
        H::from_owner(&self.features)
    }

    pub(crate) fn install_presentation_store(&self, store: octarium_ui_core::store::ClientStore) {
        let _ = self.presentation.set(store);
    }

    pub(crate) fn send_surface_mutation(
        &self,
        backend: &octarium_api::BackendId,
        mutation: octarium_wire::surface::WireSurfaceMutation,
    ) -> bool {
        self.surface_mutations.send(backend, mutation)
    }
}
