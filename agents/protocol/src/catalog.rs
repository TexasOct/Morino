//! Read-only discovery and hydration. Implementations own layout and decoding;
//! callers retain workspace/storage authority and captured-source identity.
use std::path::{Path, PathBuf};

use morino_domain::{
    SessionId,
    session::{
        catalog::SessionSummary,
        history::{EntryMeta, HistoryBatch},
        subagents::observation::RetainedObservation,
    },
};

use crate::{
    AgentCatalogError, AgentKey, AgentLaunchRequest, HistoryIndexLimits, HistoryOpenLimits,
    HistoryPageError, HistoryPageSource, ModelCatalog, NativeSessionIdentity, NativeSessionRef,
    RecordedSelection,
};

#[derive(Clone, Debug, PartialEq)]
pub struct SavedSession {
    pub summary: SessionSummary,
    pub native: NativeSessionRef,
    /// Unpublished discovery provenance, carried with this result rather than
    /// installed in shared routing caches by a background discovery worker.
    pub binding: Option<SavedSessionBinding>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavedSessionBinding {
    pub agent: AgentKey,
    pub native: NativeSessionIdentity,
}

#[derive(Clone, Debug)]
pub struct SavedHistory {
    pub batch: HistoryBatch,
    pub selection: RecordedSelection,
    /// Empty for implementations without retained subagent observations.
    pub observation: Box<RetainedObservation>,
}

#[derive(Clone, Debug)]
pub struct SavedOpening {
    pub session: SessionId,
    pub native: NativeSessionRef,
    pub binding: Option<SavedSessionBinding>,
    pub history: SavedHistory,
}

/// Metadata decoded from exactly the supplied source bytes. The caller owns the
/// filesystem capture and fingerprint; this result never grants read authority.
#[derive(Clone, Debug)]
pub struct CapturedHistory {
    pub recorded_workspace: PathBuf,
    pub format_version: u32,
    pub history: SavedHistory,
}

#[derive(Clone, Debug)]
pub struct CapturedHistorySource {
    pub recorded_workspace: PathBuf,
    pub format_version: u32,
}

/// Native source identity interpreted by the catalog, never execution authority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedSourceIdentity {
    pub session: SessionId,
    pub workspace: PathBuf,
    pub format_version: Option<u64>,
}

/// Validated native conflict identity. File captures retain generic inode and
/// canonical alias exclusion; opaque identities compare exactly, across hosts.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ExecutionSource {
    File(PathBuf),
    Opaque { namespace: String, key: String },
}

pub trait AgentCatalog: Send + Sync {
    /// Optional bounded history source. Never activate a runtime, call full
    /// `open_saved`, migrate storage, or fall back to full hydration then slice.
    /// A returned source pins one consistent view; caller retains admission and
    /// stale-request fences. Unsupported adapters keep the explicit default.
    fn open_history_pages(
        &self,
        _workspace: &Path,
        _identity: &NativeSessionIdentity,
        _limits: HistoryOpenLimits,
    ) -> Result<Box<dyn HistoryPageSource>, HistoryPageError> {
        Err(AgentCatalogError::Unsupported.into())
    }
    /// Configuration-only capability. Never scan a source or launch an agent.
    fn supports_history_index(&self) -> bool {
        false
    }
    /// Opt-in, worker-only index construction for bounded native bookmark reads.
    /// Must neither retain old bodies nor activate a runtime. The caller owns
    /// reuse, invalidation, and retirement of the pinned source.
    fn open_history_index(
        &self,
        _workspace: &Path,
        _identity: &NativeSessionIdentity,
        _limits: HistoryIndexLimits,
    ) -> Result<Box<dyn HistoryPageSource>, HistoryPageError> {
        Err(AgentCatalogError::Unsupported.into())
    }
    /// Revalidate the captured history owner's authority without source IO or
    /// runtime activation. Callers keep the original catalog for continuations
    /// and completion adoption, rather than recapturing today's ownership.
    /// Return `RegistryBusy` when the authority cannot be sampled without
    /// waiting, not `Conflict`. Unsupported is conservative; this is not
    /// merely native locator syntax.
    fn validate_history_identity(
        &self,
        _identity: &NativeSessionIdentity,
    ) -> Result<(), AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
    /// This implementation cannot hydrate dormant history without activating its
    /// native conversation. A normal offline history read must not launch it.
    fn requires_runtime_history(&self, _session: &SessionId) -> bool {
        false
    }
    /// Opt in to runtime admission on the first explicit open of an already
    /// bound saved session. No discovery, history query, or draft creation
    /// may use this policy as launch authority.
    fn resume_saved_on_open(&self, _session: &SessionId) -> bool {
        false
    }
    /// Called only after discovery request/workspace fences have been accepted.
    fn admit_sessions(
        &self,
        sessions: Vec<SavedSession>,
    ) -> Result<Vec<SavedSession>, AgentCatalogError> {
        Ok(sessions)
    }
    /// Adopt verified opening provenance only after the caller's opening fences.
    fn admit_opening(&self, opening: SavedOpening) -> Result<SavedOpening, AgentCatalogError> {
        Ok(opening)
    }
    fn confirmed_identity(&self, _local: &SessionId) -> Option<NativeSessionIdentity> {
        None
    }
    fn saved_identity(
        &self,
        saved: &SavedSession,
    ) -> Result<NativeSessionIdentity, AgentCatalogError> {
        Ok(NativeSessionIdentity::new(
            saved.summary.id.clone(),
            saved.native.clone(),
        ))
    }
    /// Interpret a resume locator for execution, without launching a runtime.
    /// This validates adapter ownership; generic code still owns claim exclusion.
    fn execution_source(
        &self,
        request: &AgentLaunchRequest,
    ) -> Result<Option<ExecutionSource>, AgentCatalogError> {
        if request.resume.is_some() {
            Err(AgentCatalogError::Unsupported)
        } else {
            Ok(None)
        }
    }
    /// File-only compatibility admission. The catalog chooses any existing native
    /// source; callers still canonicalize/revalidate and retain claims themselves.
    fn execution_file(
        &self,
        workspace: &Path,
        storage: &Path,
        expected: &SessionId,
        explicit: Option<&Path>,
    ) -> Result<Option<PathBuf>, AgentCatalogError> {
        let _ = (workspace, storage, expected);
        if explicit.is_some() {
            Err(AgentCatalogError::Unsupported)
        } else {
            Ok(None)
        }
    }

