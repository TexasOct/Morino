use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_api::identity::WorkspaceKey;
use octarium_domain::session::catalog::SessionCatalog;

use crate::backend::session::reading::ReadingState;
use crate::files::FileServiceAdapter;
use crate::sessions::service::RuntimeService;
use crate::workspaces::WorkspaceRegistryAdapter;

/// Composed durable services and workspace scope. The runtime execution
/// service, contained files and registry are adopted unchanged from
/// composition; only their projections are mutated here.
pub(in crate::backend) struct ServicesState<A: RuntimeAdapter + 'static> {
    pub(in crate::backend) workspace: WorkspaceKey,
    pub(in crate::backend) runtime: RuntimeService<A>,
    pub(in crate::backend) files: FileServiceAdapter,
    pub(in crate::backend) registry: WorkspaceRegistryAdapter,
    pub(in crate::backend) published_registry_revision: Option<u64>,
    pub(in crate::backend) catalog: SessionCatalog,
    pub(in crate::backend) offline_reader: octarium_agent_protocol::ModelCatalogReader,
    pub(in crate::backend) reading: ReadingState,
}

impl<A: RuntimeAdapter + 'static> ServicesState<A> {
    pub(in crate::backend) fn runtime(&self) -> &RuntimeService<A> {
        &self.runtime
    }

    pub(in crate::backend) fn workspace(&self) -> &WorkspaceKey {
        &self.workspace
    }
}
