//! Instrumented `FileResource` adapter around `octarium_domain::files::FileResource`.
use std::ops::{Deref, DerefMut};

use octarium_domain::files::resource::{
    CloseDecision, ConflictDecision, FileResourceActionError, FileResourceCommand,
    FileResourceState, RecreateDecision,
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
mod tests {
    mod batch_approval {
        use super::super::FileResourceState;
        use octarium_domain::files::resource::BatchApproval;

        #[test]
        fn approval_rejects_any_new_edit_revision_even_after_undo() {
            assert!(BatchApproval::Discard(7).valid(7, &FileResourceState::Dirty));
            assert!(!BatchApproval::Discard(7).valid(8, &FileResourceState::Clean));
            assert!(!BatchApproval::Saved(7).valid(8, &FileResourceState::Clean));
            assert!(!BatchApproval::AutoClean(7).valid(7, &FileResourceState::Dirty));
            assert!(
                !BatchApproval::Discard(7).valid(7, &FileResourceState::Saving { generation: 3 })
            );
        }
    }

    use std::sync::Arc;

    use octarium_domain::{
        files::{
            EditableText, FileFingerprint, FileOperationError, LineEnding,
            resource::{FileResourceOperation, FileSaveTarget},
        },
        workspace::{WorkspaceFileId, WorkspaceId},
    };

    use super::{
        CloseDecision, ConflictDecision, FileResource, FileResourceActionError,
        FileResourceCommand, FileResourceState, RecreateDecision,
    };
    fn fingerprint(size: u64, modified_nanos: u128) -> FileFingerprint {
        FileFingerprint {
            size,
            modified_nanos: Some(modified_nanos),
            identity: None,
            content_digest: [0; 32],
        }
    }

    fn resource() -> FileResource {
        let workspace_id = WorkspaceId::new();
        FileResource::new(workspace_id, WorkspaceFileId::new("src/main.rs").unwrap())
    }

    fn loaded(text: &str, fingerprint: FileFingerprint) -> EditableText {
        loaded_with(text, fingerprint, LineEnding::Lf)
    }

    fn loaded_with(
        text: &str,
        fingerprint: FileFingerprint,
        line_ending: LineEnding,
    ) -> EditableText {
        EditableText {
            file_id: WorkspaceFileId::new("src/main.rs").unwrap(),
            text: text.to_owned(),
            fingerprint,
            line_ending,
            logical_lines: 1,
        }
    }

    fn load(resource: &mut FileResource, text: &str, fingerprint: FileFingerprint) {
        load_with(resource, text, fingerprint, LineEnding::Lf);
    }

    fn load_with(
        resource: &mut FileResource,
        text: &str,
        fingerprint: FileFingerprint,
        line_ending: LineEnding,
    ) {
        let request = resource.begin_load().unwrap();
        assert!(matches!(
            resource.finish_load(
                request.generation,
                Ok(loaded_with(text, fingerprint, line_ending))
            ),
            FileResourceCommand::ReplaceText(_)
        ));
    }

    /// A one-shot buffer provider for a call that may start a write.
    fn text(value: &str) -> impl FnOnce() -> String + '_ {
        move || value.to_owned()
    }

    /// Completes a save with the removed `current_text` parameter's meaning:
    /// compare the caller's text against the in-flight save text.
    fn finish(
        resource: &mut FileResource,
        generation: u64,
        result: Result<FileFingerprint, FileOperationError>,
        current_text: &str,
    ) -> FileResourceCommand {
        let changed = resource
            .pending_save_text()
            .is_some_and(|pending| pending != current_text);
        resource.finish_save(generation, result, changed)
    }

    #[test]
    fn dirty_save_and_close_wait_for_matching_success() {
        let mut resource = resource();
        load(&mut resource, "original", fingerprint(8, 1));
        resource.observe_text("changed");
        assert_eq!(resource.state(), &FileResourceState::Dirty);
        assert_eq!(
            resource.request_close(),
            FileResourceCommand::CloseDecisionRequired
        );
        let FileResourceCommand::Save(request) = resource
            .resolve_close(CloseDecision::Save, text("changed"))
            .unwrap()
        else {
            panic!("save decision should create a save request");
        };
        assert!(matches!(request.target, FileSaveTarget::Existing { .. }));
        assert_eq!(
            finish(
                &mut resource,
                request.generation - 1,
                Ok(fingerprint(7, 2)),
                "changed"
            ),
            FileResourceCommand::IgnoredStale
        );
        assert_eq!(
            finish(
                &mut resource,
                request.generation,
                Ok(fingerprint(7, 2)),
                "changed"
            ),
            FileResourceCommand::CloseReady
        );
        assert_eq!(resource.state(), &FileResourceState::Clean);
    }

    #[test]
    fn edits_during_save_remain_dirty_and_prevent_close() {
        let mut resource = resource();
        load(&mut resource, "original", fingerprint(8, 1));
        resource.observe_text("first edit");
        resource.request_close();
        let FileResourceCommand::Save(request) = resource
            .resolve_close(CloseDecision::Save, text("first edit"))
            .unwrap()
        else {
            panic!("expected save request");
        };
        resource.observe_text("second edit");
        assert_eq!(
            finish(
                &mut resource,
                request.generation,
                Ok(fingerprint(10, 2)),
                "second edit"
            ),
            FileResourceCommand::CloseDecisionRequired
        );
        assert_eq!(resource.state(), &FileResourceState::Dirty);
    }

    #[test]
    fn interleaved_stat_cannot_replace_pending_save_or_its_baseline() {
        let mut resource = resource();
        let original = fingerprint(8, 1);
        load(&mut resource, "original", original.clone());
        resource.observe_text("local");
        let stat = resource.begin_stat().unwrap();
        let FileResourceCommand::Save(save) = resource.begin_save(text("local")).unwrap() else {
            panic!("one save request expected");
        };
        assert_eq!(save.target, FileSaveTarget::Existing { expected: original });
        assert_eq!(resource.begin_stat(), Err(FileResourceActionError::Busy));
        assert_eq!(
            resource.finish_stat(stat.generation, Ok(fingerprint(8, 2))),
            FileResourceCommand::IgnoredStale
        );
        assert_eq!(
            resource.resolve_conflict(ConflictDecision::Overwrite, text("local")),
            Err(FileResourceActionError::Busy)
        );
        assert_eq!(
            resource.state(),
            &FileResourceState::Saving {
                generation: save.generation
            }
        );
        let written = fingerprint(5, 3);
        assert_eq!(
            finish(&mut resource, save.generation, Ok(written.clone()), "local"),
            FileResourceCommand::None
        );
        assert_eq!(resource.state(), &FileResourceState::Clean);
        assert_eq!(resource.baseline().unwrap().fingerprint, written);
        assert_eq!(resource.baseline().unwrap().text.as_str(), "local");
        let next_stat = resource.begin_stat().unwrap();
        assert_eq!(
            resource.finish_stat(next_stat.generation, Ok(written)),
            FileResourceCommand::None
        );
    }

    #[test]
    fn external_change_requires_reload_or_second_checked_overwrite() {
        let mut resource = resource();
        load(&mut resource, "original", fingerprint(8, 1));
        resource.observe_text("local");
        let stat = resource.begin_stat().unwrap();
        assert_eq!(
            resource.finish_stat(stat.generation, Ok(fingerprint(9, 2))),
            FileResourceCommand::ConflictDecisionRequired
        );
        let FileResourceCommand::Save(request) = resource
            .resolve_conflict(ConflictDecision::Overwrite, text("local"))
            .unwrap()
        else {
            panic!("overwrite should create a save request");
        };
        assert_eq!(
            request.target,
            FileSaveTarget::Existing {
                expected: fingerprint(9, 2)
            }
        );

        finish(
            &mut resource,
            request.generation,
            Err(FileOperationError::conflict(
                fingerprint(9, 2),
                fingerprint(10, 3),
            )),
            "local",
        );
        assert_eq!(
            resource.state(),
            &FileResourceState::Conflict {
                actual: fingerprint(10, 3)
            }
        );
        let FileResourceCommand::Load(reload) = resource
            .resolve_conflict(ConflictDecision::Reload, text("local"))
            .unwrap()
        else {
            panic!("reload should create a load request");
        };
        assert_eq!(
            resource.finish_load(reload.generation, Ok(loaded("external", fingerprint(8, 4)))),
            FileResourceCommand::ReplaceText("external".to_owned())
        );
        assert_eq!(resource.state(), &FileResourceState::Clean);
    }

    #[test]
    fn deletion_requires_confirmed_recreation_and_preserves_buffer() {
        let mut resource = resource();
        load(&mut resource, "original", fingerprint(8, 1));
        resource.observe_text("local");
        let stat = resource.begin_stat().unwrap();
        resource.finish_stat(stat.generation, Err(FileOperationError::Missing));
        assert_eq!(
            resource.state(),
            &FileResourceState::Deleted { dirty: true }
        );
        assert_eq!(
            resource.begin_save(text("local")).unwrap(),
            FileResourceCommand::RecreateConfirmationRequired
        );
        let FileResourceCommand::Save(request) = resource
            .resolve_deleted(RecreateDecision::Recreate, text("local"))
            .unwrap()
        else {
            panic!("recreate confirmation should create a save request");
        };
        assert_eq!(request.target, FileSaveTarget::RecreateConfirmed);
        assert_eq!(
            finish(
                &mut resource,
                request.generation,
                Ok(fingerprint(5, 2)),
                "local"
            ),
            FileResourceCommand::None
        );
        assert_eq!(resource.state(), &FileResourceState::Clean);
    }

    #[test]
    fn discard_and_cancel_are_explicit_close_transitions() {
        let mut resource = resource();
        load(&mut resource, "original", fingerprint(8, 1));
        resource.observe_text("changed");
        resource.request_close();
        assert_eq!(
            resource
                .resolve_close(CloseDecision::Cancel, text("changed"))
                .unwrap(),
            FileResourceCommand::None
        );
        assert_eq!(resource.state(), &FileResourceState::Dirty);
        resource.request_close();
        assert_eq!(
            resource
                .resolve_close(CloseDecision::Discard, text("changed"))
                .unwrap(),
            FileResourceCommand::CloseReady
        );
    }

    #[test]
    fn discard_during_save_defers_close_until_matching_success() {
        let mut resource = resource();
        load(&mut resource, "original", fingerprint(8, 1));
        resource.observe_text("changed");
        assert_eq!(
            resource.request_close(),
            FileResourceCommand::CloseDecisionRequired
        );
        let FileResourceCommand::Save(save) = resource
            .resolve_close(CloseDecision::Save, text("changed"))
            .unwrap()
        else {
            panic!("save request")
        };

        assert_eq!(
            resource.request_close(),
            FileResourceCommand::CloseDecisionRequired
        );
        assert_eq!(
            resource
                .resolve_close(CloseDecision::Save, text("changed"))
                .unwrap(),
            FileResourceCommand::CloseDeferred
        );
        assert_eq!(
            resource.request_close(),
            FileResourceCommand::CloseDecisionRequired
        );
        assert_eq!(
            resource
                .resolve_close(CloseDecision::Discard, text("changed"))
                .unwrap(),
            FileResourceCommand::CloseDeferred
        );
        assert_eq!(
            finish(
                &mut resource,
                save.generation - 1,
                Ok(fingerprint(7, 2)),
                "changed"
            ),
            FileResourceCommand::IgnoredStale
        );
        assert_eq!(
            resource.state(),
            &FileResourceState::Saving {
                generation: save.generation
            }
        );
        let written = fingerprint(7, 3);
        assert_eq!(
            finish(
                &mut resource,
                save.generation,
                Ok(written.clone()),
                "changed"
            ),
            FileResourceCommand::CloseReady
        );
        assert_eq!(resource.state(), &FileResourceState::Clean);
        assert_eq!(resource.baseline().unwrap().fingerprint, written);
    }

    #[test]
    fn deferred_discard_processes_conflict_before_close() {
        let mut resource = resource();
        let original = fingerprint(8, 1);
        load(&mut resource, "original", original.clone());
        resource.observe_text("changed");
        let FileResourceCommand::Save(save) = resource.begin_save(text("changed")).unwrap() else {
            panic!("save request")
        };
        resource.request_close();
        assert_eq!(
            resource
                .resolve_close(CloseDecision::Discard, text("changed"))
                .unwrap(),
            FileResourceCommand::CloseDeferred
        );

        let actual = fingerprint(9, 2);
        assert_eq!(
            finish(
                &mut resource,
                save.generation,
                Err(FileOperationError::conflict(
                    original.clone(),
                    actual.clone(),
                )),
                "changed",
            ),
            FileResourceCommand::CloseReady
        );
        assert_eq!(resource.state(), &FileResourceState::Conflict { actual });
        assert_eq!(resource.baseline().unwrap().fingerprint, original);
    }

    #[test]
    fn deferred_discard_processes_write_failure_before_close() {
        let mut resource = resource();
        load(&mut resource, "original", fingerprint(8, 1));
        resource.observe_text("changed");
        let FileResourceCommand::Save(save) = resource.begin_save(text("changed")).unwrap() else {
            panic!("save request")
        };
        resource.request_close();
        assert_eq!(
            resource
                .resolve_close(CloseDecision::Discard, text("changed"))
                .unwrap(),
            FileResourceCommand::CloseDeferred
        );

        let error = FileOperationError::WriteFailed("disk full".into());
        assert_eq!(
            finish(
                &mut resource,
                save.generation,
                Err(error.clone()),
                "changed"
            ),
            FileResourceCommand::CloseReady
        );
        assert_eq!(
            resource.state(),
            &FileResourceState::Error {
                operation: FileResourceOperation::Save,
                error,
                dirty: true,
            }
        );
    }

    #[test]
    fn stale_load_and_stat_generations_are_ignored() {
        let mut resource = resource();
        let first = resource.begin_load().unwrap();
        let second = resource.begin_load().unwrap();
        assert_eq!(
            resource.finish_load(first.generation, Ok(loaded("old", fingerprint(3, 1)))),
            FileResourceCommand::IgnoredStale
        );
        resource.finish_load(second.generation, Ok(loaded("new", fingerprint(3, 2))));
        let first_stat = resource.begin_stat().unwrap();
        let second_stat = resource.begin_stat().unwrap();
        assert_eq!(
            resource.finish_stat(first_stat.generation, Err(FileOperationError::Missing)),
            FileResourceCommand::IgnoredStale
        );
        assert_eq!(
            resource.finish_stat(second_stat.generation, Ok(fingerprint(3, 2))),
            FileResourceCommand::None
        );
    }

    #[test]
    fn dirty_load_is_rejected_and_pending_reload_yields_to_an_edit() {
        let mut resource = resource();
        load(&mut resource, "original", fingerprint(8, 1));
        resource.observe_text("local");
        assert!(resource.begin_load().is_err());
        resource.observe_text("original");
        let pending = resource.begin_load().unwrap();
        resource.observe_text("edited while loading");
        assert_eq!(resource.state(), &FileResourceState::Dirty);
        assert_eq!(
            resource.finish_load(
                pending.generation,
                Ok(loaded("external", fingerprint(8, 2)))
            ),
            FileResourceCommand::IgnoredStale
        );
        assert_eq!(resource.baseline().unwrap().text.as_str(), "original");
    }

    #[test]
    fn an_edit_during_confirmed_reload_invalidates_it_even_at_baseline_text() {
        let mut resource = resource();
        load(&mut resource, "original", fingerprint(8, 1));
        resource.observe_text("local");
        let stat = resource.begin_stat().unwrap();
        resource.finish_stat(stat.generation, Ok(fingerprint(8, 2)));
        let FileResourceCommand::Load(reload) = resource
            .resolve_conflict(ConflictDecision::Reload, text("local"))
            .unwrap()
        else {
            panic!("reload request")
        };
        resource.observe_text("original");
        assert_eq!(
            resource.finish_load(reload.generation, Ok(loaded("external", fingerprint(8, 3)))),
            FileResourceCommand::IgnoredStale
        );
        assert_eq!(resource.state(), &FileResourceState::Dirty);
        assert_eq!(resource.baseline().unwrap().text.as_str(), "original");
    }

    #[test]
    fn retargeted_load_keeps_the_registry_identity() {
        let mut resource = resource();
        let pending = resource.begin_load().unwrap();
        let mut different = loaded("external", fingerprint(8, 1));
        different.file_id = WorkspaceFileId::new("other.txt").unwrap();
        assert_eq!(
            resource.finish_load(pending.generation, Ok(different)),
            FileResourceCommand::None
        );
        assert_eq!(
            resource.file_id(),
            &WorkspaceFileId::new("src/main.rs").unwrap()
        );
        assert!(resource.baseline().is_none());
        assert!(matches!(
            resource.state(),
            FileResourceState::Error {
                error: FileOperationError::Denied,
                ..
            }
        ));
    }

    #[test]
    fn cancelling_conflict_and_recreate_clears_pending_close() {
        let mut resource = resource();
        load(&mut resource, "original", fingerprint(8, 1));
        resource.observe_text("local");
        resource.request_close();
        let FileResourceCommand::Save(save) = resource
            .resolve_close(CloseDecision::Save, text("local"))
            .unwrap()
        else {
            panic!("save request")
        };
        finish(
            &mut resource,
            save.generation,
            Err(FileOperationError::conflict(
                fingerprint(8, 1),
                fingerprint(9, 2),
            )),
            "local",
        );
        resource
            .resolve_conflict(ConflictDecision::Cancel, text("local"))
            .unwrap();
        let FileResourceCommand::Save(save) = resource
            .resolve_conflict(ConflictDecision::Overwrite, text("local"))
            .unwrap()
        else {
            panic!("overwrite request")
        };
        assert_eq!(
            finish(
                &mut resource,
                save.generation,
                Ok(fingerprint(5, 3)),
                "local"
            ),
            FileResourceCommand::None
        );

        resource.observe_text("another edit");
        resource.request_close();
        let FileResourceCommand::Save(save) = resource
            .resolve_close(CloseDecision::Save, text("another edit"))
            .unwrap()
        else {
            panic!("save request")
        };
        finish(
            &mut resource,
            save.generation,
            Err(FileOperationError::Missing),
            "another edit",
        );
        resource
            .resolve_deleted(RecreateDecision::Cancel, text("another edit"))
            .unwrap();
        let FileResourceCommand::Save(save) = resource
            .resolve_deleted(RecreateDecision::Recreate, text("another edit"))
            .unwrap()
        else {
            panic!("recreate request")
        };
        assert_eq!(
            finish(
                &mut resource,
                save.generation,
                Ok(fingerprint(12, 4)),
                "another edit"
            ),
            FileResourceCommand::None
        );
    }

    #[test]
    fn save_handoff_materializes_the_buffer_only_once() {
        use std::cell::Cell;

        let mut resource = resource();
        load(&mut resource, "original", fingerprint(8, 1));

        let clean_calls = Cell::new(0);
        assert_eq!(
            resource.begin_save(|| {
                clean_calls.set(clean_calls.get() + 1);
                String::new()
            }),
            Ok(FileResourceCommand::None)
        );
        assert_eq!(clean_calls.get(), 0, "a clean buffer starts no write");

        resource.observe_text("changed");
        let calls = Cell::new(0);
        let command = resource
            .begin_save(|| {
                calls.set(calls.get() + 1);
                "changed".to_owned()
            })
            .unwrap();
        assert_eq!(calls.get(), 1, "a write handoff copies the buffer once");
        let FileResourceCommand::Save(request) = command else {
            panic!("a dirty buffer should produce a save request");
        };
        assert_eq!(request.text.as_str(), "changed");
        assert_eq!(resource.pending_save_text(), Some("changed"));

        let busy_calls = Cell::new(0);
        assert_eq!(
            resource.begin_save(|| {
                busy_calls.set(busy_calls.get() + 1);
                String::new()
            }),
            Err(FileResourceActionError::Busy)
        );
        assert_eq!(busy_calls.get(), 0, "a busy buffer starts no second write");

        assert_eq!(
            resource.finish_save(request.generation, Ok(fingerprint(7, 2)), false),
            FileResourceCommand::None
        );
        assert_eq!(resource.pending_save_text(), None);
        assert_eq!(resource.state(), &FileResourceState::Clean);
        // One materialized buffer, shared: the request and the replacement
        // baseline point at the same allocation, so nothing is copied twice.
        assert!(
            Arc::ptr_eq(&request.text, &resource.baseline().unwrap().text),
            "the save handoff must share one buffer allocation"
        );
    }

    #[test]
    fn save_handoff_carries_the_baseline_line_ending() {
        let mut resource = resource();
        load_with(
            &mut resource,
            "a\r\nb\r\n",
            fingerprint(9, 1),
            LineEnding::CrLf,
        );
        resource.observe_text("a\r\nb\r\nc");
        let FileResourceCommand::Save(request) = resource
            .begin_save(text("a\r\nb\r\nc"))
            .expect("a dirty CRLF buffer should produce a save request")
        else {
            panic!("a dirty CRLF buffer should produce a save request");
        };
        assert_eq!(request.line_ending, LineEnding::CrLf);
        assert_eq!(
            resource.finish_save(request.generation, Ok(fingerprint(10, 2)), false),
            FileResourceCommand::None
        );

        // The written convention becomes the next baseline, and the baseline
        // keeps the logical buffer instead of a fresh read of disk.
        let baseline = resource.baseline().unwrap();
        assert_eq!(baseline.line_ending, LineEnding::CrLf);
        assert_eq!(baseline.text.as_str(), "a\r\nb\r\nc");
        assert!(Arc::ptr_eq(&request.text, &baseline.text));

        // A later save reuses the stored convention rather than re-detecting it.
        resource.observe_text("a\r\nb\r\nc\r\nd");
        let FileResourceCommand::Save(second) =
            resource.begin_save(text("a\r\nb\r\nc\r\nd")).unwrap()
        else {
            panic!("the second save should produce a request");
        };
        assert_eq!(second.line_ending, LineEnding::CrLf);
    }

    #[test]
    fn overwrite_and_recreate_reuse_the_stored_line_ending() {
        let mut resource = resource();
        load_with(
            &mut resource,
            "original\r\n",
            fingerprint(10, 1),
            LineEnding::CrLf,
        );
        resource.observe_text("local");
        let stat = resource.begin_stat().unwrap();
        assert_eq!(
            resource.finish_stat(stat.generation, Ok(fingerprint(11, 2))),
            FileResourceCommand::ConflictDecisionRequired
        );
        let FileResourceCommand::Save(overwrite) = resource
            .resolve_conflict(ConflictDecision::Overwrite, text("local"))
            .unwrap()
        else {
            panic!("overwrite should produce a save request");
        };
        assert_eq!(overwrite.line_ending, LineEnding::CrLf);
        let _ = resource.finish_save(
            overwrite.generation,
            Err(FileOperationError::Missing),
            false,
        );

        let FileResourceCommand::Save(recreate) = resource
            .resolve_deleted(RecreateDecision::Recreate, text("local"))
            .unwrap()
        else {
            panic!("recreate should produce a save request");
        };
        assert_eq!(recreate.line_ending, LineEnding::CrLf);
    }

    #[test]
    fn overwrite_and_recreate_handoffs_materialize_once_and_cancels_do_not() {
        use std::cell::Cell;

        let mut resource = resource();
        load(&mut resource, "original", fingerprint(8, 1));
        resource.observe_text("local");
        let stat = resource.begin_stat().unwrap();
        assert_eq!(
            resource.finish_stat(stat.generation, Ok(fingerprint(9, 2))),
            FileResourceCommand::ConflictDecisionRequired
        );

        let cancel_calls = Cell::new(0);
        resource
            .resolve_conflict(ConflictDecision::Cancel, || {
                cancel_calls.set(cancel_calls.get() + 1);
                String::new()
            })
            .unwrap();
        assert_eq!(
            cancel_calls.get(),
            0,
            "cancelling a conflict starts no write"
        );

        let overwrite_calls = Cell::new(0);
        let command = resource
            .resolve_conflict(ConflictDecision::Overwrite, || {
                overwrite_calls.set(overwrite_calls.get() + 1);
                "local".to_owned()
            })
            .unwrap();
        assert_eq!(overwrite_calls.get(), 1);
        let FileResourceCommand::Save(save) = command else {
            panic!("overwrite should produce a save request");
        };
        assert_eq!(
            resource.finish_save(save.generation, Ok(fingerprint(5, 3)), false),
            FileResourceCommand::None
        );
        assert_eq!(resource.state(), &FileResourceState::Clean);

        resource.observe_text("after recreate");
        let stat = resource.begin_stat().unwrap();
        resource.finish_stat(stat.generation, Err(FileOperationError::Missing));
        assert_eq!(
            resource.state(),
            &FileResourceState::Deleted { dirty: true }
        );

        let recreate_cancel_calls = Cell::new(0);
        resource
            .resolve_deleted(RecreateDecision::Cancel, || {
                recreate_cancel_calls.set(recreate_cancel_calls.get() + 1);
                String::new()
            })
            .unwrap();
        assert_eq!(recreate_cancel_calls.get(), 0);

        let recreate_calls = Cell::new(0);
        let command = resource
            .resolve_deleted(RecreateDecision::Recreate, || {
                recreate_calls.set(recreate_calls.get() + 1);
                "after recreate".to_owned()
            })
            .unwrap();
        assert_eq!(recreate_calls.get(), 1);
        assert!(matches!(command, FileResourceCommand::Save(_)));
    }

    #[test]
    fn close_decisions_never_materialize_the_buffer() {
        use std::cell::Cell;

        let mut resource = resource();
        load(&mut resource, "original", fingerprint(8, 1));

        let clean_calls = Cell::new(0);
        assert_eq!(
            resource
                .resolve_close(CloseDecision::Save, || {
                    clean_calls.set(clean_calls.get() + 1);
                    String::new()
                })
                .unwrap(),
            FileResourceCommand::CloseReady
        );
        assert_eq!(
            clean_calls.get(),
            0,
            "a clean buffer closes without a write"
        );

        resource.observe_text("changed");
        assert_eq!(
            resource.request_close(),
            FileResourceCommand::CloseDecisionRequired
        );
        let cancel_calls = Cell::new(0);
        assert_eq!(
            resource
                .resolve_close(CloseDecision::Cancel, || {
                    cancel_calls.set(cancel_calls.get() + 1);
                    String::new()
                })
                .unwrap(),
            FileResourceCommand::None
        );
        assert_eq!(cancel_calls.get(), 0);
        assert_eq!(resource.state(), &FileResourceState::Dirty);

        assert_eq!(
            resource.request_close(),
            FileResourceCommand::CloseDecisionRequired
        );
        let discard_calls = Cell::new(0);
        assert_eq!(
            resource
                .resolve_close(CloseDecision::Discard, || {
                    discard_calls.set(discard_calls.get() + 1);
                    String::new()
                })
                .unwrap(),
            FileResourceCommand::CloseReady
        );
        assert_eq!(discard_calls.get(), 0);
    }
}
