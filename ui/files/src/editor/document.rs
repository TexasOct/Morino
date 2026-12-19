//! One canonical buffer and the existing FileResource transition owner. Draft
//! commits/removals are ordered per retained document without dedicated per-file OS threads.
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

use octarium_api::{WorkspaceKey, files::FilesClientPersistence, identity::FileKey};
use octarium_domain::files::{DraftSourceState, FileDraft};
use octarium_domain::{
    files::{
        CloseDecision, ConflictDecision, FileImage, FileOperationError, FileResource,
        FileResourceCommand, FileResourceState, LineEnding, RecreateDecision, SavedBaseline,
        is_image_path,
    },
    workspace::WorkspaceFileId,
};

use super::{
    EditorAction,
    access::{Operation, Reply},
};

#[derive(Clone, Debug)]
pub struct DocumentImage(pub Arc<FileImage>);

impl PartialEq for DocumentImage {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
            || (self.0.file_id() == other.0.file_id()
                && self.0.fingerprint() == other.0.fingerprint())
    }
}

#[derive(Clone, PartialEq)]
pub struct DocumentView {
    pub workspace: WorkspaceKey,
    pub file: WorkspaceFileId,
    pub incarnation: u64,
    pub revision: u64,
    pub edit_version: u64,
    pub text: String,
    pub image: Option<DocumentImage>,
    pub status: String,
    /// An actual source or recovered draft has supplied a buffer. Once
    /// admitted, keep it mounted through reloads, conflicts and deletion.
    pub loaded: bool,
    pub loading: bool,
    pub editable: bool,
    pub dirty: bool,
    pub saving: bool,
    pub save_completions: u64,
    pub conflict: bool,
    pub deleted: bool,
    pub close_requested: bool,
    pub error: Option<String>,
}

enum DraftOperation {
    Store(Box<FileDraft>),
    Remove(u64),
}
impl Drop for Document {
    fn drop(&mut self) {
        // Keep the last immutable draft operation behind earlier accepted
        // writes without joining its writer on the presentation thread.
        if let Some((operation_id, operation)) = self.staged.take() {
            // Documents are destroyed on the editor actor, never the UI.
            dispatch_draft_job(
                self.runtime.clone(),
                self.drafts.clone(),
                self.key.clone(),
                self.write_lock.clone(),
                self.in_flight.clone(),
                self.complete.clone(),
                self.wake.clone(),
                operation_id,
                operation,
            );
        }
    }
}
pub(crate) struct DraftResult {
    operation: u64,
    revision: u64,
    removed: bool,
    result: Result<(), String>,
}

type FallbackDraftJob = Box<dyn FnOnce() + Send>;

fn fallback_draft_sender() -> Result<mpsc::Sender<FallbackDraftJob>, String> {
    static FALLBACK: OnceLock<Result<mpsc::Sender<FallbackDraftJob>, String>> = OnceLock::new();
    let res = FALLBACK.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<FallbackDraftJob>();
        std::thread::Builder::new()
            .name("octarium-file-drafts".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            })
            .map(|_| tx)
            .map_err(|error| error.to_string())
    });
    res.as_ref().cloned().map_err(Clone::clone)
}

#[allow(clippy::too_many_arguments)]
fn dispatch_draft_job(
    runtime: Option<tokio::runtime::Handle>,
    store: Arc<dyn FilesClientPersistence>,
    owner: FileKey,
    write_lock: Arc<Mutex<()>>,
    in_flight: Arc<AtomicBool>,
    complete: Arc<dyn Fn(DraftResult) + Send + Sync>,
    wake: Option<Arc<tokio::sync::Notify>>,
    operation_id: u64,
    operation: DraftOperation,
) {
    let job = move || {
        let _guard = write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (revision, removed, result) = match operation {
            DraftOperation::Store(draft) => (
                draft.revision,
                false,
                store
                    .store_file(&owner, *draft)
                    .map(|_| ())
                    .map_err(|e| e.to_string()),
            ),
            DraftOperation::Remove(revision) => (
                revision,
                true,
                store
                    .remove_file(&owner, revision)
                    .map_err(|e| e.to_string()),
            ),
        };
        in_flight.store(false, Ordering::Release);
        complete(DraftResult {
            operation: operation_id,
            revision,
            removed,
            result,
        });
        if let Some(wake) = wake {
            wake.notify_one();
        }
    };
    if let Some(handle) = runtime {
        handle.spawn_blocking(job);
    } else if let Ok(sender) = fallback_draft_sender() {
        let _ = sender.send(Box::new(job));
    }
}

