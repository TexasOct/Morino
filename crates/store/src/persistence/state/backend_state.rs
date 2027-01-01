//! Versioned backend registry document.
//!
//! Owns project/workspace definitions and their order-independent registry
//! revision. Appearance, ordering, selection, dock snapshots and drafts belong
//! to a client document, never here.

use std::{
    collections::{HashMap, HashSet},
    error::Error,
    fmt::{Display, Formatter},
    path::Path,
};

use morino_agent_protocol::{AgentKey, ModelIdentity, NativeSessionIdentity, ThinkingLevel};
use morino_api::{
    BackendId, MessageKey,
    workspace::provisioning::{
        WorkspaceDispatchArmed, WorkspaceNativeAckReceipt, WorkspaceReservationRecord,
    },
};
use morino_client_store::{RegistryProjection, state::RegistryView};
use morino_domain::{
    SessionId,
    session::{SessionAutoName, settings::SessionOptionChange},
    workspace::{
        MAX_SHARED_BROWSER_LINKS, MAX_SHARED_BROWSER_LINKS_TOTAL, ProjectId, ProjectMetadata,
        SharedBrowserLink, WorkspaceDefinition, WorkspaceId, WorkspaceNameProvenance,
        WorkspaceNaming,
    },
};
use serde::{Deserialize, Serialize};

use crate::persistence::validation::{
    MAX_DESCRIPTION_BYTES, MAX_NAME_BYTES, MAX_PROJECTS, MAX_SESSIONS_PER_WORKSPACE,
    MAX_WORKSPACES, valid_project_root, valid_session_identity, valid_text,
};

mod codec;
mod naming;
mod provisioning;
mod shards;
pub use naming::{
    AcceptedWorkspaceUserText, SessionAutoNameOutcome, WorkspaceAutoNameOutcome,
    WorkspaceUserTextCandidate, sanitize_host_agent_title, workspace_user_text_candidate,
};
pub use shards::{
    BACKEND_BINDINGS_SHARD_VERSION, BACKEND_NAMING_SHARD_VERSION, BACKEND_REGISTRY_SHARD_VERSION,
    BackendRegistryShardV1, BackendStateShards, SessionBindingsShardV1, WorkspaceNamingShardV1,
    backend_state_from_shards, decode_bindings_shard, decode_naming_shard, decode_registry_shard,
    shards_from_backend_state,
};
#[cfg(test)]
mod tests;

pub use codec::decode_backend_state;

pub const BACKEND_STATE_VERSION: u32 = 8;

/// Explicit choices for one session membership. Catalogs, runtime leases and
/// observed defaults never enter the durable launch preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionComposerSettings {
    pub model: Option<ModelIdentity>,
    pub thinking: Option<ThinkingLevel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<SessionOptionChange>,
}

/// Durable association. Workspace membership remains the source of authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[non_exhaustive]
pub struct SessionBinding {
    pub session_id: SessionId,
    pub workspace_id: WorkspaceId,
    pub agent: AgentKey,
    pub native: NativeSessionIdentity,
}

impl SessionBinding {
    pub fn new(
        session_id: SessionId,
        workspace_id: WorkspaceId,
        agent: AgentKey,
        native: NativeSessionIdentity,
    ) -> Self {
        Self {
            session_id,
            workspace_id,
            agent,
            native,
        }
    }
}

