//! Paged-history catalog captured for one durable session owner.
//!
//! A captured catalog freezes the owner and the workspace registry epoch at
//! creation time, so history paging and saved-source admission can reject a source
//! that no longer matches the captured session ownership.
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use octarium_agent_protocol::{
    AgentCatalog, AgentCatalogError, AgentKey, AgentLaunchRequest, CapturedHistory, ModelCatalog,
    NativeSessionIdentity, NativeSessionRef, SavedOpening, SavedSession, SavedSessionBinding,
};
use octarium_api::ErrorCode;
use octarium_domain::{SessionId, workspace::ProjectId};
use octarium_sync::PoisonExt;

use super::AgentDirectory;

impl AgentDirectory {
    pub fn bound_catalog(
        &self,
        id: &SessionId,
    ) -> Result<Arc<dyn AgentCatalog>, AgentCatalogError> {
        let key = self.key(id).map_err(|error| AgentCatalogError::Denied {
            detail: error.to_string(),
        })?;
        let epoch = self
            .scope
            .as_ref()
            .map(|(registry, _)| {
                registry
                    .capture_current_authority()
                    .map(|authority| {
                        (
                            id.clone(),
                            authority.session_epochs.get(id).copied().unwrap_or(0),
                        )
                    })
                    .map_err(|error| AgentCatalogError::Denied {
                        detail: error.to_string(),
                    })
            })
            .transpose()?;
        Ok(Arc::new(DirectoryCatalog(
            self.clone(),
            Some(key),
            epoch,
            None,
        )))
    }
    /// Capture the exact native owner without blocking the service coordinator.
    pub fn history_catalog(
        &self,
        id: &SessionId,
    ) -> Result<(Arc<dyn AgentCatalog>, NativeSessionIdentity), AgentCatalogError> {
        let (epoch, binding, project, root) = self.history_binding(id)?;
        let catalog = DirectoryCatalog(
            self.clone(),
            Some(binding.agent),
            Some((id.clone(), epoch)),
            Some((project, root)),
        );
        Ok((Arc::new(catalog), binding.native))
    }

    fn history_binding(
        &self,
        id: &SessionId,
    ) -> Result<
        (
            u64,
            octarium_store::persistence::SessionBinding,
            ProjectId,
            std::path::PathBuf,
        ),
        AgentCatalogError,
    > {
        let (registry, workspace) = self.scope.as_ref().ok_or(AgentCatalogError::Unsupported)?;
        registry
            .try_history_binding(&workspace.workspace, id)
            .map_err(|error| match error.code {
                ErrorCode::Busy => AgentCatalogError::RegistryBusy,
                _ => AgentCatalogError::Io {
                    detail: error.detail,
                },
            })?
            .ok_or_else(history_scope_changed)
    }

    pub fn composite_catalog(&self) -> Arc<dyn AgentCatalog> {
        Arc::new(DirectoryCatalog(self.clone(), None, None, None))
    }
}

fn history_scope_changed() -> AgentCatalogError {
    AgentCatalogError::Conflict {
        detail: "History source no longer matches captured session ownership".into(),
    }
}

