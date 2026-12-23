//! Pure file resource state machine shared between UI editors and backend IO.
use std::{
    fmt::{Display, Formatter},
    sync::Arc,
};

use super::{
    DraftSourceState, EditableText, FileFingerprint, FileImage, FileOperationError, LineEnding,
    is_image_path,
};
use crate::workspace::{WorkspaceFileId, WorkspaceId};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SavedBaseline {
    /// The saved buffer text, shared with the in-flight write request.
    ///
    /// The handoff wraps the one materialized buffer in an [`Arc`], so the
    /// request, the pending write, and the new baseline all point at the same
    /// allocation instead of copying the document.
    pub text: Arc<String>,
    pub fingerprint: FileFingerprint,
    pub line_ending: LineEnding,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileResourceOperation {
    Load,
    Save,
    Stat,
    Reload,
    Overwrite,
    Recreate,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileResourceState {
    Loading {
        generation: u64,
    },
    Clean,
    Dirty,
    Saving {
        generation: u64,
    },
    Conflict {
        actual: FileFingerprint,
    },
    Deleted {
        dirty: bool,
    },
    Error {
        operation: FileResourceOperation,
        error: FileOperationError,
        dirty: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileLoadRequest {
    pub workspace_id: WorkspaceId,
    pub file_id: WorkspaceFileId,
    pub generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileStatRequest {
    pub workspace_id: WorkspaceId,
    pub file_id: WorkspaceFileId,
    pub generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileSaveTarget {
    Existing { expected: FileFingerprint },
    RecreateConfirmed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileSaveRequest {
    pub workspace_id: WorkspaceId,
    pub file_id: WorkspaceFileId,
    pub generation: u64,
    /// Logical buffer text, shared with the retained editor's materialization.
    pub text: Arc<String>,
    /// Line-ending convention the write must reproduce on disk.
    pub line_ending: LineEnding,
    pub target: FileSaveTarget,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloseDecision {
    Save,
    Discard,
    Cancel,
}

/// A workspace-switch approval is bound to one edit revision. An edit followed
/// by undo still invalidates the approval, even if the buffer is clean again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BatchApproval {
    AutoClean(u64),
    Discard(u64),
    Saved(u64),
}

impl BatchApproval {
    pub fn valid(self, edit_revision: u64, state: &FileResourceState) -> bool {
        let revision = match self {
            Self::AutoClean(revision) | Self::Discard(revision) | Self::Saved(revision) => revision,
        };
        revision == edit_revision
            && !matches!(state, FileResourceState::Saving { .. })
            && match self {
                Self::AutoClean(_) | Self::Saved(_) => matches!(state, FileResourceState::Clean),
                Self::Discard(_) => true,
            }
    }
}

/// What a retained file close needs next. No GPUI state is required to
/// describe or validate a close decision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CloseRequest {
    Ready,
    DecisionRequired,
    ConflictDecisionRequired,
    RecreateConfirmationRequired,
    Deferred,
    Cancelled,
    Blocked(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConflictDecision {
    Reload,
    Overwrite,
    Cancel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecreateDecision {
    Recreate,
    Cancel,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileResourceCommand {
    None,
    IgnoredStale,
    ReplaceText(String),
    ReplaceImage(FileImage),
    ReplaceTextAndClose(String),
    Load(FileLoadRequest),
    Save(FileSaveRequest),
    CloseReady,
    CloseDeferred,
    CloseDecisionRequired,
    ConflictDecisionRequired,
    RecreateConfirmationRequired,
    CloseBlocked,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileResourceActionError {
    Busy,
    Dirty,
    NotLoaded,
    NotInConflict,
    NotDeleted,
}

impl Display for FileResourceActionError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for FileResourceActionError {}

#[derive(Clone, Debug)]
struct PendingSave {
    generation: u64,
    text: Arc<String>,
    line_ending: LineEnding,
    operation: FileResourceOperation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PendingClose {
    AwaitingDecision,
    Save,
    DiscardAfterSave,
}

#[derive(Clone, Debug)]
pub struct FileResource {
    workspace_id: WorkspaceId,
    file_id: WorkspaceFileId,
    baseline: Option<SavedBaseline>,
    image_fingerprint: Option<FileFingerprint>,
    readonly: bool,
    state: FileResourceState,
    load_generation: u64,
    save_generation: u64,
    stat_generation: u64,
    pending_load_discards_edits: bool,
    pending_save: Option<PendingSave>,
    pending_close: Option<PendingClose>,
}

impl FileResource {
    pub fn new(workspace_id: WorkspaceId, file_id: WorkspaceFileId) -> Self {
        Self {
            workspace_id,
            readonly: is_image_path(file_id.as_path()),
            file_id,
            baseline: None,
            image_fingerprint: None,
            state: FileResourceState::Loading { generation: 0 },
            load_generation: 0,
            save_generation: 0,
            stat_generation: 0,
            pending_load_discards_edits: false,
            pending_save: None,
            pending_close: None,
        }
    }

    pub fn file_id(&self) -> &WorkspaceFileId {
        &self.file_id
    }

    pub fn state(&self) -> &FileResourceState {
        &self.state
    }

    pub fn workspace_id(&self) -> &WorkspaceId {
        &self.workspace_id
    }

    pub fn baseline(&self) -> Option<&SavedBaseline> {
        self.baseline.as_ref()
    }

    pub fn is_readonly(&self) -> bool {
        self.readonly
    }

    pub fn save_generation(&self) -> u64 {
        self.save_generation
    }

    /// Adopt only the original image load, without inventing a text baseline.
    pub fn finish_image_load(
        &mut self,
        generation: u64,
        result: Result<FileImage, FileOperationError>,
    ) -> FileResourceCommand {
        if generation != self.load_generation
            || !matches!(self.state, FileResourceState::Loading { generation: current } if current == generation)
        {
            return FileResourceCommand::IgnoredStale;
        }
        match result {
            Ok(image) if self.readonly && image.file_id() == &self.file_id => {
                self.image_fingerprint = Some(image.fingerprint().clone());
                self.state = FileResourceState::Clean;
                FileResourceCommand::ReplaceImage(image)
            }
            Ok(_) => self.finish_load(generation, Err(FileOperationError::Denied)),
            Err(error) => self.finish_load(generation, Err(error)),
        }
    }

    /// Restores a retained unsaved buffer without reading or writing its source.
    pub fn restore_draft(&mut self, baseline: Option<SavedBaseline>, source: &DraftSourceState) {
        self.load_generation = self.load_generation.wrapping_add(1);
        self.stat_generation = self.stat_generation.wrapping_add(1);
        self.baseline = baseline;
        self.readonly = false;
        self.image_fingerprint = None;
        self.pending_load_discards_edits = false;
        self.state = match source {
            DraftSourceState::Dirty | DraftSourceState::Restored if self.baseline.is_some() => {
                FileResourceState::Dirty
            }
            DraftSourceState::Conflict { actual } => FileResourceState::Conflict {
                actual: actual.clone(),
            },
            DraftSourceState::Deleted => FileResourceState::Deleted { dirty: true },
            DraftSourceState::Failed => FileResourceState::Error {
                operation: FileResourceOperation::Save,
                error: FileOperationError::WriteFailed(
                    "previous save failed; retry to save".into(),
                ),
                dirty: true,
            },
            _ => FileResourceState::Deleted { dirty: true },
        };
    }

    pub fn is_dirty(&self) -> bool {
        match self.state {
            FileResourceState::Dirty
            | FileResourceState::Saving { .. }
            | FileResourceState::Conflict { .. } => true,
            FileResourceState::Deleted { dirty } | FileResourceState::Error { dirty, .. } => dirty,
            FileResourceState::Loading { .. } => self.pending_load_discards_edits,
            FileResourceState::Clean => false,
        }
    }

    /// The text handed to the in-flight save, if a write is pending.
    ///
    /// A retained editor compares its rope against this value without copying
    /// the document, so a save completion needs no second materialization.
    pub fn pending_save_text(&self) -> Option<&str> {
        self.pending_save
            .as_ref()
            .map(|pending| pending.text.as_str())
    }

    pub fn begin_load(&mut self) -> Result<FileLoadRequest, FileResourceActionError> {
        if self.is_dirty() || self.pending_save.is_some() {
            return Err(FileResourceActionError::Dirty);
        }
        Ok(self.start_load(false))
    }

    pub fn finish_load(
        &mut self,
        generation: u64,
        result: Result<EditableText, FileOperationError>,
    ) -> FileResourceCommand {
        if generation != self.load_generation
            || !matches!(
                self.state,
                FileResourceState::Loading {
                    generation: current
                } if current == generation
            )
        {
            return FileResourceCommand::IgnoredStale;
        }
        let was_discarding = self.pending_load_discards_edits;
        self.pending_load_discards_edits = false;
        match result {
            Ok(loaded) => {
                if loaded.file_id != self.file_id {
                    self.state = FileResourceState::Error {
                        operation: FileResourceOperation::Load,
                        error: FileOperationError::Denied,
                        dirty: was_discarding,
                    };
                    return if self.pending_close.is_some() {
                        FileResourceCommand::CloseBlocked
                    } else {
                        FileResourceCommand::None
                    };
                }
                self.readonly = false;
                self.image_fingerprint = None;
                let editor_text = loaded.text.clone();
                self.baseline = Some(SavedBaseline {
                    text: Arc::new(loaded.text),
                    fingerprint: loaded.fingerprint,
                    line_ending: loaded.line_ending,
                });
                self.state = FileResourceState::Clean;
                if self.pending_close.is_some() && was_discarding {
                    self.pending_close = None;
                    FileResourceCommand::ReplaceTextAndClose(editor_text)
                } else {
                    FileResourceCommand::ReplaceText(editor_text)
                }
            }
            Err(FileOperationError::Missing) => {
                self.state = FileResourceState::Deleted {
                    dirty: was_discarding,
                };
                if self.pending_close.is_some() {
                    FileResourceCommand::RecreateConfirmationRequired
                } else {
                    FileResourceCommand::None
                }
            }
            Err(error) => {
                self.state = FileResourceState::Error {
                    operation: if was_discarding {
                        FileResourceOperation::Reload
                    } else {
                        FileResourceOperation::Load
                    },
                    error,
                    dirty: was_discarding,
                };
                if self.pending_close.is_some() {
                    FileResourceCommand::CloseBlocked
                } else {
                    FileResourceCommand::None
                }
            }
        }
    }

    pub fn observe_text(&mut self, text: &str) {
        let dirty = self
            .baseline
            .as_ref()
            .is_none_or(|baseline| baseline.text.as_str() != text);
        self.observe_dirty(dirty);
    }

    /// Applies a dirty comparison the caller already computed.
    ///
    /// A retained editor compares its rope against the saved baseline without
    /// building a full-text copy, so it must not route every keystroke through
    /// [`Self::observe_text`]. The state transitions are identical; only the
    /// comparison moves to the caller.
    pub fn observe_dirty(&mut self, dirty: bool) {
        if self.readonly {
            return;
        }
        if matches!(self.state, FileResourceState::Loading { .. })
            && (dirty || self.pending_load_discards_edits)
        {
            self.load_generation = self
                .load_generation
                .checked_add(1)
                .expect("load token exhausted");
            self.pending_load_discards_edits = false;
            self.state = FileResourceState::Dirty;
            return;
        }
        match &mut self.state {
            FileResourceState::Clean | FileResourceState::Dirty => {
                self.state = if dirty {
                    FileResourceState::Dirty
                } else {
                    FileResourceState::Clean
                };
            }
            FileResourceState::Deleted { dirty: state_dirty }
            | FileResourceState::Error {
                dirty: state_dirty, ..
            } => *state_dirty = dirty,
            FileResourceState::Loading { .. }
            | FileResourceState::Saving { .. }
            | FileResourceState::Conflict { .. } => {}
        }
    }

    pub fn begin_stat(&mut self) -> Result<FileStatRequest, FileResourceActionError> {
        if self.pending_save.is_some() || matches!(self.state, FileResourceState::Saving { .. }) {
            return Err(FileResourceActionError::Busy);
        }
        self.stat_generation = self.stat_generation.wrapping_add(1);
        Ok(FileStatRequest {
            workspace_id: self.workspace_id.clone(),
            file_id: self.file_id.clone(),
            generation: self.stat_generation,
        })
    }

    pub fn finish_stat(
        &mut self,
        generation: u64,
        result: Result<FileFingerprint, FileOperationError>,
    ) -> FileResourceCommand {
        if generation != self.stat_generation
            || self.pending_save.is_some()
            || matches!(self.state, FileResourceState::Saving { .. })
        {
            return FileResourceCommand::IgnoredStale;
        }
        let Some(fingerprint) = self
            .baseline
            .as_ref()
            .map(|baseline| &baseline.fingerprint)
            .or(self.image_fingerprint.as_ref())
        else {
            return FileResourceCommand::None;
        };
        match result {
            Ok(actual) if &actual == fingerprint => FileResourceCommand::None,
            Ok(actual) if self.is_dirty() => {
                self.state = FileResourceState::Conflict { actual };
                FileResourceCommand::ConflictDecisionRequired
            }
            Ok(_) => {
                let request = self.start_load(false);
                FileResourceCommand::Load(request)
            }
            Err(FileOperationError::Missing) => {
                let dirty = self.is_dirty();
                self.state = FileResourceState::Deleted { dirty };
                FileResourceCommand::None
            }
            Err(error) => {
                let dirty = self.is_dirty();
                self.state = FileResourceState::Error {
                    operation: FileResourceOperation::Stat,
                    error,
                    dirty,
                };
                FileResourceCommand::None
            }
        }
    }

    /// Starts a save when the current state allows one.
    ///
    /// `text` runs only when a write request is actually produced, so a caller
    /// holding a large retained buffer materializes it exactly once per
    /// handoff and never for a decision that starts no write.
    pub fn begin_save(
        &mut self,
        text: impl FnOnce() -> String,
    ) -> Result<FileResourceCommand, FileResourceActionError> {
        if self.readonly {
            return Ok(FileResourceCommand::None);
        }
        match self.state {
            FileResourceState::Clean => return Ok(FileResourceCommand::None),
            FileResourceState::Conflict { .. } => {
                return Ok(FileResourceCommand::ConflictDecisionRequired);
            }
            FileResourceState::Deleted { .. } => {
                return Ok(FileResourceCommand::RecreateConfirmationRequired);
            }
            FileResourceState::Loading { .. } | FileResourceState::Saving { .. } => {
                return Err(FileResourceActionError::Busy);
            }
            FileResourceState::Dirty | FileResourceState::Error { dirty: true, .. } => {}
            FileResourceState::Error { dirty: false, .. } => {
                return Err(FileResourceActionError::NotLoaded);
            }
        }
        let (expected, line_ending) = {
            let baseline = self
                .baseline
                .as_ref()
                .ok_or(FileResourceActionError::NotLoaded)?;
            (baseline.fingerprint.clone(), baseline.line_ending)
        };
        Ok(FileResourceCommand::Save(self.start_save(
            text(),
            FileSaveTarget::Existing { expected },
            FileResourceOperation::Save,
            line_ending,
        )))
    }

    pub fn finish_save(
        &mut self,
        generation: u64,
        result: Result<FileFingerprint, FileOperationError>,
        changed_during_save: bool,
    ) -> FileResourceCommand {
        let Some(pending) = self.pending_save.take() else {
            return FileResourceCommand::IgnoredStale;
        };
        if generation != self.save_generation || generation != pending.generation {
            self.pending_save = Some(pending);
            return FileResourceCommand::IgnoredStale;
        }
        let discard_after_save = matches!(self.pending_close, Some(PendingClose::DiscardAfterSave));
        match result {
            Ok(fingerprint) => {
                // The pending Arc moves into the baseline untouched, and the
                // written convention is the one the handoff encoded with.
                self.baseline = Some(SavedBaseline {
                    text: pending.text,
                    fingerprint,
                    line_ending: pending.line_ending,
                });
                self.state = if changed_during_save {
                    FileResourceState::Dirty
                } else {
                    FileResourceState::Clean
                };
                if discard_after_save || (self.pending_close.is_some() && !changed_during_save) {
                    self.pending_close = None;
                    FileResourceCommand::CloseReady
                } else if self.pending_close.is_some() {
                    self.pending_close = None;
                    FileResourceCommand::CloseDecisionRequired
                } else {
                    FileResourceCommand::None
                }
            }
            Err(FileOperationError::Conflict(conflict)) => {
                self.state = FileResourceState::Conflict {
                    actual: conflict.actual,
                };
                if discard_after_save {
                    self.pending_close = None;
                    FileResourceCommand::CloseReady
                } else {
                    FileResourceCommand::ConflictDecisionRequired
                }
            }
            Err(FileOperationError::Missing) => {
                self.state = FileResourceState::Deleted { dirty: true };
                if discard_after_save {
                    self.pending_close = None;
                    FileResourceCommand::CloseReady
                } else {
                    FileResourceCommand::RecreateConfirmationRequired
                }
            }
            Err(error) => {
                self.state = FileResourceState::Error {
                    operation: pending.operation,
                    error,
                    dirty: true,
                };
                if discard_after_save {
                    self.pending_close = None;
                    FileResourceCommand::CloseReady
                } else if self.pending_close.is_some() {
                    FileResourceCommand::CloseBlocked
                } else {
                    FileResourceCommand::None
                }
            }
        }
    }

    pub fn request_close(&mut self) -> FileResourceCommand {
        if self.is_dirty() {
            self.pending_close = Some(PendingClose::AwaitingDecision);
            FileResourceCommand::CloseDecisionRequired
        } else {
            FileResourceCommand::CloseReady
        }
    }

    pub fn resolve_close(
        &mut self,
        decision: CloseDecision,
        text: impl FnOnce() -> String,
    ) -> Result<FileResourceCommand, FileResourceActionError> {
        match decision {
            CloseDecision::Cancel => {
                self.pending_close = None;
                Ok(FileResourceCommand::None)
            }
            CloseDecision::Discard => {
                if self.pending_save.is_some()
                    || matches!(self.state, FileResourceState::Saving { .. })
                {
                    self.pending_close = Some(PendingClose::DiscardAfterSave);
                    Ok(FileResourceCommand::CloseDeferred)
                } else {
                    self.pending_close = None;
                    Ok(FileResourceCommand::CloseReady)
                }
            }
            CloseDecision::Save => {
                if self.pending_save.is_some()
                    || matches!(self.state, FileResourceState::Saving { .. })
                {
                    self.pending_close = Some(PendingClose::Save);
                    return Ok(FileResourceCommand::CloseDeferred);
                }
                if !self.is_dirty() {
                    self.pending_close = None;
                    return Ok(FileResourceCommand::CloseReady);
                }
                self.pending_close = Some(PendingClose::Save);
                self.begin_save(text)
            }
        }
    }

    pub fn resolve_conflict(
        &mut self,
        decision: ConflictDecision,
        text: impl FnOnce() -> String,
    ) -> Result<FileResourceCommand, FileResourceActionError> {
        if self.pending_save.is_some() || matches!(self.state, FileResourceState::Saving { .. }) {
            return Err(FileResourceActionError::Busy);
        }
        let actual = match &self.state {
            FileResourceState::Conflict { actual } => actual.clone(),
            _ => return Err(FileResourceActionError::NotInConflict),
        };
        match decision {
            ConflictDecision::Cancel => {
                self.pending_close = None;
                Ok(FileResourceCommand::None)
            }
            ConflictDecision::Reload => {
                let request = self.start_load(true);
                Ok(FileResourceCommand::Load(request))
            }
            ConflictDecision::Overwrite => {
                let line_ending = self.save_line_ending();
                Ok(FileResourceCommand::Save(self.start_save(
                    text(),
                    FileSaveTarget::Existing { expected: actual },
                    FileResourceOperation::Overwrite,
                    line_ending,
                )))
            }
        }
    }

    pub fn resolve_deleted(
        &mut self,
        decision: RecreateDecision,
        text: impl FnOnce() -> String,
    ) -> Result<FileResourceCommand, FileResourceActionError> {
        if self.pending_save.is_some() || matches!(self.state, FileResourceState::Saving { .. }) {
            return Err(FileResourceActionError::Busy);
        }
        if self.readonly {
            return Err(FileResourceActionError::NotLoaded);
        }
        if !matches!(self.state, FileResourceState::Deleted { .. }) {
            return Err(FileResourceActionError::NotDeleted);
        }
        match decision {
            RecreateDecision::Cancel => {
                self.pending_close = None;
                Ok(FileResourceCommand::None)
            }
            RecreateDecision::Recreate => {
                let line_ending = self.save_line_ending();
                Ok(FileResourceCommand::Save(self.start_save(
                    text(),
                    FileSaveTarget::RecreateConfirmed,
                    FileResourceOperation::Recreate,
                    line_ending,
                )))
            }
        }
    }

    fn start_load(&mut self, discards_edits: bool) -> FileLoadRequest {
        self.load_generation = self.load_generation.wrapping_add(1);
        self.stat_generation = self.stat_generation.wrapping_add(1);
        self.pending_load_discards_edits = discards_edits;
        self.state = FileResourceState::Loading {
            generation: self.load_generation,
        };
        FileLoadRequest {
            workspace_id: self.workspace_id.clone(),
            file_id: self.file_id.clone(),
            generation: self.load_generation,
        }
    }

    fn start_save(
        &mut self,
        text: String,
        target: FileSaveTarget,
        operation: FileResourceOperation,
        line_ending: LineEnding,
    ) -> FileSaveRequest {
        self.save_generation = self.save_generation.wrapping_add(1);
        self.stat_generation = self.stat_generation.wrapping_add(1);
        // One materialized buffer, wrapped once. The request and the pending
        // write share the allocation, so the handoff copies no bytes.
        let text = Arc::new(text);
        let request = FileSaveRequest {
            workspace_id: self.workspace_id.clone(),
            file_id: self.file_id.clone(),
            generation: self.save_generation,
            text: text.clone(),
            line_ending,
            target,
        };
        self.pending_save = Some(PendingSave {
            generation: request.generation,
            text,
            line_ending,
            operation,
        });
        self.state = FileResourceState::Saving {
            generation: request.generation,
        };
        request
    }

    /// The convention the next write must reproduce on disk.
    ///
    /// Every caller rejects a resource that never loaded, so a started write
    /// always has a baseline; `None` is the fallback for the defensive path.
    fn save_line_ending(&self) -> LineEnding {
        self.baseline
            .as_ref()
            .map_or(LineEnding::None, |baseline| baseline.line_ending)
    }
}