/// Backend workspace/session authority, separate from any client preference.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackendState {
    pub version: u32,
    pub generation: String,
    pub backend_id: BackendId,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    /// Membership incarnation. Changes only when a local resource is admitted,
    /// moved or re-admitted, never for unrelated registry writes.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_epochs: HashMap<SessionId, u64>,
    pub projects: HashMap<ProjectId, ProjectMetadata>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub archived_projects: HashSet<ProjectId>,
    pub workspaces: HashMap<WorkspaceId, WorkspaceDefinition>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub browser_links: HashMap<WorkspaceId, Vec<SharedBrowserLink>>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub archived_workspaces: HashSet<WorkspaceId>,
    /// Required in v2: missing metadata must not silently reopen automatic naming.
    pub workspace_naming: HashMap<WorkspaceId, WorkspaceNaming>,
    /// Mutable project default. It never changes an existing session binding.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub project_agents: HashMap<ProjectId, String>,
    /// Durable adapter ownership. Missing legacy entries resolve through the
    /// explicitly injected legacy implementation, never today's project default.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_agents: HashMap<SessionId, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_bindings: HashMap<SessionId, SessionBinding>,
    /// Client read positions validated against the exact current membership
    /// incarnation and native binding. Pruned when that authority changes.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_read_cursors: HashMap<SessionId, MessageKey>,
    /// User-owned display titles, independent of the native adapter.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_titles: HashMap<SessionId, String>,
    /// Automatic session names persisted separately from user overrides.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_auto_names: HashMap<SessionId, SessionAutoName>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_composer: HashMap<SessionId, SessionComposerSettings>,
    /// Authoritative set of currently open sessions owned by workspaces in
    /// this backend. Explicit session close removes an id here while keeping
    /// workspace membership; workspace release leaves this set untouched.
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub open_sessions: HashSet<SessionId>,
    /// Required in v3; absence must not erase unresolved originals.
    pub provisioning: Vec<WorkspaceReservationRecord>,
    /// Required in v4. Historical dispatch consumption must never default away.
    pub provisioning_dispatch: Vec<WorkspaceDispatchArmed>,
    /// Required in v5. Positive native acknowledgements are immutable history.
    pub provisioning_native_acks: Vec<WorkspaceNativeAckReceipt>,
}

impl BackendState {
    pub fn new(generation: String, backend_id: BackendId) -> Self {
        Self {
            version: BACKEND_STATE_VERSION,
            generation,
            backend_id,
            revision: 0,
            host_name: None,
            session_epochs: HashMap::new(),
            projects: HashMap::new(),
            archived_projects: HashSet::new(),
            workspaces: HashMap::new(),
            browser_links: HashMap::new(),
            workspace_naming: HashMap::new(),
            archived_workspaces: HashSet::new(),
            project_agents: HashMap::new(),
            session_agents: HashMap::new(),
            session_bindings: HashMap::new(),
            session_read_cursors: HashMap::new(),
            session_titles: HashMap::new(),
            session_auto_names: HashMap::new(),
            session_composer: HashMap::new(),
            open_sessions: HashSet::new(),
            provisioning: Vec::new(),
            provisioning_dispatch: Vec::new(),
            provisioning_native_acks: Vec::new(),
        }
    }

