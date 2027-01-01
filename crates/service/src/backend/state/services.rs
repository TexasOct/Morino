use std::sync::Arc;

use morino_agent_protocol::{AgentRuntimeHost, ModelCatalogReader};
use morino_api::identity::WorkspaceKey;
use morino_domain::session::catalog::SessionCatalog;
use morino_sessions::service::RuntimeService;

use crate::{
    backend::session::{SessionNamingService, SessionTitleObserver, reading::ReadingState},
    files::FileServiceAdapter,
    workspaces::WorkspaceRegistryAdapter,
};

/// Composed durable services and workspace scope. The runtime execution
/// service, contained files and registry are adopted unchanged from
/// composition; only their projections are mutated here.
pub(in crate::backend) struct ServicesState<A: AgentRuntimeHost + 'static> {
    pub(in crate::backend) workspace: WorkspaceKey,
    pub(in crate::backend) runtime: RuntimeService<A>,
    pub(in crate::backend) files: FileServiceAdapter,
    pub(in crate::backend) registry: WorkspaceRegistryAdapter,
    pub(in crate::backend) published_registry_revision: Option<u64>,
    pub(in crate::backend) catalog: SessionCatalog,
    pub(in crate::backend) offline_reader: ModelCatalogReader,
    pub(in crate::backend) naming_service: Option<Arc<dyn SessionNamingService>>,
    pub(in crate::backend) session_title_observer: Option<SessionTitleObserver>,
    pub(in crate::backend) notification_sink: Option<Arc<dyn morino_api::notifications::NotificationSink>>,
    pub(in crate::backend) reading: ReadingState,
}

impl<A: AgentRuntimeHost + 'static> ServicesState<A> {
    pub(in crate::backend) fn runtime(&self) -> &RuntimeService<A> {
        &self.runtime
    }

    pub(in crate::backend) fn workspace(&self) -> &WorkspaceKey {
        &self.workspace
    }
}