pub(super) struct Document {
    pub(super) file: WorkspaceFileId,
    pub(super) incarnation: u64,
    pub(super) closed: bool,
    key: FileKey,
    resource: FileResource,
    text: String,
    image: Option<DocumentImage>,
    revision: u64,
    edit_version: u64,
    save_completions: u64,
    loaded: bool,
    close_requested: bool,
    close_after_retirement: bool,
    error: Option<String>,
    drafts: Arc<dyn FilesClientPersistence>,
    runtime: Option<tokio::runtime::Handle>,
    write_lock: Arc<Mutex<()>>,
    in_flight: Arc<AtomicBool>,
    complete: Arc<dyn Fn(DraftResult) + Send + Sync>,
    wake: Option<Arc<tokio::sync::Notify>>,
    staged: Option<(u64, DraftOperation)>,
    draft_sequence: u64,
    retirement: Option<u64>,
}

impl Document {
    pub(super) fn new(
        workspace: WorkspaceKey,
        file: WorkspaceFileId,
        incarnation: u64,
        drafts: Arc<dyn FilesClientPersistence>,
        complete: Arc<dyn Fn(DraftResult) + Send + Sync>,
    ) -> Result<Self, String> {
        let key = FileKey {
            workspace,
            file: file.clone(),
        };
        let runtime = tokio::runtime::Handle::try_current().ok();
        if runtime.is_none() {
            fallback_draft_sender()?;
        }
        Ok(Self {
            resource: FileResource::new(key.workspace.workspace.clone(), file.clone()),
            key,
            file,
            incarnation,
            closed: false,
            text: String::new(),
            image: None,
            revision: 0,
            edit_version: 0,
            save_completions: 0,
            loaded: false,
            close_requested: false,
            close_after_retirement: false,
            error: None,
            drafts,
            runtime,
            write_lock: Arc::new(Mutex::new(())),
            in_flight: Arc::new(AtomicBool::new(false)),
            complete,
            wake: None,
            staged: None,
            draft_sequence: 0,
            retirement: None,
        })
    }

    pub(super) fn set_wake(&mut self, wake: Option<Arc<tokio::sync::Notify>>) {
        self.wake = wake;
    }

    pub(super) fn set_drafts(&mut self, drafts: Arc<dyn FilesClientPersistence>) {
        self.drafts = drafts;
        if self.loaded && self.resource.is_dirty() {
            self.persist();
        }
    }
    pub(super) fn load(&mut self) -> Option<Operation> {
        if matches!(self.resource.state(), FileResourceState::Loading { generation } if *generation != 0)
        {
            return None;
        }
        let image = is_image_path(self.file.as_path());
        self.resource.begin_load().ok().map(|request| {
            if image {
                Operation::LoadImage(request)
            } else {
                Operation::Load {
                    request,
                    key: self.key.clone(),
                    drafts: self.drafts.clone(),
                }
            }
        })
    }
    pub(super) fn edit(&mut self, text: String, revision: u64) {
        self.edit_version = self.edit_version.max(revision);
        if !self.loaded || self.resource.is_readonly() {
            self.error = Some("This file cannot accept edits yet".into());
            return;
        }
        // A last native edit may arrive after the close click but before its
        // readonly projection. It invalidates the retirement instead of losing
        // committed input or acknowledging bytes that were never retained.
        if self.close_after_retirement {
            self.close_after_retirement = false;
            self.close_requested = true;
            self.retirement = None;
        }
        self.text = text;
        self.revision = self.revision.saturating_add(1).max(revision);
        self.resource.observe_dirty(
            self.resource
                .baseline()
                .is_none_or(|baseline| baseline.text.as_str() != self.text),
        );
        self.persist();
    }
    pub(super) fn persist(&mut self) {
        if self.close_after_retirement {
            return;
        }
        if !self.loaded {
            return;
        }
        let baseline = self.resource.baseline();
        let operation = if self.resource.is_dirty() {
            let source_state = match self.resource.state() {
                FileResourceState::Conflict { actual } => DraftSourceState::Conflict {
                    actual: actual.clone(),
                },
                FileResourceState::Deleted { .. } => DraftSourceState::Deleted,
                FileResourceState::Error { .. } => DraftSourceState::Failed,
                _ => DraftSourceState::Dirty,
            };
            DraftOperation::Store(Box::new(FileDraft {
                workspace_id: self.key.workspace.workspace.clone(),
                session_id: self.drafts.draft_session(),
                file_id: self.file.clone(),
                revision: self.revision,
                text: self.text.clone(),
                baseline_text: baseline.map(|baseline| baseline.text.as_ref().clone()),
                baseline_fingerprint: baseline.map(|baseline| baseline.fingerprint.clone()),
                line_ending: baseline.map_or(LineEnding::None, |baseline| baseline.line_ending),
                source_state,
            }))
        } else {
            DraftOperation::Remove(self.revision)
        };
        self.stage(operation);
    }
    fn stage(&mut self, operation: DraftOperation) -> u64 {
        self.draft_sequence += 1;
        self.staged = Some((self.draft_sequence, operation));
        self.flush_draft();
        self.draft_sequence
    }
    fn flush_draft(&mut self) {
        if self.staged.is_none() || self.in_flight.swap(true, Ordering::AcqRel) {
            return;
        }
        let Some((operation_id, operation)) = self.staged.take() else {
            self.in_flight.store(false, Ordering::Release);
            return;
        };
        dispatch_draft_job(
            self.runtime.clone(),
            self.drafts.clone(),
            self.key.clone(),
            self.write_lock.clone(),
            self.in_flight.clone(),
            self.complete.clone(),
            self.wake.clone(),
            operation_id,
            operation,
        );
    }
    pub(super) fn close_retiring(&self) -> bool {
        self.close_after_retirement
    }
    pub(super) fn receive(&mut self, receipt: DraftResult) {
        match receipt.result {
            Ok(())
                if receipt.removed
                    && self.close_after_retirement
                    && self.retirement == Some(receipt.operation)
                    && receipt.revision == self.revision =>
            {
                self.closed = true
            }
            Ok(()) => {}
            Err(error) => {
                self.error = Some(format!("Draft persistence failed: {error}"));
                self.close_after_retirement = false;
            }
        }
        self.flush_draft();
    }