    /// Validate version, generation, identity and registry invariants before
    /// hydration or publication.
    pub fn validate(&self) -> Result<(), BackendStateError> {
        if self.version != BACKEND_STATE_VERSION {
            return Err(BackendStateError::UnsupportedVersion(self.version));
        }
        if !crate::persistence::valid_generation_name(&self.generation) {
            return Err(BackendStateError::InvalidGeneration);
        }
        if self
            .host_name
            .as_deref()
            .is_some_and(|name| !valid_text(name, 255) || name.trim() != name)
        {
            return Err(BackendStateError::InvalidHostName);
        }
        if self.projects.len() > MAX_PROJECTS || self.workspaces.len() > MAX_WORKSPACES {
            return Err(BackendStateError::TooManyWorkspaces);
        }
        if self.browser_links.values().map(Vec::len).sum::<usize>() > MAX_SHARED_BROWSER_LINKS_TOTAL
        {
            return Err(BackendStateError::InvalidBrowserLinks);
        }
        for (workspace, links) in &self.browser_links {
            let mut ids = HashSet::new();
            if !self.workspaces.contains_key(workspace)
                || links.len() > MAX_SHARED_BROWSER_LINKS
                || links.iter().any(|link| {
                    link.revision == 0 || link.revision > self.revision || !ids.insert(&link.id)
                })
            {
                return Err(BackendStateError::InvalidBrowserLinks);
            }
        }
        for (id, project) in &self.projects {
            if id != &project.id
                || !valid_text(&project.display_name, MAX_NAME_BYTES)
                || project.description.as_ref().is_some_and(|text| {
                    text.len() > MAX_DESCRIPTION_BYTES || text.chars().any(char::is_control)
                })
                || !valid_project_root(project.id.as_path())
            {
                return Err(BackendStateError::InvalidProject);
            }
        }
        if !self
            .archived_projects
            .iter()
            .all(|id| self.projects.contains_key(id))
        {
            return Err(BackendStateError::MissingProject);
        }
        if self.workspace_naming.len() != self.workspaces.len()
            || self.workspace_naming.iter().any(|(id, naming)| {
                !self.workspaces.contains_key(id)
                    || naming.revision > self.revision
                    || naming.auto_name_settled
                        == (naming.provenance == WorkspaceNameProvenance::Placeholder)
            })
        {
            return Err(BackendStateError::InvalidWorkspaceNaming);
        }
        let mut owners = HashSet::new();
        let mut checkouts = HashSet::new();
        if !self
            .archived_workspaces
            .iter()
            .all(|id| self.workspaces.contains_key(id))
        {
            return Err(BackendStateError::MissingWorkspace);
        }
        for (workspace_id, definition) in &self.workspaces {
            if workspace_id != &definition.id
                || !self.projects.contains_key(&definition.project_id)
                || !valid_text(&definition.name, MAX_NAME_BYTES)
                || definition.checkout.as_ref().is_some_and(|root| {
                    !valid_project_root(root)
                        || root == definition.project_id.as_path()
                        || !checkouts.insert(root)
                })
            {
                return Err(BackendStateError::InvalidWorkspace);
            }
            if definition.session_ids.len() > MAX_SESSIONS_PER_WORKSPACE
                || definition
                    .session_ids
                    .iter()
                    .any(|session| !valid_session_identity(session))
            {
                return Err(BackendStateError::InvalidSessionId);
            }
            if definition
                .session_ids
                .iter()
                .any(|session| !owners.insert(session.clone()))
            {
                return Err(BackendStateError::DuplicateSessionOwner);
            }
        }
        let valid_agent = |key: &String| {
            !key.is_empty()
                && key.len() <= 128
                && key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        };
        if self
            .project_agents
            .iter()
            .any(|(project, key)| !self.projects.contains_key(project) || !valid_agent(key))
            || self
                .session_agents
                .iter()
                .any(|(session, key)| !owners.contains(session) || !valid_agent(key))
        {
            return Err(BackendStateError::InvalidSessionId);
        }
        if self
            .session_epochs
            .iter()
            .any(|(session, epoch)| !owners.contains(session) || *epoch > self.revision)
        {
            return Err(BackendStateError::InvalidSessionBinding);
        }
        validate_session_bindings(self)?;
        validate_session_read_cursors(self)?;
        for (id, title) in &self.session_titles {
            if !self.session_epochs.contains_key(id) || !valid_session_title(title) {
                return Err(BackendStateError::InvalidSessionTitle);
            }
        }
        for (id, auto_name) in &self.session_auto_names {
            if !self.session_epochs.contains_key(id) || !valid_session_title(&auto_name.name) {
                return Err(BackendStateError::InvalidSessionTitle);
            }
        }
        if self
            .session_composer
            .keys()
            .any(|id| !self.session_epochs.contains_key(id))
        {
            return Err(BackendStateError::InvalidSessionBinding);
        }
        if self.open_sessions.iter().any(|id| !owners.contains(id)) {
            return Err(BackendStateError::InvalidSessionId);
        }
        self.validate_provisioning()?;
        Ok(())
    }

    /// Confirm once; an identical retry is safe, a replacement is never allowed.
    pub fn bind_native(&mut self, binding: SessionBinding) -> Result<(), BackendStateError> {
        self.mutate(|candidate| {
            if candidate.session_owner(&binding.session_id) != Some(&binding.workspace_id)
                || candidate
                    .session_agents
                    .get(&binding.session_id)
                    .map(String::as_str)
                    != Some(binding.agent.as_str())
            {
                return Err(BackendStateError::InvalidSessionBinding);
            }
            if candidate
                .session_bindings
                .get(&binding.session_id)
                .is_some_and(|old| old != &binding)
            {
                return Err(BackendStateError::ConflictingSessionBinding);
            }
            candidate
                .session_bindings
                .insert(binding.session_id.clone(), binding);
            Ok(())
        })
    }

    /// Install one client read position through the normal validated mutation.
    /// Exact owner/epoch/native authority is checked by [`Self::validate`].
    pub(crate) fn set_session_title(
        &mut self,
        id: &SessionId,
        name: Option<String>,
    ) -> Result<bool, BackendStateError> {
        if !self.session_epochs.contains_key(id)
            || name
                .as_deref()
                .is_some_and(|title| !valid_session_title(title))
        {
            return Err(BackendStateError::InvalidSessionTitle);
        }
        let name = name.map(|title| title.trim().to_owned());
        if self.session_titles.get(id) == name.as_ref() {
            return Ok(false);
        }
        self.mutate(|candidate| {
            if let Some(name) = name {
                candidate.session_titles.insert(id.clone(), name);
            } else {
                candidate.session_titles.remove(id);
            }
            Ok(true)
        })
    }

