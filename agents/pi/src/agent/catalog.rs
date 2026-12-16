//! Pi catalog: layout, SDK discovery, legacy hydration and captured-byte validation.
use std::{
    io::{BufRead as _, BufReader, Read as _},
    path::{Path, PathBuf},
    sync::Arc,
};

use octarium_agent_protocol::{
    AgentCatalog, AgentCatalogError, CapturedHistory, ModelCatalog, ModelCatalogReader,
    NativeSessionRef, SavedHistory, SavedOpening, SavedSession,
};
use octarium_domain::SessionId;

#[derive(Clone)]
pub struct PiCatalog {
    models: ModelCatalogReader,
    logger: Option<octarium_logging::Logger>,
}
impl Default for PiCatalog {
    fn default() -> Self {
        Self::with_model_reader(Arc::new(|workspace| {
            crate::offline::read_settings(workspace).map(Into::into)
        }))
    }
}
impl PiCatalog {
    /// Injection preserves the native saved-history owner without invoking SDK discovery.
    pub fn with_model_reader(models: ModelCatalogReader) -> Self {
        Self {
            models,
            logger: None,
        }
    }

    pub fn with_logger(mut self, logger: Option<octarium_logging::Logger>) -> Self {
        self.logger = logger;
        self
    }
}
fn corrupt(error: impl std::fmt::Display) -> AgentCatalogError {
    AgentCatalogError::Corrupt {
        detail: error.to_string(),
    }
}
fn io(error: impl std::fmt::Display) -> AgentCatalogError {
    AgentCatalogError::Io {
        detail: error.to_string(),
    }
}
fn file(native: &NativeSessionRef) -> Result<&Path, AgentCatalogError> {
    native.as_file().ok_or(AgentCatalogError::Unsupported)
}

