use std::{
    fmt,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result};
use octarium_client_store::dock::{ValidatedWorkspaceSnapshot, WorkspaceSnapshotAdapter};
use octarium_domain::workspace::{
    ProjectMetadata, WorkspaceDefinition, WorkspaceId, WorkspaceRestoreResolver,
};

use super::{
    schema::UiStateV3,
    validation::{MetadataLoadError, decode_metadata},
};

pub const MAX_METADATA_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveryKind {
    Legacy,
    Unsupported,
    Corrupt,
    InvalidRestore,
    ResolverMismatch,
}

impl RecoveryKind {
    fn label(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::Unsupported => "unsupported",
            Self::Corrupt => "corrupt",
            Self::InvalidRestore => "invalid-restore",
            Self::ResolverMismatch => "resolver-mismatch",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryDiagnostic {
    pub kind: RecoveryKind,
    pub message: String,
    pub quarantined_path: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct WorkspaceMetadataLoad {
    pub metadata: UiStateV3,
    pub diagnostic: Option<RecoveryDiagnostic>,
    /// True when the persisted document was replaced by a default, so the
    /// caller should write the recovered state back to disk.
    pub metadata_changed: bool,
}

/// Transactional restore result for the selected workspace.
///
/// The resolver is returned only after its identity matches the persisted
/// selection and that snapshot passes full live restore validation.
#[derive(Clone, Debug)]
pub enum SelectedWorkspaceRestore<R> {
    /// `active_workspace` is `None`; the resolver factory was not called.
    Unselected,
    /// The selected snapshot and the resolver returned for it both validated.
    Restored {
        resolver: R,
        snapshot: Box<ValidatedWorkspaceSnapshot>,
    },
    /// The selected root is temporarily unavailable. The structurally valid
    /// metadata remains intact and selected.
    Unavailable {
        workspace_id: WorkspaceId,
        error: String,
    },
    /// The factory returned a resolver for another workspace. No snapshot was
    /// live-validated and metadata remains intact.
    ResolverMismatch {
        selected_workspace: WorkspaceId,
        resolver_workspace: WorkspaceId,
    },
    /// A matching available resolver rejected the selected snapshot. The whole
    /// document was quarantined as `InvalidRestore` and reset to no workspace.
    InvalidRestore,
}

/// Document recovery plus selected-workspace restore as one transaction.
#[derive(Clone, Debug)]
pub struct WorkspaceRestoreLoad<R> {
    pub load: WorkspaceMetadataLoad,
    pub selected: SelectedWorkspaceRestore<R>,
}

impl fmt::Display for RecoveryDiagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)?;
        if let Some(path) = &self.quarantined_path {
            write!(formatter, " The original file is at {}", path.display())?;
        }
        Ok(())
    }
}

impl MetadataLoadError {
    fn recovery_kind(&self) -> RecoveryKind {
        match self {
            Self::LegacyVersion => RecoveryKind::Legacy,
            Self::UnsupportedVersion(_) => RecoveryKind::Unsupported,
            Self::Io(_) | Self::Corrupt(_) => RecoveryKind::Corrupt,
        }
    }
}

#[derive(Clone, Debug)]
pub struct UiMetadataStore {
    path: PathBuf,
    write_permitted: Arc<AtomicBool>,
    #[cfg(test)]
    save_delay: std::time::Duration,
}