    pub fn set_session_read_cursor(
        &mut self,
        session: SessionId,
        cursor: MessageKey,
    ) -> Result<u64, BackendStateError> {
        validate_session_read_cursor(self, &session, &cursor)?;
        let mut revision = None;
        self.mutate(|candidate| {
            candidate
                .session_read_cursors
                .insert(session.clone(), cursor.clone());
            revision = Some(
                candidate
                    .revision
                    .checked_add(1)
                    .ok_or(BackendStateError::RevisionExhausted)?,
            );
            Ok(())
        })?;
        revision.ok_or(BackendStateError::RevisionExhausted)
    }

    /// Publish a registry mutation and bump the document revision atomically:
    /// the candidate is validated before it replaces the current state, so a
    /// rejected change leaves the durable registry untouched. The return value is
    /// the closure's value, not a committed receipt: normalization below can
    /// replace metadata supplied by the closure, including new-row fences.
    pub fn mutate<T>(
        &mut self,
        change: impl FnOnce(&mut Self) -> Result<T, BackendStateError>,
    ) -> Result<T, BackendStateError> {
        self.validate()?;
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(BackendStateError::RevisionExhausted)?;
        let mut candidate = self.clone();
        let result = change(&mut candidate)?;
        candidate
            .archived_workspaces
            .retain(|id| candidate.workspaces.contains_key(id));
        candidate
            .browser_links
            .retain(|id, _| candidate.workspaces.contains_key(id));
        candidate
            .workspace_naming
            .retain(|id, _| candidate.workspaces.contains_key(id));
        for (id, definition) in &candidate.workspaces {
            match self.workspaces.get(id) {
                None => {
                    // A re-registered ID must not revive a removed dialog's fence.
                    candidate
                        .workspace_naming
                        .entry(id.clone())
                        .or_insert_with(WorkspaceNaming::user)
                        .revision = revision;
                }
                Some(previous) if previous.name != definition.name => {
                    // Internal name mutations must close auto naming as well.
                    // The name-only CAS below supplies its own explicit stamp.
                    let old = &self.workspace_naming[id];
                    if candidate.workspace_naming.get(id) == Some(old) {
                        let mut naming = WorkspaceNaming::user();
                        naming.revision = old
                            .revision
                            .checked_add(1)
                            .ok_or(BackendStateError::RevisionExhausted)?;
                        candidate.workspace_naming.insert(id.clone(), naming);
                    }
                }
                Some(_) => {}
            }
        }
        // Whole-workspace updates/removals cannot leave detached agent bindings.
        let sessions: HashSet<_> = candidate
            .workspaces
            .values()
            .flat_map(|workspace| workspace.session_ids.iter().cloned())
            .collect();
        candidate
            .session_agents
            .retain(|session, _| sessions.contains(session));
        candidate
            .session_bindings
            .retain(|session, _| sessions.contains(session));
        candidate
            .session_epochs
            .retain(|session, _| sessions.contains(session));
        candidate
            .open_sessions
            .retain(|session| sessions.contains(session));
        for session in &sessions {
            if self.session_owner(session) != candidate.session_owner(session)
                || self.session_agents.get(session) != candidate.session_agents.get(session)
            {
                candidate.session_epochs.insert(session.clone(), revision);
            } else {
                match self.session_epochs.get(session) {
                    Some(epoch) => {
                        candidate.session_epochs.insert(session.clone(), *epoch);
                    }
                    None => {
                        candidate.session_epochs.remove(session);
                    }
                }
            }
        }
        for (session, binding) in &self.session_bindings {
            if sessions.contains(session)
                && candidate.session_bindings.get(session) != Some(binding)
            {
                return Err(BackendStateError::ConflictingSessionBinding);
            }
        }
        candidate
            .session_titles
            .retain(|id, _| candidate.session_epochs.contains_key(id));
        candidate.session_auto_names.retain(|id, _| {
            candidate.session_epochs.contains_key(id)
                && self
                    .session_epochs
                    .get(id)
                    .is_none_or(|old| candidate.session_epochs.get(id) == Some(old))
        });
        candidate.session_composer.retain(|id, _| {
            candidate.session_epochs.contains_key(id)
                && candidate.session_epochs.get(id) == self.session_epochs.get(id)
        });
        // A read cursor belongs to one membership incarnation and native
        // binding; never let an old cursor attach to a re-admitted session.
        candidate.session_read_cursors.retain(|session, cursor| {
            candidate.session_epochs.get(session) == Some(&cursor.source_epoch)
                && candidate
                    .session_bindings
                    .get(session)
                    .is_some_and(|binding| {
                        binding.native.session_id == cursor.native_session
                            && binding.workspace_id == cursor.session.workspace.workspace
                    })
        });
        candidate
            .project_agents
            .retain(|project, _| candidate.projects.contains_key(project));
        // Unresolved originals are immutable historical correlation, even if a
        // later explicit registry mutation removes their live resources.
        if !candidate.provisioning.starts_with(&self.provisioning)
            || !candidate
                .provisioning_dispatch
                .starts_with(&self.provisioning_dispatch)
            || !candidate
                .provisioning_native_acks
                .starts_with(&self.provisioning_native_acks)
        {
            return Err(BackendStateError::ConflictingProvisioning);
        }
        candidate.revision = revision;
        candidate.validate()?;
        *self = candidate;
        Ok(result)
    }