    #[cfg(test)]
    pub(super) fn pump(&mut self, sink: &Mutex<Vec<DraftResult>>) {
        while let Some(receipt) = sink.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            self.receive(receipt);
        }
    }
    pub(super) fn action(&mut self, action: EditorAction) -> Option<Operation> {
        if self.close_after_retirement && action != EditorAction::CancelClose {
            self.error = Some("Closing this file; keep it open before another action".into());
            return None;
        }
        self.error = None;
        let result = match action {
            EditorAction::Save => self.resource.begin_save(|| self.text.clone()),
            EditorAction::CheckDisk => {
                return match self.resource.begin_stat() {
                    Ok(request) => Some(Operation::Stat(request)),
                    Err(error) => {
                        self.error = Some(error.to_string());
                        None
                    }
                };
            }
            EditorAction::Close => Ok(self.resource.request_close()),
            EditorAction::SaveAndClose => self
                .resource
                .resolve_close(CloseDecision::Save, || self.text.clone()),
            EditorAction::DiscardAndClose => self
                .resource
                .resolve_close(CloseDecision::Discard, || self.text.clone()),
            EditorAction::CancelClose => {
                self.close_requested = false;
                self.close_after_retirement = false;
                self.retirement = None;
                // A previously admitted retirement may still finish. Requeue
                // this buffer after it so Cancel never erases its recovery.
                self.revision += 1;
                self.persist();
                self.resource
                    .resolve_close(CloseDecision::Cancel, || self.text.clone())
            }
            EditorAction::ReloadConflict => self
                .resource
                .resolve_conflict(ConflictDecision::Reload, || self.text.clone()),
            EditorAction::OverwriteConflict => self
                .resource
                .resolve_conflict(ConflictDecision::Overwrite, || self.text.clone()),
            EditorAction::Recreate => self
                .resource
                .resolve_deleted(RecreateDecision::Recreate, || self.text.clone()),
            EditorAction::RetryLoad => return self.load(),
            EditorAction::Activate => return None,
        };
        match result {
            Ok(command) => self.apply(command),
            Err(error) => {
                self.error = Some(error.to_string());
                None
            }
        }
    }
    fn apply(&mut self, command: FileResourceCommand) -> Option<Operation> {
        match command {
            FileResourceCommand::Load(request) => Some(Operation::Reload(request)),
            FileResourceCommand::Save(request) => Some(Operation::Save(request)),
            FileResourceCommand::ReplaceText(text) => {
                self.image = None;
                self.text = text;
                self.loaded = true;
                self.revision += 1;
                self.persist();
                None
            }
            FileResourceCommand::ReplaceImage(image) => {
                self.text.clear();
                self.image = Some(DocumentImage(Arc::new(image)));
                self.loaded = true;
                self.revision += 1;
                None
            }
            FileResourceCommand::ReplaceTextAndClose(text) => {
                self.text = text;
                self.loaded = true;
                self.revision += 1;
                self.apply(FileResourceCommand::CloseReady)
            }
            FileResourceCommand::CloseReady => {
                self.close_after_retirement = true;
                self.retirement = Some(self.stage(DraftOperation::Remove(self.revision)));
                None
            }
            FileResourceCommand::CloseDecisionRequired | FileResourceCommand::CloseDeferred => {
                self.close_requested = true;
                None
            }
            _ => None,
        }
    }
    pub(super) fn outcome(&mut self, result: Result<Reply, String>) -> Option<Operation> {
        let command = match result {
            Ok(Reply::Restored(generation, draft)) => {
                if !matches!(self.resource.state(), FileResourceState::Loading { generation: current } if *current == generation)
                {
                    return None;
                }
                if let Err(error) = draft.validate(&self.key.workspace.workspace) {
                    self.resource.finish_load(
                        generation,
                        Err(FileOperationError::ReadFailed(error.to_string())),
                    );
                    return None;
                }
                if draft.file_id != self.file || draft.workspace_id != self.key.workspace.workspace
                {
                    self.resource
                        .finish_load(generation, Err(FileOperationError::Denied));
                    return None;
                }
                let baseline = draft.baseline_text.zip(draft.baseline_fingerprint).map(
                    |(text, fingerprint)| SavedBaseline {
                        text: Arc::new(text),
                        fingerprint,
                        line_ending: draft.line_ending,
                    },
                );
                self.resource.restore_draft(baseline, &draft.source_state);
                self.text = draft.text;
                self.revision = draft.revision;
                self.loaded = true;
                return None;
            }
            Ok(Reply::Loaded(generation, result)) => self.resource.finish_load(generation, result),
            Ok(Reply::ImageLoaded(generation, result)) => {
                self.resource.finish_image_load(generation, result)
            }
            Ok(Reply::Saved(generation, result)) => {
                let succeeded = result.is_ok();
                let changed = self
                    .resource
                    .pending_save_text()
                    .is_some_and(|pending| pending != self.text);
                let command = self.resource.finish_save(generation, result, changed);
                if succeeded && !matches!(command, FileResourceCommand::IgnoredStale) {
                    self.save_completions = self.save_completions.wrapping_add(1);
                }
                command
            }
            Ok(Reply::Stat(generation, result)) => self.resource.finish_stat(generation, result),
            Ok(Reply::Resolved(_)) => return None,
            Err(error) => {
                self.error = Some(error);
                return None;
            }
        };
        let next = self.apply(command);
        if !self.close_after_retirement {
            self.persist();
        }
        next
    }
    pub(super) fn saving(&self) -> bool {
        matches!(self.resource.state(), FileResourceState::Saving { .. })
    }
    pub(super) fn view(&self) -> DocumentView {
        let state = self.resource.state();
        let status = match state {
            FileResourceState::Loading { .. } => "Loading",
            FileResourceState::Clean => "Saved",
            FileResourceState::Dirty => "Unsaved changes",
            FileResourceState::Saving { .. } => "Saving…",
            FileResourceState::Conflict { .. } => "Changed on disk — choose Reload or Overwrite",
            FileResourceState::Deleted { .. } => "Deleted on disk — recreate explicitly to save",
            FileResourceState::Error { .. } => "File operation failed",
        };
        let resource_error = if let FileResourceState::Error { error, .. } = state {
            Some(error.to_string())
        } else {
            None
        };
        DocumentView {
            workspace: self.key.workspace.clone(),
            file: self.file.clone(),
            incarnation: self.incarnation,
            revision: self.revision,
            edit_version: self.edit_version,
            text: self.text.clone(),
            image: self.image.clone(),
            status: status.into(),
            loaded: self.loaded,
            loading: matches!(state, FileResourceState::Loading { .. }),
            editable: self.loaded && !self.resource.is_readonly() && !self.close_after_retirement,
            dirty: self.resource.is_dirty(),
            saving: matches!(state, FileResourceState::Saving { .. }),
            save_completions: self.save_completions,
            conflict: matches!(state, FileResourceState::Conflict { .. }),
            deleted: matches!(state, FileResourceState::Deleted { .. }),
            close_requested: self.close_requested,
            error: self.error.clone().or(resource_error),
        }
    }
}