impl UiMetadataStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            write_permitted: Arc::new(AtomicBool::new(true)),
            #[cfg(test)]
            save_delay: std::time::Duration::ZERO,
        }
    }

    pub fn default_path() -> PathBuf {
        octarium_paths::UserPaths::discover().metadata()
    }

    pub fn load(&self) -> Result<UiStateV3, MetadataLoadError> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(UiStateV3::default());
            }
            Err(error) => return Err(MetadataLoadError::Io(error)),
        };
        match file.metadata() {
            Ok(metadata) if metadata.len() > MAX_METADATA_BYTES as u64 => {
                return Err(MetadataLoadError::Corrupt(format!(
                    "document exceeds {MAX_METADATA_BYTES} bytes"
                )));
            }
            Ok(_) => {}
            Err(error) => return Err(MetadataLoadError::Io(error)),
        }
        let mut bytes = Vec::with_capacity(MAX_METADATA_BYTES.min(64 * 1024) + 1);
        file.take(MAX_METADATA_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(MetadataLoadError::Io)?;
        if bytes.len() > MAX_METADATA_BYTES {
            return Err(MetadataLoadError::Corrupt(format!(
                "document exceeds {MAX_METADATA_BYTES} bytes"
            )));
        }
        decode_metadata(&bytes)
    }

    pub fn load_or_recover(&self) -> (UiStateV3, Option<RecoveryDiagnostic>) {
        match self.load() {
            Ok(metadata) => (metadata, None),
            Err(error) => {
                let kind = error.recovery_kind();
                (
                    UiStateV3::default(),
                    Some(self.quarantine(
                        kind,
                        format!(
                            "GUI metadata was reset after detecting {} data: {error}.",
                            kind.label()
                        ),
                    )),
                )
            }
        }
    }

    /// Loads the document and restores only its selected workspace as one
    /// transaction.
    ///
    /// The factory receives the selected definition and its project and is never called for an
    /// unselected document. Returning an error is an availability outcome: the
    /// structurally valid metadata is preserved and not quarantined. A
    /// constructed resolver must report the same identity before it can
    /// validate the snapshot. Only a matching resolver that rejects live
    /// restore validation quarantines the document as `InvalidRestore`.
    pub fn load_workspace_with<R, E>(
        &self,
        resolver_for: impl FnOnce(&WorkspaceDefinition, &ProjectMetadata) -> Result<R, E>,
    ) -> WorkspaceRestoreLoad<R>
    where
        R: WorkspaceRestoreResolver,
        E: fmt::Display,
    {
        let (metadata, diagnostic) = self.load_or_recover();
        let load = WorkspaceMetadataLoad {
            metadata,
            metadata_changed: diagnostic.is_some(),
            diagnostic,
        };
        self.restore_from_load(load, resolver_for)
    }

    /// Transactional restore against a caller-supplied document instead of the
    /// on-disk legacy file.
    ///
    /// `resolve_startup_metadata` uses this after activating the split store: the
    /// activated `(backend-state-v1, client-state-v4)` pair is validated first,
    /// projected back into the legacy client view, and only then handed here. So
    /// hydration reads the activated owners, and the original `ui-metadata.json`
    /// stays the untouched rollback snapshot. `metadata_changed` and `diagnostic`
    /// are threaded through unchanged so the caller keeps the same recovery
    /// semantics.
    pub fn load_workspace_from<R, E>(
        &self,
        metadata: UiStateV3,
        metadata_changed: bool,
        diagnostic: Option<RecoveryDiagnostic>,
        resolver_for: impl FnOnce(&WorkspaceDefinition, &ProjectMetadata) -> Result<R, E>,
    ) -> WorkspaceRestoreLoad<R>
    where
        R: WorkspaceRestoreResolver,
        E: fmt::Display,
    {
        let load = WorkspaceMetadataLoad {
            metadata,
            metadata_changed,
            diagnostic,
        };
        self.restore_from_load(load, resolver_for)
    }

    fn restore_from_load<R, E>(
        &self,
        load: WorkspaceMetadataLoad,
        resolver_for: impl FnOnce(&WorkspaceDefinition, &ProjectMetadata) -> Result<R, E>,
    ) -> WorkspaceRestoreLoad<R>
    where
        R: WorkspaceRestoreResolver,
        E: fmt::Display,
    {
        let Some(selected_workspace) = load.metadata.active_workspace.clone() else {
            return WorkspaceRestoreLoad {
                load,
                selected: SelectedWorkspaceRestore::Unselected,
            };
        };

        let definition = &load.metadata.workspaces[&selected_workspace];
        let project = &load.metadata.projects[&definition.project_id];
        let resolver = match resolver_for(definition, project) {
            Ok(resolver) => resolver,
            Err(error) => {
                return WorkspaceRestoreLoad {
                    load,
                    selected: SelectedWorkspaceRestore::Unavailable {
                        workspace_id: selected_workspace,
                        error: error.to_string(),
                    },
                };
            }
        };

        let resolver_workspace = match resolver.workspace_identity() {
            Ok(workspace_id) => workspace_id,
            Err(error) => {
                return WorkspaceRestoreLoad {
                    load,
                    selected: SelectedWorkspaceRestore::Unavailable {
                        workspace_id: selected_workspace,
                        error: error.to_string(),
                    },
                };
            }
        };
        if resolver_workspace != selected_workspace {
            return WorkspaceRestoreLoad {
                load,
                selected: SelectedWorkspaceRestore::ResolverMismatch {
                    selected_workspace,
                    resolver_workspace,
                },
            };
        }
        if resolver.workspace_root() != definition.root() {
            return WorkspaceRestoreLoad {
                load,
                selected: SelectedWorkspaceRestore::Unavailable {
                    workspace_id: selected_workspace,
                    error: "resolved project root does not match registered project".into(),
                },
            };
        }

        let snapshot = load.metadata.snapshots.get(&selected_workspace).cloned();
        let Some(snapshot) = snapshot else {
            // Phase one rejects a backed-out selection, so this only happens
            // when a caller mutated the document between phases.
            return self.invalid_restore(load, "the selected workspace has no saved snapshot");
        };
        match WorkspaceSnapshotAdapter::validate_for_restore(&snapshot, &resolver, |_| true) {
            Ok(snapshot) => WorkspaceRestoreLoad {
                load,
                selected: SelectedWorkspaceRestore::Restored {
                    resolver,
                    snapshot: Box::new(snapshot),
                },
            },
            Err(error) => self.invalid_restore(load, &error.to_string()),
        }
    }

    /// Quarantines the whole document as an invalid restore and resets it to
    /// the default (unselected) document.
    fn invalid_restore<R>(
        &self,
        mut load: WorkspaceMetadataLoad,
        detail: &str,
    ) -> WorkspaceRestoreLoad<R> {
        load.diagnostic = Some(self.quarantine(
            RecoveryKind::InvalidRestore,
            format!("The saved workspace could not be restored and was reset: {detail}."),
        ));
        load.metadata = UiStateV3::default();
        load.metadata_changed = true;
        WorkspaceRestoreLoad {
            load,
            selected: SelectedWorkspaceRestore::InvalidRestore,
        }
    }

    /// Compatibility adapter for callers that already own a startup resolver.
    ///
    /// Mismatch remains visible as a non-quarantining diagnostic. New callers
    /// should use [`Self::load_workspace_with`] so the resolver is constructed
    /// from the persisted selection rather than from process startup state.
    pub fn load_workspace_or_recover(
        &self,
        resolver: &impl WorkspaceRestoreResolver,
    ) -> WorkspaceMetadataLoad {
        let mut outcome =
            self.load_workspace_with(|_, _| Ok::<_, std::convert::Infallible>(resolver));
        if let SelectedWorkspaceRestore::ResolverMismatch {
            selected_workspace,
            resolver_workspace,
        } = &outcome.selected
        {
            outcome.load.diagnostic = Some(RecoveryDiagnostic {
                kind: RecoveryKind::ResolverMismatch,
                message: format!(
                    "The selected workspace {selected_workspace} was not restored because the available resolver belongs to {resolver_workspace}."
                ),
                quarantined_path: None,
            });
        }
        outcome.load
    }

    pub fn save(&self, metadata: &UiStateV3) -> Result<()> {
        if !self.write_permitted.load(Ordering::Acquire) {
            anyhow::bail!(
                "GUI metadata writes are disabled because recovery could not preserve the original file"
            );
        }
        metadata
            .validate()
            .context("GUI metadata validation failed")?;
        let bytes = serde_json::to_vec_pretty(metadata).context("failed to encode GUI metadata")?;
        if bytes.len() > MAX_METADATA_BYTES {
            anyhow::bail!("GUI metadata exceeds {MAX_METADATA_BYTES} bytes");
        }
        #[cfg(test)]
        if !self.save_delay.is_zero() {
            std::thread::sleep(self.save_delay);
        }
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).context("failed to create GUI metadata directory")?;
        }
        crate::persistence::base::atomic::write_atomic(&self.path, &bytes)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn quarantine(&self, kind: RecoveryKind, mut message: String) -> RecoveryDiagnostic {
        let quarantine = quarantine_path(&self.path, kind);
        let move_result = fs::rename(&self.path, &quarantine);
        let quarantined_path = move_result.as_ref().ok().map(|()| quarantine);
        self.write_permitted
            .store(quarantined_path.is_some(), Ordering::Release);
        if let Err(move_error) = move_result {
            message.push_str(&format!(
                " The original file could not be quarantined ({move_error}), so metadata writes are disabled."
            ));
        }
        RecoveryDiagnostic {
            kind,
            message,
            quarantined_path,
        }
    }

    #[cfg(test)]
    pub(in crate::persistence) fn with_save_delay(mut self, delay: std::time::Duration) -> Self {
        self.save_delay = delay;
        self
    }
}

fn quarantine_path(path: &Path, kind: RecoveryKind) -> PathBuf {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    path.with_extension(format!("{}-{timestamp}.json", kind.label()))
}