    /// Register a project root. Workspaces are registered separately through
    /// the guided creation page, so registration writes no implicit row.
    pub fn register_project(
        &mut self,
        mut project: ProjectMetadata,
    ) -> Result<(), BackendStateError> {
        self.mutate(|candidate| candidate.register_project_inner(&mut project))
    }

    pub fn update_project(
        &mut self,
        project_id: &ProjectId,
        display_name: String,
        description: Option<String>,
    ) -> Result<(), BackendStateError> {
        self.mutate(|candidate| {
            candidate.update_project_inner(project_id, display_name, description)
        })
    }

    /// Project names use the captured registry revision for compare-and-set.
    pub fn rename_project(
        &mut self,
        id: &ProjectId,
        expected_generation: &str,
        expected_revision: u64,
        name: String,
    ) -> Result<String, BackendStateError> {
        if self.generation != expected_generation {
            return Err(BackendStateError::StaleRegistryGeneration);
        }
        if self.revision != expected_revision {
            return Err(BackendStateError::StaleRegistryRevision);
        }
        let name = crate::persistence::validation::normalized_name(name)
            .ok_or(BackendStateError::InvalidProject)?;
        self.mutate(|candidate| {
            let project = candidate
                .projects
                .get_mut(id)
                .ok_or(BackendStateError::MissingProject)?;
            project.display_name = name.clone();
            Ok(name)
        })
    }

    /// Host display metadata, never an OS setting or a backend identity.
    pub fn set_host_name(
        &mut self,
        expected_generation: &str,
        expected_revision: u64,
        name: String,
    ) -> Result<(), BackendStateError> {
        self.check_catalog_version(expected_generation, expected_revision)?;
        let name = name.trim();
        if !valid_text(name, 255) {
            return Err(BackendStateError::InvalidHostName);
        }
        if self.host_name.as_deref() == Some(name) {
            return Ok(());
        }
        self.mutate(|candidate| {
            candidate.host_name = Some(name.to_owned());
            Ok(())
        })
    }

    fn check_catalog_version(
        &self,
        generation: &str,
        revision: u64,
    ) -> Result<(), BackendStateError> {
        if self.generation != generation {
            return Err(BackendStateError::StaleRegistryGeneration);
        }
        if self.revision != revision {
            return Err(BackendStateError::StaleRegistryRevision);
        }
        Ok(())
    }

    /// Change catalog visibility without touching workspaces, membership or files.
    pub fn set_project_archived(
        &mut self,
        id: &ProjectId,
        expected_generation: &str,
        expected_revision: u64,
        archived: bool,
    ) -> Result<(), BackendStateError> {
        self.check_catalog_version(expected_generation, expected_revision)?;
        if !self.projects.contains_key(id) {
            return Err(BackendStateError::MissingProject);
        }
        if self.archived_projects.contains(id) == archived {
            return Ok(());
        }
        self.mutate(|candidate| {
            if archived {
                candidate.archived_projects.insert(id.clone());
            } else {
                candidate.archived_projects.remove(id);
            }
            Ok(())
        })
    }