fn header(
    workspace: &Path,
    expected: &SessionId,
    bytes: &[u8],
    captured: bool,
) -> Result<(PathBuf, u32), AgentCatalogError> {
    let line = bytes.split(|b| *b == b'\n').next().unwrap_or_default();
    let header: serde_json::Value = serde_json::from_slice(line).map_err(corrupt)?;
    if header["type"].as_str() != Some("session") || header["id"].as_str() != Some(&expected.0) {
        return Err(corrupt(
            "Pi session header does not match expected identity",
        ));
    }
    let version = match header.get("version") {
        None => 1,
        Some(value) => value
            .as_u64()
            .ok_or_else(|| corrupt("invalid history format version"))?,
    };
    if captured && version < 3 {
        return Err(AgentCatalogError::UnsupportedFormat {
            detail: "read-only history requires version 3 or later".into(),
        });
    }
    let version =
        u32::try_from(version).map_err(|_| corrupt("history format version is out of range"))?;
    let cwd = header["cwd"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| corrupt("history header has no cwd"))?;
    if cwd.canonicalize().map_err(io)? != workspace.canonicalize().map_err(io)? {
        return Err(AgentCatalogError::Denied {
            detail: "history belongs to another workspace".into(),
        });
    }
    Ok((cwd, version))
}
impl PiCatalog {
    /// The session file an identity names, resolved against today's roots.
    fn session_file(
        &self,
        workspace: &Path,
        identity: &octarium_agent_protocol::NativeSessionIdentity,
    ) -> Result<PathBuf, AgentCatalogError> {
        let recorded = file(&identity.locator)?;
        let deployment = octarium_paths::UserPaths::discover().sessions().to_owned();
        let default = self.storage_root(workspace)?;
        Ok(crate::history::index::resolve_session_file(
            recorded,
            &[deployment.as_path(), default.as_path()],
        ))
    }
}
impl AgentCatalog for PiCatalog {
    fn open_history_pages(
        &self,
        workspace: &Path,
        identity: &octarium_agent_protocol::NativeSessionIdentity,
        limits: octarium_agent_protocol::HistoryOpenLimits,
    ) -> Result<
        Box<dyn octarium_agent_protocol::HistoryPageSource>,
        octarium_agent_protocol::HistoryPageError,
    > {
        self.validate_identity(identity)?;
        crate::history::pages::open_port(
            &self.session_file(workspace, identity)?,
            &identity.session_id,
            workspace,
            limits,
            self.logger.clone(),
        )
    }
    fn supports_history_index(&self) -> bool {
        true
    }
    fn open_history_index(
        &self,
        workspace: &Path,
        identity: &octarium_agent_protocol::NativeSessionIdentity,
        limits: octarium_agent_protocol::HistoryIndexLimits,
    ) -> Result<
        Box<dyn octarium_agent_protocol::HistoryPageSource>,
        octarium_agent_protocol::HistoryPageError,
    > {
        self.validate_identity(identity)?;
        crate::history::pages::open_index_port(
            &self.session_file(workspace, identity)?,
            &identity.session_id,
            workspace,
            limits,
            self.logger.clone(),
        )
    }
    fn validate_identity(
        &self,
        identity: &octarium_agent_protocol::NativeSessionIdentity,
    ) -> Result<(), AgentCatalogError> {
        let path = file(&identity.locator)?;
        if identity.authority.is_some()
            || identity.session_id.0.is_empty()
            || identity.session_id.0.len() > 512
            || identity.session_id.0.chars().any(char::is_control)
            || !path.is_absolute()
            || path.as_os_str().as_encoded_bytes().contains(&0)
            || path.components().any(|part| {
                matches!(
                    part,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )
            })
        {
            return Err(corrupt("invalid native Pi identity or authority"));
        }
        Ok(())
    }
    fn execution_source(
        &self,
        request: &octarium_agent_protocol::AgentLaunchRequest,
    ) -> Result<Option<octarium_agent_protocol::catalog::ExecutionSource>, AgentCatalogError> {
        // Never reinterpret a foreign handle as a fresh Pi session.
        request
            .resume
            .as_ref()
            .map(|native| {
                file(native).map(|path| {
                    octarium_agent_protocol::catalog::ExecutionSource::File(path.to_path_buf())
                })
            })
            .transpose()
    }
    fn execution_file(
        &self,
        workspace: &Path,
        storage: &Path,
        expected: &SessionId,
        explicit: Option<&Path>,
    ) -> Result<Option<PathBuf>, AgentCatalogError> {
        if let Some(path) = explicit {
            return Ok(Some(path.to_path_buf()));
        }
        let default = self.storage_root(workspace)?;
        // A nonexisting default root cannot contain a candidate. Compare existing
        // canonical roots to preserve default-vs-override foreign workspace policy.
        let filter_workspace = match (default.canonicalize(), storage.canonicalize()) {
            (Ok(default), Ok(storage)) => default != storage,
            _ => default != storage,
        };
        let entries = match std::fs::read_dir(storage) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io(error)),
        };
        let mut candidates = std::collections::HashSet::new();
        for entry in entries {
            let path = entry.map_err(io)?.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            if !path.metadata().map_err(io)?.is_file() {
                return Err(corrupt("session candidate is not a regular file"));
            }
            let mut line = String::new();
            std::io::BufReader::new(std::fs::File::open(&path).map_err(io)?)
                .take(8193)
                .read_line(&mut line)
                .map_err(io)?;
            if line.len() > 8192 {
                return Err(corrupt("session header exceeds bound"));
            }
            let header = self.source_identity(line.as_bytes())?;
            if &header.session != expected {
                continue;
            }
            if header.workspace.canonicalize().map_err(io)? != workspace {
                if filter_workspace {
                    continue;
                }
                return Err(AgentCatalogError::Denied {
                    detail: "default-root candidate belongs to another project".into(),
                });
            }
            candidates.insert(path.canonicalize().map_err(io)?);
        }
        if candidates.len() > 1 {
            return Err(AgentCatalogError::Conflict {
                detail: "ambiguous existing session identity".into(),
            });
        }
        Ok(candidates.into_iter().next())
    }

    fn source_identity(
        &self,
        prefix: &[u8],
    ) -> Result<octarium_agent_protocol::catalog::SavedSourceIdentity, AgentCatalogError> {
        let raw: serde_json::Value = serde_json::from_slice(prefix).map_err(corrupt)?;
        if !raw.is_object() {
            return Err(corrupt("session header is not an object"));
        }
        let header: crate::history::SessionHeaderWire =
            serde_json::from_value(raw).map_err(corrupt)?;
        if header.record_type.as_deref() != Some("session") {
            return Err(corrupt("invalid session header type"));
        }
        let id = header
            .id
            .filter(|id| !id.is_empty())
            .ok_or_else(|| corrupt("missing session identity"))?;
        let workspace = header
            .cwd
            .map(PathBuf::from)
            .filter(|cwd| cwd.is_absolute())
            .ok_or_else(|| corrupt("missing absolute session cwd"))?;
        Ok(octarium_agent_protocol::catalog::SavedSourceIdentity {
            session: SessionId::new(id),
            workspace,
            format_version: header.version,
        })
    }

    fn storage_root(&self, workspace: &Path) -> Result<PathBuf, AgentCatalogError> {
        Ok(crate::history::index::default_session_root(workspace)
            .unwrap_or_else(|| workspace.join(".pi-sessions")))
    }
    fn saved_sessions(
        &self,
        workspace: &Path,
        storage_root: &Path,
    ) -> Result<Vec<SavedSession>, AgentCatalogError> {
        crate::history::index::discover_sessions(workspace, storage_root)
            .map(|sessions| {
                sessions
                    .into_iter()
                    .map(|summary| SavedSession {
                        native: NativeSessionRef::file(
                            summary
                                .session_file
                                .as_ref()
                                .expect("Pi discovery has file authority"),
                        ),
                        summary,
                        binding: None,
                    })
                    .collect()
            })
            .map_err(io)
    }
    fn open_saved(
        &self,
        workspace: &Path,
        expected: &SessionId,
        native: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError> {
        let path = file(native)?;
        // Native storage is read-only; never migrate legacy histories.
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = options.open(path).map_err(|error| {
            // Only absence of this exact filename in a fully enumerated parent
            // establishes deletion. A missing mount/root or dangling link does not.
            let absent = error.kind() == std::io::ErrorKind::NotFound
                && path
                    .parent()
                    .and_then(|parent| std::fs::read_dir(parent).ok())
                    .and_then(|entries| {
                        entries
                            .map(|entry| entry.map(|entry| entry.file_name()))
                            .collect::<Result<Vec<_>, _>>()
                            .ok()
                    })
                    .is_some_and(|names| {
                        path.file_name()
                            .is_some_and(|name| !names.iter().any(|known| known == name))
                    });
            if absent {
                AgentCatalogError::SourceMissing {
                    detail: format!("Native session source no longer exists: {}", path.display()),
                }
            } else {
                io(error)
            }
        })?;
        // Read just the captured byte range of the opened file. Do not adopt
        // a history assembled while that file was being modified.
        let metadata = file.metadata().map_err(io)?;
        if !metadata.is_file() {
            return Err(corrupt("session source is not a regular file"));
        }
        let mut reader = BufReader::new(file.take(metadata.len()));
        let mut header_line = Vec::new();
        reader.read_until(b'\n', &mut header_line).map_err(io)?;
        let (_, version) = header(workspace, expected, &header_line, false)?;
        drop(header_line);
        if version < 3 {
            return Err(AgentCatalogError::UnsupportedFormat {
                detail: format!("Pi history version {version} requires native migration"),
            });
        }
        let history = crate::history::saved::read_current_body(path, expected, &mut reader);
        let source = reader.get_ref();
        let after = source.get_ref().metadata().map_err(io)?;
        if metadata.len() != after.len()
            || metadata.modified().map_err(io)? != after.modified().map_err(io)?
        {
            return Err(io("session source changed during opening; retry"));
        }
        let history = history.map_err(|error| {
            if let Some(read) = error.downcast_ref::<std::io::Error>()
                && read.kind() != std::io::ErrorKind::InvalidData
            {
                return io(read);
            }
            corrupt(error)
        })?;
        if source.limit() != 0 {
            return Err(io("session source ended before the captured length"));
        }
        Ok(SavedOpening {
            session: expected.clone(),
            native: native.clone(),
            binding: None,
            history: history.into(),
        })
    }
    fn model_catalog(&self, workspace: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        (self.models)(workspace).map_err(io)
    }
    fn read_captured(
        &self,
        workspace: &Path,
        expected: &SessionId,
        native: &NativeSessionRef,
        bytes: &[u8],
    ) -> Result<CapturedHistory, AgentCatalogError> {
        let path = file(native)?;
        let (recorded_workspace, format_version) = header(workspace, expected, bytes, true)?;
        let history = crate::history::saved::read_saved_history_snapshot(path, expected, bytes)
            .map_err(corrupt)?
            .into();
        Ok(CapturedHistory {
            recorded_workspace,
            format_version,
            history,
        })
    }
    fn validate_captured(
        &self,
        workspace: &Path,
        expected: &SessionId,
        native: &NativeSessionRef,
        bytes: &[u8],
    ) -> Result<octarium_agent_protocol::CapturedHistorySource, AgentCatalogError> {
        file(native)?;
        let (recorded_workspace, format_version) = header(workspace, expected, bytes, true)?;
        Ok(octarium_agent_protocol::CapturedHistorySource {
            recorded_workspace,
            format_version,
        })
    }
    fn retained_history(
        &self,
        entries: &[octarium_domain::session::history::EntryMeta],
        leaf: Option<String>,
    ) -> Result<octarium_domain::session::history::HistoryBatch, AgentCatalogError> {
        Ok(crate::history::entry::decode_history_batch(
            serde_json::json!({ "entries": entries.iter().map(|entry| &entry.raw).collect::<Vec<_>>(), "leafId": leaf }),
        ))
    }
    fn read_child_history(
        &self,
        expected: &SessionId,
        native: &NativeSessionRef,
        bytes: &[u8],
        execution_leaf: Option<&str>,
    ) -> Result<octarium_domain::session::history::HistoryBatch, AgentCatalogError> {
        let path = native.as_file().ok_or(AgentCatalogError::Unsupported)?;
        let records =
            crate::history::saved::read_saved_snapshot_records(expected, bytes).map_err(io)?;
        let leaf = execution_leaf
            .or_else(|| records.iter().rev().find_map(|entry| entry["id"].as_str()))
            .map(str::to_owned);
        crate::history::entry::validate_child_history_records(&records, leaf.as_deref())
            .map_err(corrupt)?;
        let saved =
            crate::history::saved::hydrate_records(path, expected, records, leaf.as_deref())
                .map_err(io)?;
        saved
            .batch
            .child_ancestry()
            .map_err(|detail| AgentCatalogError::Corrupt { detail })
    }
    fn native_ref(&self, _workspace: &Path, path: &Path) -> Option<NativeSessionRef> {
        Some(NativeSessionRef::file(path))
    }
}
impl From<crate::history::saved::SavedHistory> for SavedHistory {
    fn from(value: crate::history::saved::SavedHistory) -> Self {
        Self {
            batch: value.batch,
            selection: value.selection.into(),
            observation: value.observation,
        }
    }
}
impl From<crate::offline::OfflineSettings> for ModelCatalog {
    fn from(value: crate::offline::OfflineSettings) -> Self {
        Self {
            models: value.models.into_iter().map(Into::into).collect(),
            capabilities: value
                .capabilities
                .into_iter()
                .map(|c| octarium_agent_protocol::ModelCapabilities {
                    model: c.model.into(),
                    levels: c.levels.into_iter().map(Into::into).collect(),
                    default_thinking: c.default_thinking.into(),
                    continuation_thinking: c.continuation_thinking.into(),
                    virtual_model: c.is_virtual,
                })
                .collect(),
            default: octarium_agent_protocol::ModelDefaults {
                model: value.default.model.map(Into::into),
                thinking: value.default.thinking.map(Into::into),
            },
            session_options: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn fixture(workspace: &Path, id: &str) -> Vec<u8> {
        let records = [
            serde_json::json!({"type":"session","version":3,"id":id,"cwd":workspace}),
            serde_json::json!({"type":"model_change","id":"model","parentId":null,"provider":"router","modelId":"auto"}),
            serde_json::json!({"type":"message","id":"reply","parentId":"model","message":{"role":"assistant","api":"physical-api","provider":"physical","model":"answer","content":[]}}),
        ];
        records
            .into_iter()
            .map(|v| format!("{v}\n"))
            .collect::<String>()
            .into_bytes()
    }

    #[test]
    fn catalog_discovers_and_hydrates_with_exact_recorded_provenance_without_sdk() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("project");
        let root = dir.path().join("explicit-storage");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("saved.jsonl");
        let id = SessionId::new("saved");
        let bytes = fixture(&workspace, &id.0);
        std::fs::write(&path, &bytes).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let catalog = PiCatalog::with_model_reader(Arc::new(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(ModelCatalog::default())
        }));
        let sessions = catalog.saved_sessions(&workspace, &root).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].native, NativeSessionRef::file(&path));
        let saved = catalog
            .open_saved(&workspace, &id, &sessions[0].native)
            .unwrap();
        assert_eq!(
            saved.history.selection.model,
            Some(octarium_agent_protocol::ModelIdentity::new(
                "physical", "answer"
            ))
        );
        assert_eq!(
            saved.history.selection.preceding_model_change,
            Some(octarium_agent_protocol::ModelIdentity::new(
                "router", "auto"
            ))
        );
        assert!(saved.history.selection.has_messages);
        assert!(saved.history.selection.thinking.is_none());
        assert_eq!(saved.history.batch.leaf_id.as_deref(), Some("reply"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        catalog.model_catalog(&workspace).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn current_saved_open_keeps_exact_append_order_and_active_selection() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path();
        let path = workspace.join("saved.jsonl");
        let native = NativeSessionRef::file(&path);
        let id = SessionId::new("saved");
        let catalog = PiCatalog::default();
        let records = [
            serde_json::json!({"type":"session","version":3,"id":"saved","cwd":workspace}),
            serde_json::json!({"type":"model_change","id":"a","parentId":null,"provider":"p","modelId":"active"}),
            serde_json::json!({"type":"model_change","id":"b","parentId":"a","provider":"p","modelId":"abandoned"}),
            serde_json::json!({"type":"custom","id":"c","parentId":"a","customType":"opaque","data":{"value":"原始 🦀".repeat(8192)}}),
            serde_json::json!({"type":"future","id":42,"payload":["retained"]}),
        ];
        // Blank/CRLF lines and a final record without a terminator. Its numeric
        // ID is retained in raw JSON but cannot become the active leaf.
        let bytes = format!(
            "{}\r\n\r\n{}\r\n{}\r\n{}\r\n{}",
            records[0], records[1], records[2], records[3], records[4]
        );
        std::fs::write(&path, &bytes).unwrap();
        let saved = catalog.open_saved(workspace, &id, &native).unwrap();
        let captured = catalog
            .read_captured(workspace, &id, &native, bytes.as_bytes())
            .unwrap();
        assert_eq!(saved.history.batch, captured.history.batch);
        assert_eq!(saved.history.selection, captured.history.selection);
        assert_eq!(saved.history.batch.leaf_id.as_deref(), Some("c"));
        assert_eq!(saved.history.selection.model.unwrap().id, "active");
        assert_eq!(
            saved
                .history
                .batch
                .entries
                .iter()
                .map(|entry| entry.meta.raw.clone())
                .collect::<Vec<_>>(),
            records[1..]
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes.as_bytes());

        // A malformed last line must refuse the open rather than return the valid prefix.
        std::fs::write(&path, format!("{bytes}\r\n{{")).unwrap();
        assert!(matches!(catalog.open_saved(workspace, &id, &native),
            Err(AgentCatalogError::Corrupt { detail }) if detail == "Invalid Pi session record at line 7"));
    }

    #[test]
    fn native_source_absence_requires_an_available_complete_parent() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("project");
        let root = dir.path().join("sessions");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let id = SessionId::new("saved");
        let path = root.join("exact.jsonl");
        let native = NativeSessionRef::file(&path);
        let catalog = PiCatalog::default();
        let original = fixture(&workspace, &id.0);
        std::fs::write(&path, &original).unwrap();
        assert!(catalog.open_saved(&workspace, &id, &native).is_ok());
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(
            catalog.open_saved(&workspace, &id, &native),
            Err(AgentCatalogError::SourceMissing { .. })
        ));
        let offline = NativeSessionRef::file(root.join("unavailable").join("saved.jsonl"));
        assert!(matches!(
            catalog.open_saved(&workspace, &id, &offline),
            Err(AgentCatalogError::Io { .. })
        ));
        std::fs::write(&path, b"corrupt").unwrap();
        assert!(!matches!(
            catalog.open_saved(&workspace, &id, &native),
            Err(AgentCatalogError::SourceMissing { .. })
        ));
        std::fs::remove_file(&path).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("offline-source"), &path).unwrap();
            assert!(matches!(
                catalog.open_saved(&workspace, &id, &native),
                Err(AgentCatalogError::Io { .. })
            ));
        }
    }

    #[test]
    fn captured_catalog_uses_supplied_bytes_and_rejects_foreign_identity_workspace_and_legacy() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("project");
        let foreign = dir.path().join("foreign");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&foreign).unwrap();
        let path = dir.path().join("captured.jsonl");
        let native = NativeSessionRef::file(&path);
        let id = SessionId::new("captured");
        let bytes = fixture(&workspace, &id.0);
        std::fs::write(&path, b"replaced after capture").unwrap();
        let catalog = PiCatalog::default();
        let captured = catalog
            .read_captured(&workspace, &id, &native, &bytes)
            .unwrap();
        assert_eq!(captured.recorded_workspace, workspace);
        assert_eq!(captured.format_version, 3);
        assert_eq!(captured.history.batch.leaf_id.as_deref(), Some("reply"));
        assert_eq!(std::fs::read(&path).unwrap(), b"replaced after capture");
        assert!(matches!(
            catalog.read_captured(&foreign, &id, &native, &bytes),
            Err(AgentCatalogError::Denied { .. })
        ));
        assert!(matches!(
            catalog.read_captured(&workspace, &SessionId::new("another"), &native, &bytes),
            Err(AgentCatalogError::Corrupt { .. })
        ));
        let legacy =
            serde_json::json!({"type":"session","id":id.0,"version":2,"cwd":workspace}).to_string();
        assert_eq!(
            catalog
                .read_captured(&workspace, &id, &native, legacy.as_bytes())
                .unwrap_err(),
            AgentCatalogError::UnsupportedFormat {
                detail: "read-only history requires version 3 or later".into()
            }
        );
        assert_eq!(
            catalog
                .open_saved(&workspace, &id, &NativeSessionRef::opaque("foreign", "x"))
                .unwrap_err(),
            AgentCatalogError::Unsupported
        );
    }

    #[test]
    fn native_identity_requires_pi_file_and_no_external_authority_without_touching_disk() {
        use octarium_agent_protocol::NativeSessionIdentity;
        let dir = tempfile::tempdir().unwrap();
        let future = dir.path().join("not-yet-created.jsonl");
        let catalog = PiCatalog::default();
        let valid = NativeSessionIdentity::new(
            SessionId::new("pi-native"),
            NativeSessionRef::file(&future),
        );
        catalog.validate_identity(&valid).unwrap();
        for invalid in [
            NativeSessionIdentity::new(
                SessionId::new("pi-native"),
                NativeSessionRef::opaque("foreign", "native"),
            ),
            valid.clone().with_authority(dir.path().to_path_buf()),
            NativeSessionIdentity::new(SessionId::new(""), NativeSessionRef::file(&future)),
            NativeSessionIdentity::new(
                SessionId::new("bad\nidentity"),
                NativeSessionRef::file(&future),
            ),
            NativeSessionIdentity::new(
                SessionId::new("pi-native"),
                NativeSessionRef::file("relative.jsonl"),
            ),
            NativeSessionIdentity::new(
                SessionId::new("pi-native"),
                NativeSessionRef::file(dir.path().join("../escape.jsonl")),
            ),
        ] {
            assert!(catalog.validate_identity(&invalid).is_err());
        }
        assert!(!future.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    mod child_history {
        use serde_json::{Value, json};

        use super::*;

        fn child_bytes(workspace: &Path, records: &[Value]) -> Vec<u8> {
            std::iter::once(json!({"type":"session","version":3,"id":"child","cwd":workspace}))
                .chain(records.iter().cloned())
                .map(|record| format!("{record}\n"))
                .collect::<String>()
                .into_bytes()
        }

        #[test]
        fn captured_child_native_records_are_validated_before_lossy_hydration() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("child.jsonl");
            let native = NativeSessionRef::file(&path);
            let id = SessionId::new("child");
            let catalog = PiCatalog::default();
            let root = json!({"type":"message","id":"root","parentId":null,"message":{"role":"user","content":"last good"}});
            let candidate = json!({"type":"message","id":"candidate","parentId":"root","message":{"role":"user","content":"corrupt capture"}});
            let mut cases = Vec::new();
            for value in [
                json!(123),
                json!(true),
                json!([]),
                json!({}),
                json!(""),
                json!("x".repeat(257)),
                json!("é".repeat(129)),
            ] {
                let mut entry = candidate.clone();
                entry["parentId"] = value;
                cases.push((entry, "invalid child parent ID"));
            }
            let mut missing_parent = candidate.clone();
            missing_parent.as_object_mut().unwrap().remove("parentId");
            cases.push((missing_parent, "invalid child parent ID"));
            for value in [
                json!(null),
                json!(123),
                json!(""),
                json!("x".repeat(257)),
                json!("é".repeat(129)),
            ] {
                let mut entry = candidate.clone();
                entry["id"] = value;
                cases.push((entry, "missing original child entry ID"));
            }
            let mut missing_id = candidate.clone();
            missing_id.as_object_mut().unwrap().remove("id");
            cases.push((missing_id, "missing original child entry ID"));
            for value in [
                json!(null),
                json!(123),
                json!(""),
                json!("x".repeat(257)),
                json!("é".repeat(129)),
            ] {
                let mut entry = candidate.clone();
                entry["type"] = value;
                cases.push((entry, "invalid child history entry type"));
            }
            let mut missing_type = candidate.clone();
            missing_type.as_object_mut().unwrap().remove("type");
            cases.push((missing_type, "invalid child history entry type"));
            cases.push((
                json!(["message", "candidate", "root"]),
                "invalid child history entry type",
            ));
            let mut duplicate = candidate.clone();
            duplicate["id"] = json!("root");
            cases.push((duplicate, "duplicate child entry ID"));
            // A later valid leaf cannot hide corrupt records on an abandoned branch.
            let tail = json!({"type":"message","id":"tail","parentId":"root","message":{"role":"user","content":"active branch"}});
            for (entry, expected) in cases {
                for (active, boundary) in [
                    (true, None),
                    (false, None),
                    (true, Some("root")),
                    (false, Some("root")),
                ] {
                    let mut records = vec![root.clone(), entry.clone()];
                    if !active {
                        records.push(tail.clone());
                    }
                    std::fs::write(&path, child_bytes(dir.path(), &records)).unwrap();
                    let captured = std::fs::read(&path).unwrap();
                    let replacement = child_bytes(dir.path(), std::slice::from_ref(&root));
                    std::fs::write(&path, &replacement).unwrap();
                    // The former validator checked the inferred leaf bound before its
                    // per-record identity checks; preserve that error precedence too.
                    let expected = if active
                        && boundary.is_none()
                        && entry["id"]
                            .as_str()
                            .is_some_and(|id| id.encode_utf16().count() > 256)
                    {
                        "string exceeds protocol bound"
                    } else {
                        expected
                    };
                    assert_eq!(
                        catalog.read_child_history(&id, &native, &captured, boundary),
                        Err(AgentCatalogError::Corrupt {
                            detail: expected.into()
                        }),
                        "invalid native entry must fail before generic coercion (active={active}, boundary={boundary:?}): {entry}"
                    );
                    assert_eq!(
                        std::fs::read(&path).unwrap(),
                        replacement,
                        "decode must use captured bytes without writing/reopening the transcript"
                    );
                }
            }
        }

        #[test]
        fn captured_child_accepts_complete_large_history_and_selects_exact_active_ancestry() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("large-child.jsonl");
            let mut records = Vec::new();
            for n in 0..3501usize {
                records.push(json!({"type":"message","id":format!("m{n}"),"parentId":n.checked_sub(1).map(|p|format!("m{p}")),"message":{"role":"user","content":format!("exact child message {n}: {}", "x".repeat(64))}}));
                if n == 1000 {
                    records.push(json!({"type":"model_change","id":"abandoned","parentId":"m0","provider":"wrong-provider","modelId":"wrong-model"}));
                }
            }
            // Unknown native entry kinds remain compatible when their identity is valid.
            records.push(json!({"type":"future-child-entry","id":"tail","parentId":"m3500","future":{"retained":true}}));
            std::fs::write(&path, child_bytes(dir.path(), &records)).unwrap();
            let captured = std::fs::read(&path).unwrap();
            assert!(captured.len() > octarium_domain::session::subagents::MAX_INSPECTION_BYTES);
            std::fs::write(&path, b"replaced after capture\n").unwrap();
            let batch = PiCatalog::default()
                .read_child_history(
                    &SessionId::new("child"),
                    &NativeSessionRef::file(&path),
                    &captured,
                    None,
                )
                .unwrap();
            assert_eq!(
                batch.entries.len(),
                3502,
                "complete files have no wire-tail entry-count cap"
            );
            assert_eq!(batch.leaf_id.as_deref(), Some("tail"));
            for (n, entry) in batch.entries[..3501].iter().enumerate() {
                assert_eq!(entry.meta.id.as_deref(), Some(format!("m{n}").as_str()));
                assert_eq!(
                    entry.meta.parent_id,
                    n.checked_sub(1).map(|p| format!("m{p}"))
                );
                assert_eq!(entry.meta.raw, records[n + usize::from(n > 1000)]);
            }
            assert!(
                matches!(&batch.entries[3501].kind, octarium_domain::session::history::SessionEntryKind::Unknown { entry_type } if entry_type.as_deref() == Some("future-child-entry"))
            );
            assert_eq!(std::fs::read(&path).unwrap(), b"replaced after capture\n");
        }

        #[test]
        fn captured_child_keeps_existing_source_errors_and_identity_boundary_acceptance() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("child.jsonl");
            let native = NativeSessionRef::file(&path);
            let catalog = PiCatalog::default();
            let id = SessionId::new("child");
            let root_id = "é".repeat(128);
            let tail_id = "t".repeat(256);
            let records = [
                json!({"type":"message","id":root_id,"parentId":null,"message":{"role":"user","content":"bounded root"}}),
                json!({"type":"f".repeat(256),"id":tail_id,"parentId":root_id}),
            ];
            let batch = catalog
                .read_child_history(&id, &native, &child_bytes(dir.path(), &records), None)
                .unwrap();
            assert_eq!(batch.entries.len(), 2);
            assert_eq!(
                batch.entries[1].meta.parent_id.as_deref(),
                Some(root_id.as_str())
            );
            assert_eq!(batch.leaf_id.as_deref(), Some(tail_id.as_str()));
            assert!(
                catalog
                    .read_child_history(&id, &native, &child_bytes(dir.path(), &[]), None)
                    .unwrap()
                    .entries
                    .is_empty()
            );
            for (bytes, reason) in [
                (
                    child_bytes(
                        dir.path(),
                        &[json!({"type":"message","id":"self","parentId":"self"})],
                    ),
                    "Cyclic Pi session ancestry",
                ),
                (
                    child_bytes(
                        dir.path(),
                        &[json!({"type":"message","id":"tail","parentId":"missing"})],
                    ),
                    "Missing Pi session ancestor",
                ),
                (
                    format!(
                        "{}\n",
                        json!({"type":"session","version":3,"id":"foreign","cwd":dir.path()})
                    )
                    .into_bytes(),
                    "Pi session header does not match",
                ),
                (
                    format!("{}\n", json!({"type":"session","version":3,"id":"child"}))
                        .into_bytes(),
                    "Pi session header does not match",
                ),
                (
                    format!(
                        "{}\n",
                        json!({"type":"session","version":2,"id":"child","cwd":dir.path()})
                    )
                    .into_bytes(),
                    "Read-only saved-history snapshots require version 3 or later",
                ),
                (
                    [child_bytes(dir.path(), &[]), b"broken JSON\n".to_vec()].concat(),
                    "Invalid Pi session record at line 2",
                ),
            ] {
                assert!(
                    matches!(catalog.read_child_history(&id, &native, &bytes, None), Err(AgentCatalogError::Io { detail }) if detail.contains(reason)),
                    "existing source error classification: {reason}"
                );
            }
            assert_eq!(
                catalog.read_child_history(
                    &id,
                    &NativeSessionRef::opaque("foreign", "child"),
                    &child_bytes(dir.path(), &[]),
                    None,
                ),
                Err(AgentCatalogError::Unsupported)
            );
            let oversized_leaf = child_bytes(
                dir.path(),
                &[json!({"type":"session","id":"x".repeat(257)})],
            );
            assert_eq!(
                catalog.read_child_history(&id, &native, &oversized_leaf, None),
                Err(AgentCatalogError::Corrupt {
                    detail: "string exceeds protocol bound".into()
                })
            );
        }

        #[test]
        fn captured_child_exact_boundary_is_independent_of_tail_and_rejects_broken_pinned_ancestry()
        {
            let dir = tempfile::tempdir().unwrap();
            let native = NativeSessionRef::file(dir.path().join("never-reopened.jsonl"));
            let id = SessionId::new("child");
            let catalog = PiCatalog::default();
            let root = json!({"type":"message","id":"root","parentId":null,"message":{"role":"user","content":"task"}});
            let a = json!({"type":"message","id":"A","parentId":"root","message":{"role":"assistant","provider":"p","model":"A","content":"failed attempt A"}});
            let b = json!({"type":"message","id":"B","parentId":"A","message":{"role":"assistant","provider":"p","model":"B","content":"resumed attempt B"}});
            let bytes = child_bytes(dir.path(), &[root.clone(), a.clone(), b]);
            let read = |leaf| {
                catalog
                    .read_child_history(&id, &native, &bytes, leaf)
                    .unwrap()
            };
            let original = read(Some("A"));
            assert_eq!(original.leaf_id.as_deref(), Some("A"));
            assert_eq!(original.entries.len(), 2);
            assert_eq!(original.entries[1].meta.raw, a);
            assert_eq!(read(Some("B")).entries.len(), 3);
            assert_eq!(read(None), read(Some("B")), "default follows current tail");
            assert!(
                matches!(catalog.read_child_history(&id, &native, &bytes, Some("missing")), Err(AgentCatalogError::Io { detail }) if detail.contains("Missing Pi session ancestor"))
            );
            for (entry, detail) in [
                (
                    json!({"type":"message","id":"pinned","parentId":123}),
                    "invalid child parent ID",
                ),
                (
                    json!({"type":"message","id":"root","parentId":null}),
                    "duplicate child entry ID",
                ),
                (
                    json!({"type":"message","id":"pinned","parentId":"missing"}),
                    "Missing Pi session ancestor",
                ),
                (
                    json!({"type":"message","id":"pinned","parentId":"pinned"}),
                    "Cyclic Pi session ancestry",
                ),
            ] {
                let leaf = entry["id"].as_str().unwrap();
                let error = catalog
                    .read_child_history(
                        &id,
                        &native,
                        &child_bytes(dir.path(), &[root.clone(), entry.clone()]),
                        Some(leaf),
                    )
                    .unwrap_err();
                assert!(error.to_string().contains(detail), "{entry}: {error}");
            }
            assert_eq!(
                catalog.read_child_history(
                    &id,
                    &NativeSessionRef::opaque("foreign", "child"),
                    &bytes,
                    Some("A")
                ),
                Err(AgentCatalogError::Unsupported)
            );
        }
    }
}