struct DirectoryCatalog(
    AgentDirectory,
    Option<AgentKey>,
    Option<(SessionId, u64)>,
    Option<(ProjectId, std::path::PathBuf)>,
);
impl DirectoryCatalog {
    fn validate_history_workspace(&self, workspace: &Path) -> Result<(), AgentCatalogError> {
        if self
            .3
            .as_ref()
            .is_some_and(|(_, root)| root.as_path() != workspace)
        {
            return Err(history_scope_changed());
        }
        Ok(())
    }
}
impl AgentCatalog for DirectoryCatalog {
    fn open_history_pages(
        &self,
        workspace: &Path,
        identity: &NativeSessionIdentity,
        limits: octarium_agent_protocol::HistoryOpenLimits,
    ) -> Result<
        Box<dyn octarium_agent_protocol::HistoryPageSource>,
        octarium_agent_protocol::HistoryPageError,
    > {
        self.validate_history_identity(identity)?;
        let owner = self.1.as_ref().ok_or(AgentCatalogError::Unsupported)?;
        let catalog = self
            .0
            .registry
            .catalog(owner)
            .map_err(|error| error.as_catalog_error())?;
        catalog.validate_identity(identity)?;
        self.validate_history_workspace(workspace)?;
        catalog.open_history_pages(workspace, identity, limits)
    }
    fn supports_history_index(&self) -> bool {
        self.1.as_ref().is_some_and(|owner| {
            self.0
                .registry
                .catalog(owner)
                .is_ok_and(|catalog| catalog.supports_history_index())
        })
    }
    fn open_history_index(
        &self,
        workspace: &Path,
        identity: &NativeSessionIdentity,
        limits: octarium_agent_protocol::HistoryIndexLimits,
    ) -> Result<
        Box<dyn octarium_agent_protocol::HistoryPageSource>,
        octarium_agent_protocol::HistoryPageError,
    > {
        self.validate_history_identity(identity)?;
        let owner = self.1.as_ref().ok_or(AgentCatalogError::Unsupported)?;
        let catalog = self
            .0
            .registry
            .catalog(owner)
            .map_err(|error| error.as_catalog_error())?;
        catalog.validate_identity(identity)?;
        self.validate_history_workspace(workspace)?;
        catalog.open_history_index(workspace, identity, limits)
    }
    fn validate_history_identity(
        &self,
        identity: &NativeSessionIdentity,
    ) -> Result<(), AgentCatalogError> {
        // Only a catalog captured from an immutable session owner can route this
        // port. Never guess an adapter from an opaque native session ID.
        let owner = self.1.as_ref().ok_or(AgentCatalogError::Unsupported)?;
        let (local, epoch) = self.2.as_ref().ok_or(AgentCatalogError::Unsupported)?;
        let (current_epoch, binding, project, root) = self.0.history_binding(local)?;
        if current_epoch != *epoch
            || &binding.native != identity
            || &binding.agent != owner
            || self
                .3
                .as_ref()
                .is_some_and(|captured| captured != &(project, root))
        {
            return Err(history_scope_changed());
        }
        Ok(())
    }
    fn requires_runtime_history(&self, id: &SessionId) -> bool {
        self.0.catalog(id).is_ok_and(|catalog| {
            let native = self.0.native_identity(id);
            catalog.requires_runtime_history(
                native.as_ref().map_or(id, |identity| &identity.session_id),
            )
        })
    }
    fn resume_saved_on_open(&self, id: &SessionId) -> bool {
        self.0.native_identity(id).is_some_and(|native| {
            self.0
                .catalog(id)
                .is_ok_and(|catalog| catalog.resume_saved_on_open(&native.session_id))
        })
    }
    fn retained_history(
        &self,
        entries: &[octarium_domain::session::history::EntryMeta],
        leaf: Option<String>,
    ) -> Result<octarium_domain::session::history::HistoryBatch, AgentCatalogError> {
        // This catalog is captured from the immutable session owner. Never probe
        // other adapters or use the currently selected project agent to decode.
        self.0
            .registry
            .catalog(self.1.as_ref().ok_or(AgentCatalogError::Unsupported)?)
            .map_err(|error| error.as_catalog_error())?
            .retained_history(entries, leaf)
    }
    fn execution_source(
        &self,
        request: &AgentLaunchRequest,
    ) -> Result<Option<octarium_agent_protocol::catalog::ExecutionSource>, AgentCatalogError> {
        if request.fresh_membership_epoch.is_some() {
            if self.0.scope.is_none()
                || request.resume.is_some()
                || self.0.native_identity(&request.session).is_some()
            {
                return Err(AgentCatalogError::Conflict {
                    detail: "Fresh launch cannot adopt a native execution source".into(),
                });
            }
            return Ok(None);
        }
        if self.0.scope.is_none() && self.0.registry.len() > 1 && request.resume.is_some() {
            return Err(AgentCatalogError::Denied {
                detail: "Saved execution admission requires a workspace-scoped agent directory"
                    .into(),
            });
        }
        let mut native_request = request.clone();
        if let Some(native) = self.0.native_identity(&request.session) {
            self.0
                .catalog(&request.session)?
                .validate_identity(&native)?;
            if request
                .resume
                .as_ref()
                .is_some_and(|locator| locator != &native.locator)
            {
                return Err(AgentCatalogError::Conflict {
                    detail: "Native locator conflicts with session binding".into(),
                });
            }
            native_request.session = native.session_id;
            native_request.resume = Some(native.locator);
        } else if request.resume.is_some() {
            native_request.session = self.0.native_id(&request.session)?;
        } else {
            return Ok(None);
        }
        self.0
            .catalog(&request.session)?
            .execution_source(&native_request)
    }
    fn execution_file(
        &self,
        workspace: &Path,
        storage: &Path,
        expected: &SessionId,
        explicit: Option<&Path>,
    ) -> Result<Option<PathBuf>, AgentCatalogError> {
        if self.0.scope.is_none() && self.0.registry.len() > 1 {
            return Err(AgentCatalogError::Unsupported);
        }
        let bound = self.0.native_identity(expected);
        let explicit = bound
            .as_ref()
            .and_then(|native| native.locator.as_file())
            .or(explicit);
        if explicit.is_none() && bound.is_none() {
            return Ok(None);
        }
        self.0.catalog(expected)?.execution_file(
            workspace,
            storage,
            &self.0.native_id(expected)?,
            explicit,
        )
    }
    fn source_identity_for(
        &self,
        expected: &SessionId,
        prefix: &[u8],
    ) -> Result<octarium_agent_protocol::catalog::SavedSourceIdentity, AgentCatalogError> {
        if self.0.scope.is_none() && self.0.registry.len() > 1 {
            return Err(AgentCatalogError::Unsupported);
        }
        let identity = self
            .0
            .catalog(expected)?
            .source_identity_for(&self.0.native_id(expected)?, prefix)?;
        if identity.session != self.0.native_id(expected)? {
            return Err(AgentCatalogError::Conflict {
                detail: "Native source identity changed".into(),
            });
        }
        Ok(octarium_agent_protocol::catalog::SavedSourceIdentity {
            session: expected.clone(),
            ..identity
        })
    }
    fn storage_root(&self, workspace: &Path) -> Result<PathBuf, AgentCatalogError> {
        self.0
            .registry
            .catalog(self.1.as_ref().unwrap_or(&self.0.default_agent))
            .map_err(|e| e.as_catalog_error())?
            .storage_root(workspace)
    }
    fn saved_sessions(
        &self,
        workspace: &Path,
        storage: &Path,
    ) -> Result<Vec<SavedSession>, AgentCatalogError> {
        // Resolve every agent's catalog and storage authority in registry order
        // first. Listing is the slow part - an ACP catalog spawns its server and
        // initializes it - so listings run concurrently and the merge below
        // stays ordered, including first-error order.
        let mut listings = Vec::with_capacity(self.0.registry.len());
        for key in self.0.registry.keys() {
            let catalog = self
                .0
                .registry
                .catalog(key)
                .map_err(|e| e.as_catalog_error())?;
            let root = match &self.0.storage_override {
                Some(_) => storage.to_path_buf(),
                None => catalog.storage_root(workspace)?,
            };
            listings.push(((*key).clone(), catalog, root));
        }
        let results = std::thread::scope(|scope| {
            let handles: Vec<_> = listings
                .iter()
                .map(|(_, catalog, root)| {
                    let catalog = catalog.clone();
                    let root = root.clone();
                    scope.spawn(move || catalog.saved_sessions(workspace, &root))
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle.join().unwrap_or_else(|_| {
                        Err(AgentCatalogError::Denied {
                            detail: "agent discovery worker panicked".into(),
                        })
                    })
                })
                .collect::<Vec<_>>()
        });
        let mut sessions = vec![];
        let mut ids = std::collections::HashSet::new();
        for ((key, catalog, _), result) in listings.iter().zip(results) {
            for mut saved in result? {
                let native = catalog.saved_identity(&saved)?;
                catalog.validate_identity(&native)?;
                let persisted = self.0.scope.as_ref().and_then(|(registry, _)| {
                    registry.find_native_binding(key, &native.session_id)
                });
                if let Some(binding) = &persisted
                    && self
                        .0
                        .scope
                        .as_ref()
                        .is_some_and(|(_, scope)| binding.workspace_id != scope.workspace)
                {
                    continue;
                }
                if !ids.insert((key.clone(), native.session_id.clone())) {
                    return Err(AgentCatalogError::Conflict {
                        detail: "Duplicate native identity in discovery".into(),
                    });
                }
                if persisted
                    .as_ref()
                    .is_some_and(|binding| binding.native != native)
                {
                    return Err(AgentCatalogError::Conflict {
                        detail: "Native locator changed during discovery".into(),
                    });
                }
                let confirmed = self.0.native_bindings.lock_or_recover();
                let local = persisted
                    .map(|binding| binding.session_id)
                    .or_else(|| {
                        confirmed
                            .iter()
                            .find(|(_, (agent, value))| agent == key && value == &native)
                            .map(|(id, _)| id.clone())
                    })
                    .unwrap_or_else(SessionId::new_provisional);
                saved.binding = Some(octarium_agent_protocol::catalog::SavedSessionBinding {
                    agent: key.clone(),
                    native,
                });
                saved.summary.id = local;
                sessions.push(saved);
            }
        }
        Ok(sessions)
    }
    fn admit_sessions(
        &self,
        sessions: Vec<SavedSession>,
    ) -> Result<Vec<SavedSession>, AgentCatalogError> {
        let candidates = sessions
            .iter()
            .map(|saved| {
                let binding =
                    saved
                        .binding
                        .as_ref()
                        .ok_or_else(|| AgentCatalogError::Conflict {
                            detail: "Discovery provenance was lost".into(),
                        })?;
                self.0
                    .registry
                    .catalog(&binding.agent)
                    .map_err(|error| error.as_catalog_error())?
                    .validate_identity(&binding.native)?;
                if saved.native != binding.native.locator {
                    return Err(AgentCatalogError::Conflict {
                        detail: "Discovery locator changed".into(),
                    });
                }
                Ok((
                    saved.summary.id.clone(),
                    binding.agent.clone(),
                    binding.native.clone(),
                ))
            })
            .collect::<Result<Vec<_>, AgentCatalogError>>()?;
        let mut memory = self
            .0
            .scope
            .is_none()
            .then(|| self.0.native_bindings.lock_or_recover());
        let locals = if let Some((registry, scope)) = &self.0.scope {
            registry
                .admit_native_sessions(&scope.workspace, candidates.clone())
                .map_err(|error| AgentCatalogError::Conflict {
                    detail: error.to_string(),
                })?
        } else {
            let mut proposed = memory.as_deref().expect("unscoped bindings").clone();
            let mut seen = std::collections::HashSet::new();
            let mut locals = Vec::with_capacity(candidates.len());
            for (id, agent, native) in &candidates {
                if !seen.insert((agent.clone(), native.session_id.clone())) {
                    return Err(AgentCatalogError::Conflict {
                        detail: "Duplicate native identity in discovery admission".into(),
                    });
                }
                let existing = proposed.iter().find(|(_, (key, value))| {
                    key == agent && value.session_id == native.session_id
                });
                let local = match existing {
                    Some((local, (_, old))) if old == native && local == id => local.clone(),
                    Some(_) => {
                        return Err(AgentCatalogError::Conflict {
                            detail: "Native locator changed during admission".into(),
                        });
                    }
                    None => id.clone(),
                };
                if proposed
                    .get(&local)
                    .is_some_and(|old| old != &(agent.clone(), native.clone()))
                {
                    return Err(AgentCatalogError::Conflict {
                        detail: "Local session binding changed during admission".into(),
                    });
                }
                proposed.insert(local.clone(), (agent.clone(), native.clone()));
                locals.push(local);
            }
            **memory.as_mut().expect("unscoped bindings") = proposed;
            locals
        };
        let unscoped = memory.is_some();
        drop(memory);
        let mut accepted = Vec::with_capacity(sessions.len());
        for ((mut saved, local), (_, agent, native)) in
            sessions.into_iter().zip(locals).zip(candidates)
        {
            saved.summary.id = local.clone();
            self.0
                .bindings
                .lock_or_recover()
                .insert(local.clone(), agent.clone());
            if !unscoped {
                self.0
                    .native_bindings
                    .lock_or_recover()
                    .insert(local, (agent, native));
            }
            accepted.push(saved);
        }
        Ok(accepted)
    }
    fn confirmed_identity(&self, id: &SessionId) -> Option<NativeSessionIdentity> {
        self.0.native_identity(id)
    }
    fn open_saved(
        &self,
        workspace: &Path,
        id: &SessionId,
        native: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError> {
        let catalog = self.0.catalog(id)?;
        let bound = self.0.native_identity(id);
        if let Some(identity) = &bound {
            catalog.validate_identity(identity)?;
            if &identity.locator != native {
                return Err(AgentCatalogError::Conflict {
                    detail: "Saved source differs from confirmed native binding".into(),
                });
            }
        }
        let mut opened = if bound.is_none() && self.0.scope.is_some() {
            // An explicit legacy file is evidence of a native identity, never
            // evidence of local ownership. Admission remains fenced by the
            // original retained session and membership epoch below.
            use std::io::Read as _;
            let path = native
                .as_file()
                .filter(|path| path.is_absolute())
                .ok_or(AgentCatalogError::Unsupported)?;
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.custom_flags(libc::O_NONBLOCK);
            }
            let mut file = options.open(path).map_err(|error| AgentCatalogError::Io {
                detail: error.to_string(),
            })?;
            if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
                return Err(AgentCatalogError::Corrupt {
                    detail: "Saved source is not a regular file".into(),
                });
            }
            let mut bytes = Vec::new();
            (&mut file)
                .take(16 * 1024 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map_err(|error| AgentCatalogError::Io {
                    detail: error.to_string(),
                })?;
            let prefix = bytes
                .split(|byte| *byte == b'\n')
                .next()
                .unwrap_or_default();
            if bytes.len() > 16 * 1024 * 1024 || prefix.len() > 8192 {
                return Err(AgentCatalogError::Corrupt {
                    detail: "Saved source exceeds capture bound".into(),
                });
            }
            let source = catalog.source_identity(prefix)?;
            let captured = catalog.read_captured(workspace, &source.session, native, &bytes)?;
            let identity = NativeSessionIdentity::new(source.session, native.clone());
            catalog.validate_identity(&identity)?;
            SavedOpening {
                session: id.clone(),
                native: native.clone(),
                history: captured.history,
                binding: Some(SavedSessionBinding {
                    agent: self.0.key(id).map_err(|error| AgentCatalogError::Denied {
                        detail: error.to_string(),
                    })?,
                    native: identity,
                }),
            }
        } else {
            catalog.open_saved(workspace, &self.0.native_id(id)?, native)?
        };
        opened.session = id.clone();
        Ok(opened)
    }
    fn admit_opening(&self, opening: SavedOpening) -> Result<SavedOpening, AgentCatalogError> {
        if let Some(binding) = &opening.binding {
            let key = self
                .0
                .key(&opening.session)
                .map_err(|error| AgentCatalogError::Denied {
                    detail: error.to_string(),
                })?;
            if binding.agent != key || binding.native.locator != opening.native {
                return Err(AgentCatalogError::Conflict {
                    detail: "Saved opening provenance changed".into(),
                });
            }
            let epoch = self
                .2
                .as_ref()
                .filter(|(id, _)| id == &opening.session)
                .map(|(_, epoch)| *epoch)
                .ok_or_else(|| AgentCatalogError::Conflict {
                    detail: "Saved opening has no captured membership authority".into(),
                })?;
            self.0
                .confirm_native(&opening.session, &key, binding.native.clone(), Some(epoch))
                .map_err(|error| AgentCatalogError::Conflict {
                    detail: error.to_string(),
                })?;
        }
        Ok(opening)
    }
    fn model_catalog(&self, workspace: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        self.0
            .registry
            .catalog(self.1.as_ref().unwrap_or(&self.0.default_agent))
            .map_err(|e| e.as_catalog_error())?
            .model_catalog(workspace)
    }
    fn read_captured(
        &self,
        workspace: &Path,
        id: &SessionId,
        native: &NativeSessionRef,
        bytes: &[u8],
    ) -> Result<CapturedHistory, AgentCatalogError> {
        let catalog = self.0.catalog(id)?;
        if let Some(identity) = self.0.native_identity(id) {
            catalog.validate_identity(&identity)?;
            if &identity.locator != native {
                return Err(AgentCatalogError::Conflict {
                    detail: "Captured source differs from confirmed native binding".into(),
                });
            }
        }
        catalog.read_captured(workspace, &self.0.native_id(id)?, native, bytes)
    }
    fn native_ref(&self, workspace: &Path, path: &Path) -> Option<NativeSessionRef> {
        if let Some(key) = &self.1 {
            return self
                .0
                .registry
                .catalog(key)
                .ok()?
                .native_ref(workspace, path);
        }
        let mut found = None;
        for key in self.0.registry.keys() {
            if let Some(native) = self
                .0
                .registry
                .catalog(key)
                .ok()?
                .native_ref(workspace, path)
            {
                if found.is_some() {
                    return None;
                }
                found = Some(native);
            }
        }
        found
    }
}