    pub(crate) fn require_active_project(&self, id: &ProjectId) -> Result<(), BackendStateError> {
        if self.archived_projects.contains(id) {
            Err(BackendStateError::ProjectArchived)
        } else {
            Ok(())
        }
    }

    pub fn remove_project(&mut self, id: &ProjectId) -> Result<(), BackendStateError> {
        self.mutate(|candidate| {
            if candidate.workspaces.values().any(|w| &w.project_id == id) {
                return Err(BackendStateError::ProjectHasWorkspaces);
            }
            if candidate.projects.remove(id).is_none() {
                return Err(BackendStateError::InvalidProject);
            }
            candidate.archived_projects.remove(id);
            Ok(())
        })
    }

    pub fn register_workspace(
        &mut self,
        definition: WorkspaceDefinition,
    ) -> Result<(), BackendStateError> {
        self.register_workspace_with_naming(definition, false)
    }

    pub fn register_workspace_with_naming(
        &mut self,
        definition: WorkspaceDefinition,
        placeholder_name: bool,
    ) -> Result<(), BackendStateError> {
        self.mutate(|candidate| {
            if candidate.workspaces.contains_key(&definition.id) {
                return Err(BackendStateError::DuplicateWorkspace);
            }
            candidate.require_active_project(&definition.project_id)?;
            candidate.validate_definition(&definition)?;
            if placeholder_name {
                candidate.workspace_naming.insert(
                    definition.id.clone(),
                    WorkspaceNaming {
                        provenance: WorkspaceNameProvenance::Placeholder,
                        revision: 0,
                        auto_name_settled: false,
                    },
                );
            }
            candidate
                .workspaces
                .insert(definition.id.clone(), definition);
            Ok(())
        })
    }

    pub fn update_workspace(
        &mut self,
        definition: WorkspaceDefinition,
    ) -> Result<(), BackendStateError> {
        self.mutate(|candidate| {
            let current = candidate
                .workspaces
                .get(&definition.id)
                .ok_or(BackendStateError::MissingWorkspace)?;
            if current.checkout != definition.checkout
                || (current.checkout.is_some() && current.project_id != definition.project_id)
            {
                return Err(BackendStateError::InvalidWorkspace);
            }
            if current.name != definition.name {
                return Err(BackendStateError::NameMutationRequiresCas);
            }
            if current.project_id != definition.project_id
                || definition
                    .session_ids
                    .iter()
                    .any(|id| !current.session_ids.contains(id))
            {
                candidate.require_active_project(&definition.project_id)?;
            }
            candidate.workspaces.remove(&definition.id);
            candidate.validate_definition(&definition)?;
            candidate
                .workspaces
                .insert(definition.id.clone(), definition);
            Ok(())
        })
    }

    /// Compare only the naming revision, so concurrent session admission survives.
    /// Even submitting the same name is explicit user intent and settles auto naming.
    pub fn rename_workspace(
        &mut self,
        id: &WorkspaceId,
        expected_revision: u64,
        name: String,
    ) -> Result<WorkspaceNaming, BackendStateError> {
        self.mutate(|candidate| {
            let naming = candidate
                .workspace_naming
                .get_mut(id)
                .ok_or(BackendStateError::MissingWorkspace)?;
            if naming.revision != expected_revision {
                return Err(BackendStateError::StaleNamingRevision);
            }
            let revision = naming
                .revision
                .checked_add(1)
                .ok_or(BackendStateError::RevisionExhausted)?;
            *naming = WorkspaceNaming {
                revision,
                ..WorkspaceNaming::user()
            };
            candidate
                .workspaces
                .get_mut(id)
                .ok_or(BackendStateError::MissingWorkspace)?
                .name = name;
            Ok(naming.clone())
        })
    }

    pub fn remove_workspace(&mut self, id: &WorkspaceId) -> Result<(), BackendStateError> {
        self.mutate(|candidate| {
            if candidate.workspaces.remove(id).is_none() {
                return Err(BackendStateError::MissingWorkspace);
            }
            Ok(())
        })
    }

