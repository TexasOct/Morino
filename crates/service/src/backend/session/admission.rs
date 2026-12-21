//! Session admission: dormant retention, creation, opening and publication.
//!
//! Retaining a session validates its identity, admits its saved source through the agent catalog
//! and inserts the resource and opening state that every later command observes.

use std::path::PathBuf;

use octarium_agent_protocol::RecordedSelection;
use octarium_api::{
    BackendError, ErrorCode,
    commands::CommandResult,
    events::BackendEvent,
    identity::{SessionKey, WorkspaceKey},
};

use super::AgentAdmission;
use crate::backend::LocalBackendWorker;
use crate::domain::RuntimeState;
use crate::domain::SessionId;
use crate::domain::SessionSummary;
use crate::sessions::resource::SessionResource;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

// Preserve the proof across read-index refreshes and unrelated control
// publications, but never across a replay or a change to canonical evidence.
fn same_viewport_publication(
    before: &octarium_api::snapshots::SessionSnapshot,
    next: &octarium_api::snapshots::SessionSnapshot,
) -> bool {
    let a = &before.conversation;
    let b = &next.conversation;
    before.summary == next.summary
        && before.generation == next.generation
        && before.opening == next.opening
        && before.revision == next.revision
        && before.transcript == next.transcript
        && before.reading_window == next.reading_window
        && a.timeline == b.timeline
        && a.timeline_sequences == b.timeline_sequences
        && a.history_entries == b.history_entries
        && a.hidden_history_entries == b.hidden_history_entries
        && a.hidden_live_messages == b.hidden_live_messages
        && a.last_entry_id == b.last_entry_id
        && a.leaf_id == b.leaf_id
        && a.pending_appended_entries.is_empty()
        && b.pending_appended_entries.is_empty()
        && a.pending_history_updates.is_empty()
        && b.pending_history_updates.is_empty()
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    /// Hydrates persisted open sessions for this workspace as dormant
    /// resources so initial snapshots reflect daemon authority without
    /// spawning agent subprocesses or relying on clients to push local tabs.
    pub fn hydrate_persisted_open_sessions(&mut self) {
        let workspace = self.state.services.workspace.clone();
        let Ok(ids) = self
            .state
            .services
            .registry
            .open_workspace_sessions(&workspace.workspace)
        else {
            return;
        };
        for id in ids {
            let key = SessionKey {
                workspace: workspace.clone(),
                session: id,
            };
            let _ = self.retain_session(&key);
        }
    }

    /// True when the session is retained by this backend.
    pub(in crate::backend) fn is_open(&self, id: &SessionId) -> bool {
        self.state.sessions.contains(id)
    }

    /// Builds the dormant summary for a session identity. Opening reads history
    /// and catalogs without starting Pi.
    fn dormant_summary(&self, key: &SessionKey) -> Result<SessionSummary, BackendError> {
        if let Some(summary) = self.state.services.catalog.sessions.get(&key.session) {
            return Ok(summary.clone());
        }
        Ok(SessionSummary {
            id: key.session.clone(),
            session_file: None,
            workspace_root: self.workspace_root(&key.workspace)?,
            name: None,
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Dormant,
            unread_activity: false,
        })
    }

    /// Registers a dormant session in both the retained resource map and the
    /// runtime service, and records it in the backend catalog. Idempotent: a
    /// session that is already open keeps its prior execution state.
    fn retain_session(&mut self, key: &SessionKey) -> Result<bool, BackendError> {
        let already = self.state.sessions.contains(&key.session);
        if already {
            return Ok(false);
        }
        self.ensure_opening_workspace(&key.workspace)?;
        let summary = self.dormant_summary(key)?;
        self.retain_session_summary(key, summary)
    }

    fn retain_session_summary(
        &mut self,
        key: &SessionKey,
        summary: SessionSummary,
    ) -> Result<bool, BackendError> {
        self.retain_session_initialized(
            key,
            summary,
            Default::default(),
            true,
            AgentAdmission::Bind,
            false,
        )
    }

    fn retain_session_initialized(
        &mut self,
        key: &SessionKey,
        mut summary: SessionSummary,
        initial: octarium_api::commands::SessionInitialState,
        use_discovered: bool,
        admission: AgentAdmission,
        draft_agent_editable: bool,
    ) -> Result<bool, BackendError> {
        if summary.name.is_none() {
            summary.name = initial.name;
        }
        let mut resource = SessionResource::new(summary.clone())
            .with_logger(self.state.services.runtime.logger().cloned());
        if let Some(title) = self.state.services.registry.session_title(&key.session)? {
            resource.set_user_title(Some(title));
            summary = resource.summary().clone();
        }
        if let Some(logger) = self.state.services.runtime.logger() {
            resource = resource.with_session_identity(&crate::instrumentation::service_context(
                logger,
                &self.inner.identity.service,
                Some(&key.workspace),
                Some(&key.session.0),
            ));
        }
        let discovered = self
            .state
            .sessions
            .opening
            .discovered
            .get(&key.session)
            .filter(|saved| {
                use_discovered
                    || summary
                        .session_file
                        .as_ref()
                        .is_some_and(|path| saved.native.as_file() == Some(path.as_path()))
            })
            .cloned();
        let discovered_agent = discovered
            .as_ref()
            .and_then(|saved| saved.binding.as_ref())
            .map(|binding| binding.agent.as_str());
        if initial
            .agent
            .as_deref()
            .is_some_and(|requested| discovered_agent.is_some_and(|agent| agent != requested))
        {
            return Err(crate::backend::lifecycle::session_error(
                key,
                ErrorCode::Rejected,
                "session agent cannot be changed",
            ));
        }
        let (agent, catalog) = if matches!(admission, AgentAdmission::Fresh(_)) {
            let agent = initial.agent.as_deref().ok_or_else(|| {
                BackendError::new(ErrorCode::InvalidInput, "fresh agent is required")
            })?;
            let (_, catalog) = self.state.services.runtime.fresh_registration(agent)?;
            (Some(agent.to_owned()), catalog)
        } else {
            self.state
                .services
                .runtime
                .opening_catalog(&key.session, initial.agent.as_deref().or(discovered_agent))?
        };
        let native = discovered
            .as_ref()
            .map(|saved| saved.native.clone())
            .or_else(|| {
                summary
                    .session_file
                    .as_ref()
                    .and_then(|path| catalog.native_ref(&summary.workspace_root, path))
            })
            .or_else(|| {
                use_discovered
                    .then(|| {
                        self.state
                            .sessions
                            .opening
                            .native
                            .get(&key.session)
                            .cloned()
                    })
                    .flatten()
            });
        if native.is_none() && summary.session_file.is_some() {
            return Err(crate::backend::lifecycle::session_error(
                key,
                ErrorCode::Unsupported,
                "saved file locator is unsupported by this agent",
            ));
        }
        if !matches!(admission, AgentAdmission::Fresh(_))
            && let Some(confirmed) = self
                .state
                .services
                .runtime
                .agent_catalog()
                .confirmed_identity(&key.session)
            && native
                .as_ref()
                .is_some_and(|native| native != &confirmed.locator)
        {
            return Err(crate::backend::lifecycle::session_error(
                key,
                ErrorCode::Rejected,
                "saved source differs from confirmed native binding",
            ));
        }
        if let Some(saved) = discovered {
            // Claim exactly this retained identity, before routing/resource/worker
            // publication. The registry refuses aliases and capacity atomically.
            self.state
                .services
                .runtime
                .agent_catalog()
                .admit_sessions(vec![saved])
                .map_err(|error| {
                    crate::backend::lifecycle::session_error(
                        key,
                        ErrorCode::WriteFailed,
                        error.to_string(),
                    )
                })?;
        }
        match admission {
            AgentAdmission::Bind => self
                .state
                .services
                .runtime
                .bind_selected_agent(&key.session, agent.as_deref())?,
            AgentAdmission::Fresh(_) => {}
            AgentAdmission::BindAndSelectProject => {
                let agent = agent.as_deref().ok_or_else(|| {
                    crate::backend::lifecycle::session_error(
                        key,
                        ErrorCode::InvalidInput,
                        "project agent selection is required",
                    )
                })?;
                self.state
                    .services
                    .runtime
                    .bind_new_with_project_agent(&key.session, agent)?;
            }
        }
        let (membership_epoch, saved) = match admission {
            AgentAdmission::Fresh(epoch) => (Some(epoch), None),
            _ => self
                .state
                .services
                .registry
                .session_composer(&key.session)?
                .map_or((None, None), |(epoch, saved)| (Some(epoch), saved)),
        };
        // A restored tab may carry stale client initialization. The daemon's
        // selection belongs to this exact membership and takes precedence.
        let initialize = saved.is_none();
        let (model, thinking_level, options) = match saved {
            Some(saved) => (
                saved
                    .model
                    .map(|model| octarium_agent_protocol::AvailableModel {
                        provider: model.provider,
                        name: model.id.clone(),
                        id: model.id,
                        reasoning: false,
                        metadata: Default::default(),
                    }),
                saved.thinking,
                saved.options,
            ),
            None => (
                initial
                    .model
                    .map(|model| octarium_agent_protocol::AvailableModel {
                        provider: model.identity.provider,
                        id: model.identity.id,
                        name: model.name,
                        reasoning: model.reasoning,
                        metadata: Default::default(),
                    }),
                initial.thinking.map(|level| level.0.into()),
                initial.options,
            ),
        };
        resource.settings.local_options = options;
        if model.is_some() || thinking_level.is_some() {
            resource.settings.local = Some(octarium_agent_protocol::SessionSelection {
                session_id: key.session.0.clone(),
                model,
                thinking_level,
                ..Default::default()
            });
            resource.settings.local_explicit = true;
        }
        if initialize
            && let Some(epoch) = membership_epoch
            && (resource.settings.local_explicit || !resource.settings.local_options.is_empty())
        {
            self.state.services.registry.set_session_composer(
                &key.session,
                epoch,
                resource.settings.composer_settings(),
            )?;
        }
        if let Some(native) = &native {
            self.state
                .sessions
                .opening
                .native
                .insert(key.session.clone(), native.clone());
        } else {
            self.state.sessions.opening.native.remove(&key.session);
        }
        if let AgentAdmission::Fresh(epoch) = admission {
            self.state.services.runtime.open_fresh(
                key.workspace.clone(),
                summary.clone(),
                epoch,
                resource.settings.startup_selection(),
            )?;
        } else {
            self.state.services.runtime.open_with_native(
                key.workspace.clone(),
                summary.clone(),
                native,
            );
        }
        // Capture the admission source once, before this owner can accumulate
        // canonical history. A later registry rebind must not upgrade this fence.
        let read_source = super::reading::ResidentReadSource {
            owner: resource.retained_owner(),
            membership_epoch,
        };
        self.state
            .services
            .reading
            .residents
            .insert(key.session.clone(), read_source);
        self.state.sessions.insert(key.session.clone(), resource);
        self.state
            .interaction
            .extensions
            .pending
            .remove(&key.session);
        self.state.interaction.editor_text.invalidate(&key.session);
        self.state.services.catalog.merge_discovered([summary]);
        self.register_opening(key, draft_agent_editable);
        self.publish_session(&key.session)?;
        let _ = self
            .state
            .services
            .registry
            .mark_session_open(&key.workspace.workspace, &key.session);
        Ok(true)
    }

    /// Publishes a fresh projected snapshot of one retained session.
    pub(in crate::backend) fn publish_session(
        &mut self,
        id: &SessionId,
    ) -> Result<(), BackendError> {
        self.reconcile_session_editor_text(id);
        let key = SessionKey {
            workspace: self.state.services.workspace.clone(),
            session: id.clone(),
        };
        let Some(resource) = self.state.sessions.get(id) else {
            return Ok(());
        };
        let membership_epoch = self
            .state
            .services
            .reading
            .residents
            .get(id)
            .filter(|resident| resident.owner.same_owner(&resource.retained_owner()))
            .and_then(|resident| resident.membership_epoch);
        self.inner
            .summaries
            .update(&key, resource, membership_epoch)?;
        let mut snapshot = crate::backend::session_snapshot(
            resource,
            &key,
            &self.inner.identity.service,
            self.state.sessions.opening.snapshot(id),
            self.extension_version(id),
            self.state.interaction.editor_text.snapshot(id),
            !self.session_preparations(&key).is_empty(),
        );
        let custody = resource.viewport_custody();
        snapshot.queue = self.projected_queue(&key);
        snapshot.input_capabilities = self.input_capabilities(id);
        self.decorate_cold_reading(id, &mut snapshot);
        snapshot.read_state = self.session_read_state(id, &snapshot.conversation);
        if matches!(
            snapshot.read_state.unread,
            octarium_api::UnreadCount::Count(0)
        ) {
            snapshot.summary.unread_activity = false;
        }
        self.decorate_agent_settings(id, &mut snapshot.settings);
        let snapshot = std::sync::Arc::new(snapshot);
        self.inner.hub.publish_with_viewport(|state, revision| {
            let index = state
                .sessions
                .iter()
                .position(|existing| existing.key == key);
            let publication = membership_epoch.map(|membership| {
                // Read-index/control refreshes are distinct from a new history
                // publication. A Full replay advances the resource's source
                // revision, even if the resulting text is identical.
                let publication = state
                    .detail_sources
                    .get(&key)
                    .filter(|before| {
                        before.membership == membership
                            && before
                                .custody
                                .as_ref()
                                .zip(custody.as_ref())
                                .is_some_and(|(before, now)| before.same_source(now))
                            && index.is_some_and(|i| {
                                same_viewport_publication(&state.sessions[i], &snapshot)
                            })
                    })
                    .map_or_else(
                        || std::num::NonZeroU64::new(revision).expect("committed revision"),
                        |before| before.publication,
                    );
                state.detail_sources.insert(
                    key.clone(),
                    crate::backend::handle::DetailSource {
                        membership,
                        custody,
                        publication,
                    },
                );
                publication
            });
            if publication.is_none() {
                state.detail_sources.remove(&key);
            }
            if let Some(index) = index {
                state.sessions[index] = snapshot.clone();
            } else {
                state.sessions.push(snapshot.clone());
            }
            (BackendEvent::SessionChanged(snapshot.clone()), publication)
        })?;
        Ok(())
    }

    // ---- Command arms -----------------------------------------------------

    pub(in crate::backend) fn create_session(
        &mut self,
        workspace: WorkspaceKey,
    ) -> Result<CommandResult, BackendError> {
        self.create_session_initialized(workspace, Default::default())
    }

    pub(in crate::backend) fn create_session_initialized(
        &mut self,
        workspace: WorkspaceKey,
        initial: octarium_api::commands::SessionInitialState,
    ) -> Result<CommandResult, BackendError> {
        self.create_session_with_admission(workspace, initial, AgentAdmission::Bind)
    }

    pub(in crate::backend) fn create_session_with_project_agent(
        &mut self,
        workspace: WorkspaceKey,
        agent: String,
    ) -> Result<CommandResult, BackendError> {
        self.create_session_with_admission(
            workspace,
            octarium_api::commands::SessionInitialState {
                agent: Some(agent),
                ..Default::default()
            },
            AgentAdmission::BindAndSelectProject,
        )
    }

    fn create_session_with_admission(
        &mut self,
        workspace: WorkspaceKey,
        initial: octarium_api::commands::SessionInitialState,
        admission: AgentAdmission,
    ) -> Result<CommandResult, BackendError> {
        let key = SessionKey {
            workspace,
            session: SessionId::new_provisional(),
        };
        self.validate_session(&key)?;
        self.ensure_opening_workspace(&key.workspace)?;
        let summary = self.dormant_summary(&key)?;
        self.retain_session_initialized(&key, summary, initial, false, admission, true)?;
        self.publish_registry()?;
        self.admit_created_session_connect(&key);
        if matches!(admission, AgentAdmission::BindAndSelectProject) {
            for id in self.state.sessions.ids().cloned().collect::<Vec<_>>() {
                self.publish_session(&id)?;
            }
        }
        Ok(CommandResult::SessionCreated(key))
    }

    pub(in crate::backend) fn open_session(
        &mut self,
        key: SessionKey,
    ) -> Result<CommandResult, BackendError> {
        self.validate_session(&key)?;
        if self.retain_session(&key)? {
            self.admit_saved_open_restore(&key);
        }
        Ok(CommandResult::SessionOpened(key))
    }

    pub(in crate::backend) fn open_session_at(
        &mut self,
        key: SessionKey,
        source: octarium_api::commands::SessionOpenSource,
        workspace_root: PathBuf,
    ) -> Result<CommandResult, BackendError> {
        self.open_session_initialized(key, source, workspace_root, Default::default())
    }

    /// Sole-worker fresh retention. No disk canonicalization, ordinary binding,
    /// or saved-source lookup can turn this reserved member into another owner.
    pub(in crate::backend) fn open_reserved_session(
        &mut self,
        key: SessionKey,
        initial: octarium_api::commands::SessionInitialState,
        epoch: u64,
    ) -> Result<(), BackendError> {
        self.validate_session(&key)?;
        self.ensure_opening_workspace(&key.workspace)?;
        if self.is_open(&key.session) || self.state.services.runtime.is_open(&key.session) {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "reserved fresh destination is already retained",
            ));
        }
        let agent = initial.agent.as_deref().ok_or_else(|| {
            BackendError::new(ErrorCode::InvalidInput, "reserved agent is missing")
        })?;
        self.state.services.registry.check_fresh_session_member(
            &key.workspace.workspace,
            &key.session,
            agent,
            epoch,
        )?;
        let summary = SessionSummary {
            id: key.session.clone(),
            session_file: None,
            workspace_root: self.state.services.files.service().root().to_path_buf(),
            name: None,
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Dormant,
            unread_activity: false,
        };
        if let Err(mut error) = self.retain_session_initialized(
            &key,
            summary,
            initial,
            false,
            AgentAdmission::Fresh(epoch),
            false,
        ) {
            // This sole-worker admission proved absence above. If publication
            // failed after insertion, retain and cancel exactly that new owner.
            if let Some(owner) = self
                .state
                .sessions
                .get(&key.session)
                .map(|resource| resource.retained_owner())
                && let Err(cleanup) = self.cancel_reserved_start_owner(&key, &owner, &error)
            {
                error.detail = format!(
                    "{}; reserved owner cleanup: {}",
                    error.detail, cleanup.detail
                );
            }
            return Err(error);
        }
        Ok(())
    }

    pub(in crate::backend) fn open_session_initialized(
        &mut self,
        key: SessionKey,
        source: octarium_api::commands::SessionOpenSource,
        workspace_root: PathBuf,
        initial: octarium_api::commands::SessionInitialState,
    ) -> Result<CommandResult, BackendError> {
        self.validate_session(&key)?;
        if self.is_open(&key.session) {
            return Ok(CommandResult::SessionOpened(key));
        }
        self.ensure_opening_workspace(&key.workspace)?;
        if !workspace_root.is_absolute() {
            return Err(crate::backend::lifecycle::session_error(
                &key,
                ErrorCode::InvalidInput,
                "opening workspace root must be absolute",
            ));
        }
        let discovered_summary = match &source {
            octarium_api::commands::SessionOpenSource::Discovered(expected) => {
                let saved = self
                    .state
                    .sessions
                    .opening
                    .discovered
                    .get(&key.session)
                    .filter(|saved| {
                        saved.summary == *expected
                            && expected.id == key.session
                            && expected.workspace_root == workspace_root
                    })
                    .ok_or_else(|| {
                        crate::backend::lifecycle::session_error(
                            &key,
                            ErrorCode::Rejected,
                            "discovered Session source is missing or changed",
                        )
                    })?;
                Some(saved.summary.clone())
            }
            _ => None,
        };
        let session_file = match source {
            octarium_api::commands::SessionOpenSource::Discovered(ref summary) => {
                summary.session_file.clone()
            }
            octarium_api::commands::SessionOpenSource::Pathless => None,
            octarium_api::commands::SessionOpenSource::SavedFile(path) if path.is_absolute() => {
                Some(path)
            }
            octarium_api::commands::SessionOpenSource::SavedFile(_) => {
                return Err(crate::backend::lifecycle::session_error(
                    &key,
                    ErrorCode::InvalidInput,
                    "saved Session source must be absolute",
                ));
            }
        };
        let summary = SessionSummary {
            id: key.session.clone(),
            session_file,
            workspace_root: {
                let canonical = workspace_root.canonicalize().map_err(|_| {
                    crate::backend::lifecycle::session_error(
                        &key,
                        ErrorCode::NotFound,
                        "opening workspace is unavailable",
                    )
                })?;
                if canonical != self.state.services.files.service().root() {
                    return Err(crate::backend::lifecycle::session_error(
                        &key,
                        ErrorCode::WrongBackend,
                        "opening workspace root changed",
                    ));
                }
                workspace_root
            },
            name: None,
            first_message: None,
            name_display: None,
            last_activity: 0,
            runtime_state: crate::domain::RuntimeState::Dormant,
            unread_activity: false,
        };
        let use_discovered = discovered_summary.is_some();
        self.retain_session_initialized(
            &key,
            discovered_summary.unwrap_or(summary),
            initial,
            use_discovered,
            AgentAdmission::Bind,
            false,
        )?;
        self.admit_saved_open_restore(&key);
        Ok(CommandResult::SessionOpened(key))
    }

    pub(in crate::backend) fn startup_selection(&self, id: &SessionId) -> RecordedSelection {
        // Cached display identity is not a setter or launch instruction for an
        // agent whose settings exist only after creating/loading its session.
        if self
            .state
            .services
            .runtime
            .session_profile(id)
            .is_some_and(|profile| {
                profile.settings_discovery() == octarium_agent_protocol::SettingsDiscovery::Session
            })
        {
            return self
                .state
                .sessions
                .sessions
                .get(id)
                .map(|resource| RecordedSelection {
                    options: resource.settings.local_options.clone(),
                    ..RecordedSelection::default()
                })
                .unwrap_or_default();
        }
        self.state
            .sessions
            .sessions
            .get(id)
            .map(|resource| resource.settings.startup_selection())
            .unwrap_or_default()
    }
}
