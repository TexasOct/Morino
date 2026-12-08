//! Instrumented `FileResource` adapter around `octarium_domain::files::FileResource`.
use std::ops::{Deref, DerefMut};

pub(crate) use octarium_domain::files::resource::{
    BatchApproval, CloseDecision, CloseRequest, ConflictDecision, FileLoadRequest,
    FileResourceActionError, FileResourceCommand, FileResourceOperation, FileResourceState,
    FileSaveRequest, FileSaveTarget, FileStatRequest, RecreateDecision, SavedBaseline,
};
use octarium_domain::{
    files::{FileFingerprint, FileOperationError, FileResource as DomainFileResource},
    workspace::{WorkspaceFileId, WorkspaceId},
};

#[derive(Clone, Debug)]
pub struct FileResource {
    inner: DomainFileResource,
    logger: Option<octarium_logging::Logger>,
    log_context: octarium_logging::LogContext,
    save_log_context: octarium_logging::LogContext,
}

impl Deref for FileResource {
    type Target = DomainFileResource;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for FileResource {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl FileResource {
    pub fn new(workspace_id: WorkspaceId, file_id: WorkspaceFileId) -> Self {
        Self {
            inner: DomainFileResource::new(workspace_id, file_id),
            logger: None,
            log_context: Default::default(),
            save_log_context: Default::default(),
        }
    }

    pub fn set_log_context(&mut self, context: octarium_logging::LogContext) {
        self.log_context = context;
    }

    pub fn with_logger(mut self, logger: Option<octarium_logging::Logger>) -> Self {
        self.logger = logger;
        self
    }

    fn record_save_start(&mut self, result: &Result<FileResourceCommand, FileResourceActionError>) {
        if matches!(result, Ok(FileResourceCommand::Save(_))) {
            self.save_log_context = self.log_context.clone();
        }
    }

    pub fn begin_save(
        &mut self,
        text: impl FnOnce() -> String,
    ) -> Result<FileResourceCommand, FileResourceActionError> {
        let result = self.inner.begin_save(text);
        self.record_save_start(&result);
        if let Some(logger) = &self.logger {
            let (context, file_ref) = super::instrumentation::context(
                logger,
                &self.inner.workspace_id().to_string(),
                self.inner.file_id().as_path(),
            );
            logger.emit(
                &super::instrumentation::SAVE_DISPOSITION,
                &if self.log_context.is_empty() {
                    context
                } else {
                    self.log_context.clone()
                },
                |f| {
                    if let Some(reference) = &file_ref {
                        f.reference("file_ref", reference);
                    }
                    f.label(
                        "disposition",
                        match &result {
                            Ok(FileResourceCommand::Save(_)) => "admitted",
                            Ok(FileResourceCommand::ConflictDecisionRequired) => "conflict",
                            Ok(FileResourceCommand::RecreateConfirmationRequired) => "recreate",
                            Err(FileResourceActionError::Busy) => "busy",
                            Err(_) => "not_loaded",
                            Ok(_) => "no_op",
                        },
                    );
                },
            );
        }
        result
    }

    pub fn resolve_close(
        &mut self,
        decision: CloseDecision,
        text: impl FnOnce() -> String,
    ) -> Result<FileResourceCommand, FileResourceActionError> {
        let result = self.inner.resolve_close(decision, text);
        self.record_save_start(&result);
        result
    }

    pub fn resolve_conflict(
        &mut self,
        decision: ConflictDecision,
        text: impl FnOnce() -> String,
    ) -> Result<FileResourceCommand, FileResourceActionError> {
        let result = self.inner.resolve_conflict(decision, text);
        self.record_save_start(&result);
        result
    }

    pub fn resolve_deleted(
        &mut self,
        decision: RecreateDecision,
        text: impl FnOnce() -> String,
    ) -> Result<FileResourceCommand, FileResourceActionError> {
        let result = self.inner.resolve_deleted(decision, text);
        self.record_save_start(&result);
        result
    }

    pub fn finish_save(
        &mut self,
        generation: u64,
        result: Result<FileFingerprint, FileOperationError>,
        changed_during_save: bool,
    ) -> FileResourceCommand {
        let outcome = self
            .inner
            .finish_save(generation, result, changed_during_save);
        if let Some(logger) = &self.logger {
            let (context, file_ref) = super::instrumentation::context(
                logger,
                &self.inner.workspace_id().to_string(),
                self.inner.file_id().as_path(),
            );
            logger.emit(
                if matches!(outcome, FileResourceCommand::IgnoredStale) {
                    &super::instrumentation::SAVE_DISCARDED
                } else {
                    &super::instrumentation::SAVE_ADOPTED
                },
                &if self.save_log_context.is_empty() || generation != self.inner.save_generation() {
                    context
                } else {
                    self.save_log_context.clone()
                },
                |f| {
                    if let Some(reference) = &file_ref {
                        f.reference("file_ref", reference);
                    }
                    f.unsigned("write_generation", generation);
                    f.boolean("changed_during_save", changed_during_save);
                    f.boolean(
                        "dirty_after_adoption",
                        !matches!(self.inner.state(), FileResourceState::Clean),
                    );
                },
            );
        }
        outcome
    }
}

#[cfg(test)]
mod tests;
