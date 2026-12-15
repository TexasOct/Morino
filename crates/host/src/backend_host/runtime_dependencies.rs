//! Captured runtime boundaries for each genuinely composed Host service.

use std::{path::Path, sync::Arc, time::Duration};

use octarium_agent_protocol::{ModelCatalogReader as OfflineReader, RecordedSelection};
use octarium_api::{BackendError, ErrorCode};

use super::execution::{ExecutionReservations as ScopedExecutionReservations, ReservedRuntime};
use crate::domain::SessionId;
use crate::execution_reservations::ExecutionClaim;
use crate::execution_reservations::ExecutionReservations;
use crate::execution_reservations::ReservationOwner;
use crate::runtime::EventReadyWake;
use crate::runtime::RuntimeCommandError;
use crate::runtime::RuntimeEvent;
use crate::runtime::RuntimeStatus;
use crate::runtime::RuntimeStopOutcome;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

/// Lazy runtime construction policy retained across Host lifetimes.
#[derive(Clone)]
pub struct RuntimeDependencies {
    logger: Option<octarium_logging::Logger>,
    profile: Option<Arc<dyn octarium_agent_protocol::AgentProfile>>,
    agents: Option<crate::agents::AgentDirectory>,
    runtime_factory: Arc<dyn Fn() -> Box<dyn RuntimeAdapter> + Send + Sync>,
    catalog: Arc<dyn octarium_agent_protocol::AgentCatalog>,
    execution_reservations: ExecutionReservations,
    reservations: Option<ScopedExecutionReservations>,
    opening_executor: Option<crate::sessions::WorkerSpawner>,
    discovery_executor: Option<crate::sessions::WorkerSpawner>,
    history_preview_policy: crate::sessions::service::HistoryPreviewPolicy,
}

impl RuntimeDependencies {
    /// Desktop supplies all implementations; Backend owns lookup and dispatch.
    pub fn from_registry(
        registry: octarium_agent_protocol::AgentRegistry,
        legacy: octarium_agent_protocol::AgentKey,
    ) -> Result<Self, octarium_agent_protocol::RegistryError> {
        let directory = crate::agents::AgentDirectory::new(registry, legacy)?;
        let factory = directory.clone();
        let mut dependencies =
            Self::from_catalog(move || factory.host(), directory.composite_catalog());
        dependencies.agents = Some(directory);
        Ok(dependencies)
    }
    pub fn agent_directory(&self) -> Option<crate::agents::AgentDirectory> {
        self.agents.clone()
    }
    pub(super) fn scope_agents(
        mut self,
        registry: crate::workspaces::WorkspaceRegistryAdapter,
        workspace: octarium_api::WorkspaceKey,
        storage_override: Option<std::path::PathBuf>,
    ) -> Self {
        if let Some(directory) = &self.agents {
            let directory = directory
                .scoped(registry, workspace)
                .with_storage_override(storage_override);
            let factory = directory.clone();
            self.runtime_factory = Arc::new(move || factory.host());
            self = self.with_catalog(directory.composite_catalog());
            self.agents = Some(directory);
        }
        self
    }
    /// Capture the three matching parts of one registered implementation.
    pub fn from_registration(
        registration: octarium_agent_protocol::AgentRegistration,
    ) -> Result<Self, octarium_agent_protocol::RegistryError> {
        let catalog = registration.catalog.ok_or_else(|| {
            octarium_agent_protocol::RegistryError::NoCatalog(registration.profile.identity().key)
        })?;
        let factory = registration.factory;
        Ok(Self::from_catalog(move || factory.host(), catalog).with_profile(registration.profile))
    }

    pub fn with_profile(mut self, profile: Arc<dyn octarium_agent_protocol::AgentProfile>) -> Self {
        self.profile = Some(profile);
        self
    }
    pub fn profile(&self) -> Option<Arc<dyn octarium_agent_protocol::AgentProfile>> {
        self.profile.clone()
    }

    /// Canonical composition: one catalog owns saved sources, storage and models.
    pub fn from_catalog<F>(
        runtime_factory: F,
        catalog: Arc<dyn octarium_agent_protocol::AgentCatalog>,
    ) -> Self
    where
        F: Fn() -> Box<dyn RuntimeAdapter> + Send + Sync + 'static,
    {
        Self {
            logger: None,
            profile: None,
            agents: None,
            runtime_factory: Arc::new(runtime_factory),
            catalog: catalog.clone(),
            execution_reservations: ExecutionReservations::with_catalog(catalog),
            reservations: None,
            opening_executor: None,
            discovery_executor: None,
            history_preview_policy: Default::default(),
        }
    }

    pub fn with_catalog(mut self, catalog: Arc<dyn octarium_agent_protocol::AgentCatalog>) -> Self {
        self.execution_reservations = self.execution_reservations.with_policy(catalog.clone());
        self.reservations = self
            .reservations
            .map(|reservations| reservations.with_policy(catalog.clone()));
        self.catalog = catalog;
        self
    }
    pub fn catalog(&self) -> Arc<dyn octarium_agent_protocol::AgentCatalog> {
        self.catalog.clone()
    }
    pub fn storage_root(
        &self,
        workspace: &Path,
    ) -> Result<std::path::PathBuf, octarium_agent_protocol::AgentCatalogError> {
        self.catalog.storage_root(workspace)
    }