    pub fn assign_session(
        &mut self,
        id: &WorkspaceId,
        session: SessionId,
    ) -> Result<(), BackendStateError> {
        let workspace = self
            .workspaces
            .get(id)
            .ok_or(BackendStateError::MissingWorkspace)?;
        self.require_active_project(&workspace.project_id)?;
        self.retain_native_session_member(id, session)
    }

    /// Existing native sessions may be retained after archive. Bypass the project
    /// gate only when admission also commits the exact native identity.
    pub(crate) fn retain_native_session_member(
        &mut self,
        id: &WorkspaceId,
        session: SessionId,
    ) -> Result<(), BackendStateError> {
        self.mutate(|candidate| {
            if !valid_session_identity(&session) {
                return Err(BackendStateError::InvalidSessionId);
            }
            if candidate.session_owner(&session).is_some() {
                return Err(BackendStateError::DuplicateSessionOwner);
            }
            let workspace = candidate
                .workspaces
                .get_mut(id)
                .ok_or(BackendStateError::MissingWorkspace)?;
            if workspace.session_ids.len() >= MAX_SESSIONS_PER_WORKSPACE {
                return Err(BackendStateError::TooManySessions);
            }
            let agent = candidate.project_agents.get(&workspace.project_id).cloned();
            workspace.session_ids.push(session.clone());
            if let Some(agent) = agent {
                candidate.session_agents.insert(session, agent);
            }
            Ok(())
        })
    }

    /// The owning workspace of a session, independent of any open tab.
    pub fn session_owner(&self, id: &SessionId) -> Option<&WorkspaceId> {
        self.workspaces
            .iter()
            .find_map(|(key, w)| w.session_ids.contains(id).then_some(key))
    }

    /// Look up the registered project for a workspace root, matching the
    /// canonical persisted identity used by the v3 reader.
    pub fn workspace_for_root(&self, root: &Path) -> Option<&WorkspaceDefinition> {
        let project = ProjectId::from_persisted_path(root).ok()?;
        self.workspaces
            .values()
            .find(|definition| definition.project_id == project)
    }

    fn validate_definition(
        &self,
        definition: &WorkspaceDefinition,
    ) -> Result<(), BackendStateError> {
        if definition.id.as_str().is_empty() {
            return Err(BackendStateError::InvalidWorkspace);
        }
        if !self.projects.contains_key(&definition.project_id) {
            return Err(BackendStateError::InvalidProject);
        }
        if !valid_text(&definition.name, MAX_NAME_BYTES) {
            return Err(BackendStateError::InvalidWorkspace);
        }
        if definition.session_ids.len() > MAX_SESSIONS_PER_WORKSPACE {
            return Err(BackendStateError::TooManySessions);
        }
        Ok(())
    }

    fn register_project_inner(
        &mut self,
        project: &mut ProjectMetadata,
    ) -> Result<(), BackendStateError> {
        if self.projects.contains_key(&project.id) {
            return self.require_active_project(&project.id);
        }
        project.display_name = crate::persistence::validation::normalized_name(std::mem::take(
            &mut project.display_name,
        ))
        .ok_or(BackendStateError::InvalidProject)?;
        if self.projects.len() >= MAX_PROJECTS {
            return Err(BackendStateError::TooManyWorkspaces);
        }
        if !valid_project_root(project.id.as_path()) {
            return Err(BackendStateError::InvalidProject);
        }
        self.projects.insert(project.id.clone(), project.clone());
        Ok(())
    }

    fn update_project_inner(
        &mut self,
        id: &ProjectId,
        display_name: String,
        description: Option<String>,
    ) -> Result<(), BackendStateError> {
        let display_name = crate::persistence::validation::normalized_name(display_name)
            .ok_or(BackendStateError::InvalidProject)?;
        if description.as_ref().is_some_and(|value| {
            value.len() > MAX_DESCRIPTION_BYTES || value.chars().any(char::is_control)
        }) {
            return Err(BackendStateError::InvalidProject);
        }
        let project = self
            .projects
            .get_mut(id)
            .ok_or(BackendStateError::InvalidProject)?;
        project.display_name = display_name;
        project.description = description;
        Ok(())
    }
}

/// A read cursor is valid only for the exact membership incarnation and native
/// binding that produced it.
fn valid_session_title(title: &str) -> bool {
    !title.trim().is_empty() && title.len() <= 256 && !title.chars().any(char::is_control)
}

