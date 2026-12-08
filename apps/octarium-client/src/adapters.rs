//! Composition adapters binding neutral IPC workspace leases to UI feature traits.

use std::sync::Arc;

use octarium_api::{BackendHandle, ServiceId, WorkspaceKey};
use octarium_ui_sessions::controller::details::DetailWorkspace;

#[cfg(all(any(test, feature = "service-tests"), unix))]
use crate::ipc::RemoteSubscription;
use crate::ipc::RemoteWorkspace;
#[cfg(any(test, feature = "service-tests"))]
use crate::ipc::{RemoteClient, RemoteError};

impl octarium_ui_terminal::binding::BindingOwner for RemoteWorkspace {
    fn observation_service(&self) -> ServiceId {
        self.backend().identity()
    }

    fn is_live(&self) -> bool {
        self.invalidation().is_none()
    }

    fn pty_opener(&self) -> octarium_ui_terminal::daemon::PtyOpener {
        RemoteWorkspace::pty_opener(self)
    }
}

impl octarium_ui_files::runtime::FilesWorkspaceOwner for RemoteWorkspace {
    fn key(&self) -> &WorkspaceKey {
        RemoteWorkspace::key(self)
    }

    fn workspace_root(&self) -> &std::path::Path {
        RemoteWorkspace::workspace_root(self)
    }

    fn daemon_service_id(&self) -> Result<ServiceId, String> {
        RemoteWorkspace::daemon_service_id(self).map_err(|error| error.to_string())
    }

    fn requests(&self) -> &Arc<octarium_ui_ipc::request::Requests> {
        RemoteWorkspace::requests(self)
    }

    fn supports_directory_patches(&self) -> bool {
        RemoteWorkspace::supports_directory_patches(self)
    }

    fn register_file_creation(&self) -> octarium_ui_files::create::FileCreateTarget {
        RemoteWorkspace::register_file_creation(self)
    }

    fn cached_session_keys(&self) -> Vec<octarium_api::SessionKey> {
        RemoteWorkspace::cached_session_keys(self)
    }
}

impl octarium_ui_sessions::runtime::SessionsWorkspaceOwner for RemoteWorkspace {
    fn key(&self) -> &WorkspaceKey {
        RemoteWorkspace::key(self)
    }

    fn backend(&self) -> BackendHandle {
        RemoteWorkspace::backend(self)
    }

    fn detail_workspace(&self) -> DetailWorkspace<'_> {
        RemoteWorkspace::session_detail_workspace(self)
    }

    fn is_invalidated(&self) -> bool {
        RemoteWorkspace::invalidation(self).is_some()
    }
}

impl RemoteWorkspace {
    pub fn session_detail_workspace(&self) -> DetailWorkspace<'_> {
        DetailWorkspace {
            requests: self.requests(),
            key: self.key(),
            service: self.service_id(),
            retired: self.retired(),
        }
    }

    pub fn supports_directory_patches(&self) -> bool {
        octarium_ui_files::browser::supports_directory_patches(&self.bootstrap())
    }

    pub(crate) fn register_file_creation(&self) -> octarium_ui_files::create::FileCreateTarget {
        octarium_ui_files::create::FileCreateTarget::new(
            self.requests().clone(),
            self.key().clone(),
            &self.bootstrap(),
        )
    }

    pub fn pty_opener(&self) -> octarium_ui_terminal::daemon::PtyOpener {
        let pty_lane = self.client().shared_resource(|requests, connector| {
            octarium_ui_terminal::daemon::PtyLane::new(requests.clone(), connector)
        });
        octarium_ui_terminal::daemon::PtyOpener::new(
            pty_lane,
            self.key().clone(),
            self.backend().identity(),
            self.output_scope().clone(),
        )
    }

    #[cfg(any(test, feature = "service-tests"))]
    pub fn git(&self) -> octarium_ui_git::ipc::RemoteGit {
        octarium_ui_git::ipc::RemoteGit::new(self.requests().clone(), self.key().clone(), |error| {
            crate::ipc::backend::remote_failed(error.into())
        })
    }

    #[cfg(any(test, feature = "service-tests"))]
    pub fn verify_viewport_source(
        &self,
        key: &octarium_api::SessionKey,
        source: &octarium_api::snapshots::ViewportSource,
    ) -> Result<bool, RemoteError> {
        let Some(receipt) = self
            .session_detail_workspace()
            .start_viewport_verification(key, source)?
        else {
            return Ok(false);
        };
        receipt.wait(self.requests()).map_err(RemoteError::from)
    }

    #[cfg(any(test, feature = "service-tests"))]
    pub fn observe_session_detail(
        &self,
        key: octarium_api::SessionKey,
        timeline_limit: std::num::NonZeroU64,
    ) -> Result<SessionDetail, RemoteError> {
        if &key.workspace != self.key() {
            return Err(RemoteError::Operation(octarium_api::BackendError::new(
                octarium_api::ErrorCode::Denied,
                "session does not belong to this workspace",
            )));
        }
        self.client()
            .observe_session_detail(&self.backend().identity(), key, timeline_limit)
    }

    #[cfg(all(any(test, feature = "service-tests"), unix))]
    pub async fn subscribe_files(&self) -> Result<RemoteSubscription, RemoteError> {
        let (id, stream) = self.client().subscribe_local();
        octarium_ui_files::browser::open_directory_stream(self.requests(), id, self.key()).await?;
        Ok(stream)
    }

    #[cfg(all(any(test, feature = "service-tests"), unix))]
    pub fn observe_git_overview(
        &self,
    ) -> Result<octarium_ui_git::ipc::overview::Overview, octarium_ui_ipc::request::RequestError>
    {
        self.client()
            .observe_git_overview(&self.backend().identity(), self.key().clone())
    }
}

#[cfg(any(test, feature = "service-tests"))]
pub struct SessionDetail(octarium_ui_sessions::controller::transport::detail::SessionDetail);

#[cfg(any(test, feature = "service-tests"))]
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
    ) -> Result<Option<&octarium_api::snapshots::SessionSnapshot>, RemoteError> {
        self.0.poll().map_err(RemoteError::from)
    }
}

#[cfg(any(test, feature = "service-tests"))]
impl RemoteClient {
    pub fn pty_lane(&self) -> octarium_ui_terminal::daemon::PtyLane {
        self.shared_resource(|requests, connector| {
            octarium_ui_terminal::daemon::PtyLane::new(requests.clone(), connector)
        })
    }
}

#[cfg(any(test, feature = "service-tests"))]
impl RemoteClient {
    pub fn observe_session_detail(
        self: &Arc<Self>,
        service: &ServiceId,
        key: octarium_api::SessionKey,
        timeline_limit: std::num::NonZeroU64,
    ) -> Result<SessionDetail, RemoteError> {
        octarium_ui_sessions::controller::transport::detail::SessionDetail::open(
            self.requests().clone(),
            service,
            key,
            timeline_limit,
            None,
        )
        .map(SessionDetail)
        .map_err(RemoteError::from)
    }
}

#[cfg(all(any(test, feature = "service-tests"), unix))]
impl RemoteClient {
    pub fn observe_git_overview(
        &self,
        service: &ServiceId,
        workspace: WorkspaceKey,
    ) -> Result<octarium_ui_git::ipc::overview::Overview, octarium_ui_ipc::request::RequestError>
    {
        octarium_ui_git::ipc::overview::Overview::open(
            self.requests().clone(),
            self.control_lane(),
            service,
            workspace,
        )
    }
}