    pub fn with_logger(mut self, logger: octarium_logging::Logger) -> Self {
        self.logger = Some(logger);
        self
    }
    pub fn logger(&self) -> Option<&octarium_logging::Logger> {
        self.logger.as_ref()
    }
    fn make_runtime(&self) -> Box<dyn RuntimeAdapter> {
        let mut runtime = (self.runtime_factory)();
        runtime.set_logger(self.logger.clone());
        runtime
    }

    /// Shared admission authority captured by clones and resident composition.
    /// RuntimeService's historical start/send paths do not yet use this seam.
    pub fn execution_reservations(&self) -> ExecutionReservations {
        self.execution_reservations.clone()
    }

    /// Lazy policy shared by normal initial, candidate and recovery hosts.
    pub fn with_history_preview_policy(
        mut self,
        policy: crate::sessions::service::HistoryPreviewPolicy,
    ) -> Self {
        self.history_preview_policy = policy;
        self
    }

    pub(super) fn history_preview_policy(&self) -> crate::sessions::service::HistoryPreviewPolicy {
        self.history_preview_policy.clone()
    }

    /// Selects opening job execution for subsequently composed hosts.
    pub fn with_opening_executor(mut self, executor: crate::sessions::WorkerSpawner) -> Self {
        self.opening_executor = Some(executor);
        self
    }

    pub(super) fn opening_executor(&self) -> Option<crate::sessions::WorkerSpawner> {
        self.opening_executor.clone()
    }

    /// Selects discovery execution independently from history and catalog work.
    pub fn with_discovery_executor(mut self, executor: crate::sessions::WorkerSpawner) -> Self {
        self.discovery_executor = Some(executor);
        self
    }

    pub(super) fn discovery_executor(&self) -> Option<crate::sessions::WorkerSpawner> {
        self.discovery_executor.clone()
    }

    /// Execute one reserved startup after preflight and ownership revalidation.
    /// The caller must retain both the claim and returned adapter through cleanup.
    /// Errors retain the claim but do not return adapter/cleanup ownership. The
    /// production lifetime integration must handle that ownership before activation.
    pub fn start_reserved(
        &self,
        claim: &ExecutionClaim,
        owner: &ReservationOwner,
        selection: &RecordedSelection,
    ) -> Result<(Box<dyn RuntimeAdapter>, u64), BackendError> {
        let mut started = None;
        let generation =
            self.execution_reservations
                .with_start(claim, owner, |project, root, file| {
                    std::fs::create_dir_all(root).map_err(|error| {
                        BackendError::new(ErrorCode::WriteFailed, error.to_string())
                    })?;
                    let actual_root = root.canonicalize().map_err(|error| {
                        BackendError::new(ErrorCode::ReadFailed, error.to_string())
                    })?;
                    if actual_root != root {
                        return Err(BackendError::new(
                            ErrorCode::ChangedDuringOperation,
                            "session root changed after creation",
                        ));
                    }
                    let mut runtime = self.make_runtime();
                    let generation = runtime
                        .start(octarium_agent_protocol::AgentLaunchRequest {
                            fresh_membership_epoch: None,
                            session: owner.session().clone(),
                            workspace: project.to_path_buf(),
                            storage_root: Some(root.to_path_buf()),
                            resume: file.map(octarium_agent_protocol::NativeSessionRef::file),
                            selection: selection.clone(),
                        })
                        .map_err(|error| {
                            BackendError::new(ErrorCode::WorkerFailed, error.to_string())
                        })?;
                    started = Some(runtime);
                    Ok(generation.generation)
                })?;
        Ok((
            started.expect("successful reserved startup returned its adapter"),
            generation,
        ))
    }

    /// Start on the caller's retained adapter without constructing a replacement.
    /// Error, zero generation and callback unwind leave that adapter accessible
    /// for original cleanup. A Running status after error is not startup success.
    /// Factory panic before ownership publication remains a compatibility-helper
    /// limit; this borrowed seam never invokes the factory.
    pub fn start_reserved_on<A: RuntimeAdapter + ?Sized>(
        &self,
        claim: &ExecutionClaim,
        owner: &ReservationOwner,
        runtime: &mut A,
        selection: &RecordedSelection,
    ) -> Result<u64, BackendError> {
        self.execution_reservations
            .with_start(claim, owner, |project, root, file| {
                std::fs::create_dir_all(root).map_err(|error| {
                    BackendError::new(ErrorCode::WriteFailed, error.to_string())
                })?;
                let actual_root = root
                    .canonicalize()
                    .map_err(|error| BackendError::new(ErrorCode::ReadFailed, error.to_string()))?;
                if actual_root != root {
                    return Err(BackendError::new(
                        ErrorCode::ChangedDuringOperation,
                        "session root changed after creation",
                    ));
                }
                runtime
                    .start(octarium_agent_protocol::AgentLaunchRequest {
                        fresh_membership_epoch: None,
                        session: owner.session().clone(),
                        workspace: project.to_path_buf(),
                        storage_root: Some(root.to_path_buf()),
                        resume: file.map(|file| {
                            octarium_agent_protocol::NativeSessionRef::file(file.to_path_buf())
                        }),
                        selection: selection.clone(),
                    })
                    .map(|started| started.generation)
                    .map_err(|error| BackendError::new(ErrorCode::WorkerFailed, error.to_string()))
            })
    }