fn validate_session_read_cursor(
    state: &BackendState,
    session: &SessionId,
    cursor: &MessageKey,
) -> Result<(), BackendStateError> {
    let epoch_valid =
        cursor.source_epoch != 0 && state.session_epochs.get(session) == Some(&cursor.source_epoch);
    let binding_valid = state.session_bindings.get(session).is_some_and(|binding| {
        binding.native.session_id == cursor.native_session
            && binding.workspace_id == cursor.session.workspace.workspace
    });
    if cursor.session.session != *session
        || cursor.session.workspace.backend != state.backend_id
        || !epoch_valid
        || !binding_valid
        || !morino_api::is_valid_entry_id(&cursor.entry_id)
    {
        return Err(BackendStateError::InvalidSessionReadCursor);
    }
    Ok(())
}

fn validate_session_read_cursors(state: &BackendState) -> Result<(), BackendStateError> {
    for (session, cursor) in &state.session_read_cursors {
        validate_session_read_cursor(state, session, cursor)?;
    }
    Ok(())
}

/// Native bindings cannot create membership or broaden workspace authority.
fn validate_session_bindings(state: &BackendState) -> Result<(), BackendStateError> {
    use morino_agent_protocol::NativeSessionRef;

    let valid_path = |path: &Path| {
        path.is_absolute()
            && !path.as_os_str().as_encoded_bytes().contains(&0)
            && !path.components().any(|part| {
                matches!(
                    part,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )
            })
    };
    let mut natives = HashSet::new();
    for (local, binding) in &state.session_bindings {
        let native = &binding.native;
        let locator_valid = match &native.locator {
            NativeSessionRef::File { path } => valid_path(path),
            NativeSessionRef::Opaque { namespace, value } => {
                valid_text(namespace, 128) && valid_text(value, 16 * 1024)
            }
        };
        if local != &binding.session_id
            || state.session_owner(local) != Some(&binding.workspace_id)
            || state.session_agents.get(local).map(String::as_str) != Some(binding.agent.as_str())
            || !valid_session_identity(&native.session_id)
            || !locator_valid
            || native
                .authority
                .as_deref()
                .is_some_and(|path| !valid_path(path))
        {
            return Err(BackendStateError::InvalidSessionBinding);
        }
        if !natives.insert((binding.agent.clone(), native.session_id.clone())) {
            return Err(BackendStateError::ConflictingSessionBinding);
        }
    }
    Ok(())
}

impl RegistryView for BackendState {
    fn backend_id(&self) -> &BackendId {
        &self.backend_id
    }

    fn projects(&self) -> &HashMap<ProjectId, ProjectMetadata> {
        &self.projects
    }

    fn workspaces(&self) -> &HashMap<WorkspaceId, WorkspaceDefinition> {
        &self.workspaces
    }
}

impl BackendState {
    pub fn to_registry_projection(&self) -> RegistryProjection {
        let mut projection =
            RegistryProjection::new(self.generation.clone(), self.backend_id.clone());
        projection.revision = self.revision;
        projection.projects = self.projects.clone();
        projection.workspaces = self.workspaces.clone();
        projection.session_epochs = self.session_epochs.clone();
        projection
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BackendStateError {
    RevisionExhausted,
    InvalidProvisioning,
    ConflictingProvisioning,
    ProvisioningCapacity,
    UnsupportedVersion(u32),
    InvalidGeneration,
    TooManyWorkspaces,
    TooManySessions,
    InvalidProject,
    InvalidHostName,
    InvalidSessionTitle,
    InvalidWorkspace,
    InvalidWorkspaceNaming,
    InvalidBrowserLinks,
    StaleNamingRevision,
    StaleRegistryGeneration,
    StaleRegistryRevision,
    NameMutationRequiresCas,
    InvalidSessionId,
    DuplicateWorkspace,
    DuplicateSessionOwner,
    InvalidSessionBinding,
    ConflictingSessionBinding,
    InvalidSessionReadCursor,
    SessionReadCursorMismatch,
    ProjectHasWorkspaces,
    ProjectArchived,
    MissingProject,
    MissingWorkspace,
    WorkspaceIdentityMismatch,
    WorkspaceRootMismatch,
}

impl Display for BackendStateError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl Error for BackendStateError {}