    /// Interpret a bounded native source prefix captured by the reservation owner.
    /// No transcript re-open, migration or model discovery is permitted here.
    fn source_identity(&self, prefix: &[u8]) -> Result<SavedSourceIdentity, AgentCatalogError> {
        let _ = prefix;
        Err(AgentCatalogError::Unsupported)
    }
    /// Decode a captured prefix using the immutable session's owning policy.
    /// Composite catalogs must route by `expected`, never probe all adapters.
    fn source_identity_for(
        &self,
        expected: &SessionId,
        prefix: &[u8],
    ) -> Result<SavedSourceIdentity, AgentCatalogError> {
        let _ = expected;
        self.source_identity(prefix)
    }
    /// Validate the complete adapter-owned native identity, without granting ownership.
    fn validate_identity(
        &self,
        _identity: &NativeSessionIdentity,
    ) -> Result<(), AgentCatalogError> {
        Ok(())
    }
    /// Default storage authority for this implementation, without creating it.
    fn storage_root(&self, workspace: &Path) -> Result<PathBuf, AgentCatalogError>;
    /// Explicit storage authority includes caller overrides; no ambient fallback.
    fn saved_sessions(
        &self,
        workspace: &Path,
        storage_root: &Path,
    ) -> Result<Vec<SavedSession>, AgentCatalogError>;
    fn open_saved(
        &self,
        workspace: &Path,
        expected: &SessionId,
        native: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError>;
    fn model_catalog(&self, workspace: &Path) -> Result<ModelCatalog, AgentCatalogError>;
    /// Non-blocking read of an already-cached model catalog, if this adapter
    /// populates enrichment asynchronously after `model_catalog` returned.
    /// Never spawns processes or performs blocking IO.
    fn cached_model_catalog(&self, _workspace: &Path) -> Option<ModelCatalog> {
        None
    }
    /// Validate identity/workspace/format and decode this captured source only.
    /// Implementations must not re-open the transcript or run a legacy migrator.
    fn read_captured(
        &self,
        workspace: &Path,
        expected: &SessionId,
        native: &NativeSessionRef,
        bytes: &[u8],
    ) -> Result<CapturedHistory, AgentCatalogError>;
    /// Source validation for an injected captured-byte decoder policy. Native
    /// implementations can override to avoid decoding the body or sidecar twice.
    fn validate_captured(
        &self,
        workspace: &Path,
        expected: &SessionId,
        native: &NativeSessionRef,
        bytes: &[u8],
    ) -> Result<CapturedHistorySource, AgentCatalogError> {
        self.read_captured(workspace, expected, native, bytes)
            .map(|captured| CapturedHistorySource {
                recorded_workspace: captured.recorded_workspace,
                format_version: captured.format_version,
            })
    }
    /// Transitional reconstruction for retained clients that still store entry
    /// metadata rather than full semantic entries. Wire interpretation stays in
    /// the implementation; canonical history retention can remove this seam.
    fn retained_history(
        &self,
        entries: &[EntryMeta],
        leaf: Option<String>,
    ) -> Result<HistoryBatch, AgentCatalogError> {
        let _ = (entries, leaf);
        Err(AgentCatalogError::Unsupported)
    }
    /// Decode a complete captured child transcript. Explicit locator and bytes
    /// come from the caller's verified capture; never re-open or migrate it.
    /// `execution_leaf` selects an exact ancestry boundary, independent of the
    /// current source tail. None preserves the implementation's default selection.
    /// Implementations without boundary support must reject Some as Unsupported;
    /// the boundary never grants source access or execution authority.
    fn read_child_history(
        &self,
        expected: &SessionId,
        native: &NativeSessionRef,
        bytes: &[u8],
        execution_leaf: Option<&str>,
    ) -> Result<HistoryBatch, AgentCatalogError> {
        let _ = (expected, native, bytes, execution_leaf);
        Err(AgentCatalogError::Unsupported)
    }
    /// Adapt a retained file locator without inspecting it. Validation is deferred
    /// to open/read; implementations that do not own files return None.
    fn native_ref(&self, workspace: &Path, path: &Path) -> Option<NativeSessionRef> {
        let _ = (workspace, path);
        None
    }
}