    pub(super) fn runtime(&self) -> BoxedRuntimeAdapter {
        BoxedRuntimeAdapter(self.make_runtime())
    }

    pub(super) fn with_reservations(mut self, reservations: ScopedExecutionReservations) -> Self {
        self.reservations = Some(reservations);
        self
    }

    pub(super) fn scoped_runtime(&self, service: octarium_api::ServiceId) -> BoxedRuntimeAdapter {
        match &self.reservations {
            Some(reservations) => BoxedRuntimeAdapter(Box::new(ReservedRuntime::new(
                self.make_runtime(),
                reservations.clone(),
                service,
            ))),
            None => self.runtime(),
        }
    }

    pub(super) fn offline_reader(&self) -> OfflineReader {
        let catalog = self.catalog();
        Arc::new(move |workspace| {
            catalog
                .model_catalog(workspace)
                .map_err(|error| error.to_string())
        })
    }
}

pub(super) struct BoxedRuntimeAdapter(Box<dyn RuntimeAdapter>);

#[cfg(test)]
mod tests;

impl RuntimeAdapter for BoxedRuntimeAdapter {
    fn has_pending_cleanup(&self) -> bool {
        self.0.has_pending_cleanup()
    }
    fn has_pending_exit(&self, session_id: &SessionId, generation: u64) -> bool {
        self.0.has_pending_exit(session_id, generation)
    }
    fn set_permission_consumer(
        &mut self,
        consumer: octarium_domain::session::permission::PermissionConsumer,
    ) {
        self.0.set_permission_consumer(consumer);
    }
    fn set_logger(&mut self, logger: Option<octarium_logging::Logger>) {
        self.0.set_logger(logger);
    }
    fn bind_session_identity(&mut self, id: &SessionId, context: octarium_logging::LogContext) {
        self.0.bind_session_identity(id, context);
    }
    fn subagents(&mut self) -> Option<&mut dyn octarium_agent_protocol::SubagentObserver> {
        self.0.subagents()
    }
    fn queue_custody(&mut self) -> Option<&mut dyn octarium_agent_protocol::QueueCustody> {
        self.0.queue_custody()
    }
    fn bounded_poll(&mut self) -> Option<&mut dyn octarium_agent_protocol::BoundedPoll> {
        self.0.bounded_poll()
    }
    fn accounted_poll(&mut self) -> Option<&mut dyn octarium_agent_protocol::AccountedPoll> {
        self.0.accounted_poll()
    }

    fn set_event_ready_wake(&mut self, wake: Option<EventReadyWake>) {
        self.0.set_event_ready_wake(wake);
    }

    fn status(&self, session_id: &SessionId) -> RuntimeStatus {
        self.0.status(session_id)
    }

    fn start(
        &mut self,
        request: octarium_agent_protocol::AgentLaunchRequest,
    ) -> Result<octarium_agent_protocol::AgentStartResult, octarium_agent_protocol::AgentStartError>
    {
        self.0.start(request)
    }

    fn prepare_start(
        &self,
        request: &octarium_agent_protocol::AgentLaunchRequest,
        preparation: octarium_agent_protocol::StartPreparation,
    ) -> Option<Result<Box<dyn std::any::Any + Send>, octarium_agent_protocol::AgentStartError>>
    {
        self.0.prepare_start(request, preparation)
    }

    fn install_start(
        &mut self,
        request: octarium_agent_protocol::AgentLaunchRequest,
        prepared: octarium_agent_protocol::PreparedStart,
    ) -> Result<octarium_agent_protocol::AgentStartResult, octarium_agent_protocol::AgentStartError>
    {
        self.0.install_start(request, prepared)
    }

    fn send(
        &mut self,
        session_id: &SessionId,
        command: octarium_agent_protocol::SessionIntent,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        self.0.send(session_id, command)
    }

    fn extension_response_typed(
        &mut self,
        session_id: &SessionId,
        response: octarium_agent_protocol::ExtensionReply,
    ) -> Result<(), RuntimeCommandError> {
        self.0.extension_response_typed(session_id, response)
    }

    fn stop(&mut self, session_id: &SessionId, timeout: Duration) -> RuntimeStopOutcome {
        self.0.stop(session_id, timeout)
    }

    fn take_history_response(
        &mut self,
        session: &SessionId,
        generation: u64,
        request: &str,
    ) -> Option<RuntimeEvent> {
        self.0.take_history_response(session, generation, request)
    }

    fn poll(&mut self) -> Vec<RuntimeEvent> {
        self.0.poll()
    }
}
