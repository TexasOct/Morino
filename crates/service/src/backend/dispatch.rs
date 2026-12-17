use std::sync::PoisonError;

use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_api::{
    BackendError, Command, CommandResult, ErrorCode, Query, QueryResult,
    identity::RequestId,
    requests::{AdmittedRequest, RetainedOutcome},
};

use super::{LocalBackendWorker, OwnedQuery, queue};
use crate::backend::queue::completion::CommandCompletion;

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(super) fn execute_command(&mut self, admitted: AdmittedRequest<Command, CommandResult>) {
        let AdmittedRequest {
            payload,
            completion,
        } = admitted;
        let completion = self
            .inner
            .command_completions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(completion.id())
            .cloned()
            .unwrap_or_else(|| {
                CommandCompletion::new(completion, &self.inner.command_started, false)
            });
        let id = completion.id().clone();
        // A stale rename cannot advance admission-side lifecycle work or start
        // a replacement owner. This public capture is checked only here.
        if let Err(error) = self.validate_rename_capture(&payload) {
            self.refuse_preparation(&completion, error);
            return;
        }
        self.collect_prompt_delivery();
        self.advance_queue_controls(std::time::Instant::now());
        if let Err(error) = self.validate_close_owner(&payload, &completion) {
            self.refuse_preparation(&completion, error);
            return;
        }
        if self.admit_preparation(&payload, completion.clone(), std::time::Instant::now()) {
            return;
        }
        // Pre-execution cancellation is settled here; an already-cancelled
        // request never reaches the service.
        match completion.begin_execution() {
            Ok(true) => {}
            Ok(false) => {
                self.log_command_result(
                    &id,
                    &Err(BackendError::new(ErrorCode::Cancelled, "")),
                    "command",
                    false,
                    false,
                );
                self.state.retain(id, RetainedOutcome::Expired);
                return;
            }
            Err(error) => {
                self.state.retain(id, RetainedOutcome::Command(Err(error)));
                return;
            }
        }
        let extension_scope = match &payload {
            Command::RespondToExtension { lease, .. } => self.validate_lease(lease),
            Command::RenameWorkspace { workspace, .. } => self.validate_workspace(workspace),
            _ => Ok(()),
        };
        let _classified_operation =
            crate::backend::lifecycle::admission::SessionOperationKind::for_command(&payload);
        if let Err(error) = extension_scope.and_then(|()| self.queue_mutation_guard(&payload)) {
            completion.mark_no_effect();
            let result = Err(error.clone());
            let won = matches!(completion.complete(result.clone()), Ok(true));
            self.log_command_result(&id, &result, "command", false, won);
            self.state.retain(id, RetainedOutcome::Command(Err(error)));
            return;
        }
        if self.admit_queue_command(&payload, completion.clone()) {
            return;
        }
        if self.defer_opening_command(&payload, completion.clone()) {
            return;
        }
        if self.admit_release_command(&payload, completion.clone()) {
            return;
        }
        if let Command::InspectSubagentObservation { lease, request } = payload {
            self.admit_inspection(
                lease,
                octarium_domain::session::subagents::SubagentInspectionRequest::Observation(
                    request,
                ),
                completion,
            );
            return;
        }
        if let Command::SteerSubagentObservation { lease, request } = payload {
            self.admit_child_steering(lease, request, completion);
            return;
        }
        if let Command::RefreshSubagentObservation { lease } = payload {
            self.admit_observation_refresh(lease, completion);
            return;
        }
        if let Command::CompactSession {
            lease,
            custom_instructions,
        } = payload
        {
            self.admit_compact(lease, custom_instructions, completion);
            return;
        }
        if let Command::DecidePermission {
            lease,
            request,
            decision,
        } = payload
        {
            self.admit_permission_decision(lease, request, decision, completion);
            return;
        }
        if let Command::EnsureSessionRuntime { session } = payload {
            self.admit_runtime_intent(session, completion);
            return;
        }
        if let Command::DiscoverSessionCommands { session } = payload {
            self.admit_command_discovery_intent(session, completion);
            return;
        }
        if let Command::RenameSession {
            session,
            name,
            expected_service,
            expected_opening_incarnation,
        } = payload
        {
            self.admit_rename(
                session,
                name,
                expected_service,
                expected_opening_incarnation,
                completion,
            );
            return;
        }
        if let Command::Prompt {
            session,
            text,
            mode,
        } = payload
        {
            self.admit_prompt(session, text, Vec::new(), mode, completion);
            return;
        }
        if let Command::PromptWithImages {
            session,
            text,
            images,
            mode,
        } = payload
        {
            self.admit_prompt(session, text, images, mode, completion);
            return;
        }
        let result = if matches!(
            &payload,
            Command::ClaimQueueRecovery { .. } | Command::AcknowledgeQueueRecovery { .. }
        ) {
            self.apply_queue_recovery(payload, &id, completion.recovery_owner())
        } else {
            self.apply_command(payload, &id)
        };
        self.retain_close_owner(&result, &completion);
        match result {
            Ok(value) => {
                let retained = value.clone();
                let result = Ok(value);
                let won = matches!(completion.complete(result.clone()), Ok(true));
                self.log_command_result(&id, &result, "command", false, won);
                self.state
                    .retain(id, RetainedOutcome::Command(Ok(Box::new(retained))));
            }
            Err(error) => {
                let result = Err(error.clone());
                let won = matches!(completion.complete(result.clone()), Ok(true));
                self.log_command_result(&id, &result, "command", false, won);
                self.state.retain(id, RetainedOutcome::Command(Err(error)));
            }
        }
    }

    pub(super) fn execute_query(&mut self, admitted: AdmittedRequest<OwnedQuery, QueryResult>) {
        let AdmittedRequest {
            payload: (payload, owner),
            completion,
        } = admitted;
        let id = completion.id().clone();
        let _classified_query =
            crate::backend::lifecycle::admission::SessionOperationKind::for_query(&payload);
        match completion.begin_execution() {
            Ok(true) => {}
            Ok(false) => {
                if let Query::PreviewSessionHistory { session, .. }
                | Query::SessionHistoryPage { session, .. } = payload
                {
                    self.observe_unexecuted_preview(session, completion);
                } else if let Query::SessionHistoryAround { target } = payload {
                    self.observe_unexecuted_preview(target.session, completion);
                } else {
                    self.state.retain(id, RetainedOutcome::Expired);
                }
                return;
            }
            Err(error) => {
                self.state.retain(id, RetainedOutcome::Query(Err(error)));
                return;
            }
        }
        if self.defer_opening_query(&payload, owner, completion.clone()) {
            return;
        }
        if let Query::SessionCommands { session } = payload {
            self.admit_command_discovery(session, false, completion);
            return;
        }
        if let Query::SessionCommandCatalog { session } = payload {
            self.admit_command_discovery(session, true, completion);
            return;
        }
        match self.apply_query(payload) {
            Ok(value) => {
                let result = Ok(value);
                let retained = crate::backend::lifecycle::retain_query_outcome(&result);
                let _ = completion.complete(result);
                self.state.retain(id, retained);
            }
            Err(error) => {
                let _ = completion.complete(Err(error.clone()));
                self.state.retain(id, RetainedOutcome::Query(Err(error)));
            }
        }
    }

    /// Executes one command against the composed services. Every arm performs
    /// real work; an operation with no composed owner is a typed refusal, never
    /// a fabricated success.
    fn apply_command(
        &mut self,
        command: Command,
        _request: &RequestId,
    ) -> Result<CommandResult, BackendError> {
        match command {
            Command::ClaimQueueRecovery { .. } | Command::AcknowledgeQueueRecovery { .. } => {
                Err(queue::withdrawn())
            }
            Command::MarkRead { service, through } => self.mark_read(service, through),
            Command::CancelSubagentInspection { lease, request_id } => {
                self.cancel_inspection_discovery(lease, &request_id)
            }
            Command::InspectSubagentObservation { .. }
            | Command::RefreshSubagentObservation { .. }
            | Command::SteerSubagentObservation { .. } => Err(BackendError::new(
                ErrorCode::Unsupported,
                "inspection requires its original completion",
            )),
            Command::OpenSession { session } => self.open_session(session),
            Command::OpenSessionAt {
                session,
                source,
                workspace_root,
            } => self.open_session_at(session, source, workspace_root),
            Command::OpenSessionInitialized {
                session,
                source,
                workspace_root,
                initial,
            } => self.open_session_initialized(session, source, workspace_root, initial),
            Command::CreateSession { workspace } => self.create_session(workspace),
            Command::CreateSessionInitialized { workspace, initial } => {
                self.create_session_initialized(workspace, initial)
            }
            Command::CreateSessionWithProjectAgent { workspace, agent } => {
                self.create_session_with_project_agent(workspace, agent)
            }
            Command::Prompt { .. } | Command::PromptWithImages { .. } => Err(BackendError::new(
                ErrorCode::InvalidInput,
                "prompt requires its admitted completion",
            )),
            Command::RenameSession { .. } => Err(BackendError::new(
                ErrorCode::InvalidInput,
                "rename requires its admitted completion",
            )),
            Command::SetSessionTitle { session, name } => self.set_session_title(session, name),
            Command::EnsureSessionRuntime { .. } | Command::DiscoverSessionCommands { .. } => {
                Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "runtime intent requires its admitted completion",
                ))
            }
            Command::Settings { session, intent } => self.settings(session, intent),
            Command::CompactSession { .. } => Err(BackendError::new(
                ErrorCode::InvalidInput,
                "compact requires original completion",
            )),
            Command::DecidePermission { .. } => Err(BackendError::new(
                ErrorCode::InvalidInput,
                "permission decision requires its original completion",
            )),
            Command::ClearQueue { lease } => self.clear_queue(lease),
            Command::StopWork { lease } => self.stop_work(lease),
            Command::ChangeQueueItem { .. } => Err(BackendError::new(
                ErrorCode::InvalidInput,
                "item mutation requires its original completion",
            )),
            Command::ReleaseSession { lease } => self.release_session(lease),
            Command::PrepareSessionClose { session } => self.prepare_session_close(session),
            Command::PrepareSessionCloseAt {
                session,
                incarnation,
                lease,
            } => self.prepare_session_close_at(session, incarnation, lease),
            Command::PrepareSessionCloseAtBy { .. } | Command::PrepareWorkspaceReleaseBy { .. } => {
                Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "bounded preparation requires its original queued completion",
                ))
            }
            Command::CancelSessionClose { token } => self.cancel_session_close(token),
            Command::CommitSessionClose { token } => self.commit_session_close(token),
            Command::RespondToExtension {
                lease,
                request,
                version,
                answer,
            } => self.respond_to_extension(lease, request, version, answer),
            Command::ArchiveSession {
                session,
                archived_at,
            } => self.archive_session(session, archived_at),
            Command::RestoreSession { session } => self.restore_session(session),
            Command::PrepareWorkspaceRelease { workspace } => {
                self.prepare_workspace_release(workspace)
            }
            Command::ApproveWorkspaceRelease { token, leases } => {
                self.approve_workspace_release(token, leases)
            }
            Command::CancelWorkspaceRelease { token } => self.cancel_workspace_release(token),
            Command::CommitWorkspaceRelease { token } => self.commit_workspace_release(token),
            Command::RegisterProject {
                root,
                display_name,
                description,
            } => self.registry_command(|registry| {
                registry.register_project(root, display_name, description)
            }),
            Command::UpdateProject { project } => {
                self.registry_command(|registry| registry.update_project(project))
            }
            Command::RenameProject { .. } => Err(BackendError::new(
                ErrorCode::Unsupported,
                "project rename requires the preselection registry command",
            )),
            Command::SetProjectAgent { project, agent } => {
                let directory = self
                    .state
                    .services
                    .runtime
                    .agent_directory()
                    .ok_or_else(|| {
                        BackendError::new(ErrorCode::Unsupported, "Agent directory is unavailable")
                    })?;
                directory.choose_project(&self.state.services.registry, &project, &agent)?;
                self.publish_registry()?;
                for id in self.state.sessions.ids().cloned().collect::<Vec<_>>() {
                    self.publish_session(&id)?;
                }
                Ok(CommandResult::Applied { revision: 0 })
            }
            Command::RemoveProject { project } => {
                self.registry_command(|registry| registry.remove_project(&project))
            }
            Command::RegisterWorkspace { definition } => {
                if definition.checkout.is_some() {
                    return Err(BackendError::new(
                        ErrorCode::InvalidInput,
                        "Only the daemon can assign a workspace checkout",
                    ));
                }
                self.registry_command(|registry| registry.register_workspace(definition))
            }
            Command::UpdateWorkspace { definition } => {
                self.registry_command(|registry| registry.update_workspace(definition))
            }
            Command::RenameWorkspace {
                workspace,
                expected_revision,
                name,
            } => {
                self.validate_workspace(&workspace)?;
                self.registry_command(|registry| {
                    registry.rename_workspace(&workspace.workspace, expected_revision, name)
                })
            }
            Command::RemoveWorkspace { workspace } => {
                self.registry_command(|registry| registry.remove_workspace(&workspace.workspace))
            }
            Command::SaveFile {
                file,
                generation,
                text,
                target,
                line_ending,
            } => self.save_file(file, generation, &text, &target, line_ending),
            Command::FlushPersistence => self.flush_persistence(),
        }
    }

    fn apply_query(&mut self, query: Query) -> Result<QueryResult, BackendError> {
        match query {
            Query::TerminalAgents { workspace } => {
                self.validate_workspace(&workspace)?;
                Ok(QueryResult::TerminalAgents(
                    self.state
                        .terminal
                        .terminal_agents
                        .values()
                        .filter(|run| run.in_workspace(&workspace))
                        .map(|run| run.snapshot())
                        .collect(),
                ))
            }
            Query::SessionCommands { .. } | Query::SessionCommandCatalog { .. } => {
                Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "command discovery requires retained completion",
                ))
            }
            Query::Registry => Ok(QueryResult::Registry(
                self.state.services.registry.snapshot(),
            )),
            Query::Agents => Ok(QueryResult::Agents(
                self.state
                    .services
                    .runtime
                    .agent_directory()
                    .map(|directory| directory.descriptors())
                    .unwrap_or_default(),
            )),
            Query::ProjectAgentSettings { .. } => Err(BackendError::new(
                ErrorCode::InvalidInput,
                "project settings require retained completion",
            )),
            Query::Session { session } => {
                self.inner
                    .identity
                    .service
                    .validate_workspace(&session.workspace)?;
                let snapshot = self.session_snapshot(&session)?;
                Ok(QueryResult::Session(Box::new(snapshot)))
            }
            Query::ResolveFile { workspace, path } => {
                self.validate_workspace(&workspace)?;
                let key = self.state.services.files.resolve(&workspace, &path)?;
                Ok(QueryResult::FileResolved(key))
            }
            Query::ListDirectory { workspace, path } => {
                self.validate_workspace(&workspace)?;
                let entries = self
                    .state
                    .services
                    .files
                    .list_directory(&workspace, path.as_ref())?;
                Ok(QueryResult::Directory(entries))
            }
            Query::SearchWorkspaceFiles { .. } => Err(BackendError::new(
                ErrorCode::InvalidInput,
                "workspace file search requires retained completion",
            )),
            Query::PreviewFile { file } => {
                self.validate_workspace(&file.workspace)?;
                let preview = self.state.services.files.preview(&file)?;
                Ok(QueryResult::Preview(preview))
            }
            Query::LoadFile { file, generation } => {
                self.validate_workspace(&file.workspace)?;
                let text = self.state.services.files.load(&file, generation)?;
                Ok(QueryResult::FileLoaded { generation, text })
            }
            Query::StatFile { file, generation } => {
                self.validate_workspace(&file.workspace)?;
                let fingerprint = self.state.services.files.stat(&file, generation)?;
                Ok(QueryResult::FileStat {
                    file,
                    generation,
                    fingerprint,
                })
            }
            Query::RequestOutcome { request } => Ok(QueryResult::RequestOutcome(
                self.preview_request_outcome(&request)?
                    .or_else(|| self.pending_prompt_outcome(&request))
                    .or_else(|| self.pending_runtime_intent_outcome(&request))
                    .or_else(|| self.pending_rename_outcome(&request))
                    .or_else(|| self.pending_command_discovery_outcome(&request))
                    .or_else(|| self.pending_inspection_outcome(&request))
                    .or_else(|| self.pending_permission_outcome(&request))
                    .or_else(|| self.pending_release_outcome(&request))
                    .or_else(|| self.pending_queue_outcome(&request))
                    .or_else(|| self.state.outcomes.get(&request).cloned())
                    .unwrap_or(RetainedOutcome::Expired),
            )),
            Query::DiscoverSessions { workspace } => self.discover_sessions(workspace),
            Query::History { session, since } => self.session_history(session, since),
            Query::SessionHistoryAround { .. }
            | Query::PreviewSessionHistory { .. }
            | Query::SessionHistoryPage { .. } => Err(BackendError::new(
                ErrorCode::InvalidInput,
                "preview requires its original admitted completion",
            )),
            Query::Settings { session } => self.session_settings(session),
            Query::CheckWorkspaceArchive => {
                if !self.state.sessions.opening.retirement_ready()?
                    || self.state.queue.queue_reconciliation.has_retained_work()
                    || self
                        .state
                        .sessions
                        .sessions
                        .keys()
                        .any(|id| self.settled_semantic_work(id))
                {
                    return Err(BackendError::new(
                        ErrorCode::Busy,
                        "Workspace has unfinished session work",
                    ));
                }
                Ok(QueryResult::WorkspaceArchiveReady)
            }
            Query::ValidateWorkspaceRelease { token } => self.validate_workspace_release(token),
            Query::WorkspaceReleaseProgress { token } => self.workspace_release_progress(token),
        }
    }
}
