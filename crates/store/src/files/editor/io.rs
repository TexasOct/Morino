//! Off-thread workspace file operations for the retained file editor.
//!
//! Every request runs on a background executor thread. The GPUI thread only
//! builds a request and applies the returned outcome, so no filesystem read,
//! write, flush, or digest runs inside render or an interaction handler.
//!
//! An outcome carries the workspace, file, and generation tokens that created
//! its request. The controller compares those tokens against the live resource
//! before applying anything, so a completion that lost the race — a folder
//! closed, a tab closed and reopened, a newer save started — is discarded
//! instead of overwriting current state.

use octarium_domain::{
    files::{
        EditableText, FileFingerprint, FileImage, FileOperationError,
        resource::{FileLoadRequest, FileSaveRequest, FileSaveTarget, FileStatRequest},
        text::encode_line_endings,
    },
    workspace::{WorkspaceFileId, WorkspaceId},
};

use crate::files::service::{WorkspaceError, WorkspaceService};

/// One unit of background filesystem work.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileOpenRequest {
    pub workspace_id: WorkspaceId,
    pub file_id: WorkspaceFileId,
    pub generation: u64,
}

#[derive(Clone, Debug)]
pub enum FileIoRequest {
    ResolveOpen(FileOpenRequest),
    Load(FileLoadRequest),
    LoadImage(FileLoadRequest),
    Stat(FileStatRequest),
    Save(FileSaveRequest),
}

/// The result of one background filesystem request.
#[derive(Clone, Debug)]
pub enum FileIoOutcome {
    OpenResolved {
        workspace_id: WorkspaceId,
        file_id: WorkspaceFileId,
        generation: u64,
        result: Result<WorkspaceFileId, WorkspaceError>,
    },
    Loaded {
        workspace_id: WorkspaceId,
        file_id: WorkspaceFileId,
        generation: u64,
        result: Result<EditableText, FileOperationError>,
    },
    ImageLoaded {
        workspace_id: WorkspaceId,
        file_id: WorkspaceFileId,
        generation: u64,
        result: Result<FileImage, FileOperationError>,
    },
    Stat {
        workspace_id: WorkspaceId,
        file_id: WorkspaceFileId,
        generation: u64,
        result: Result<FileFingerprint, FileOperationError>,
    },
    Saved {
        workspace_id: WorkspaceId,
        file_id: WorkspaceFileId,
        generation: u64,
        result: Result<FileFingerprint, FileOperationError>,
    },
}

impl FileIoOutcome {
    pub fn workspace_id(&self) -> &WorkspaceId {
        match self {
            Self::OpenResolved { workspace_id, .. }
            | Self::Loaded { workspace_id, .. }
            | Self::ImageLoaded { workspace_id, .. }
            | Self::Stat { workspace_id, .. }
            | Self::Saved { workspace_id, .. } => workspace_id,
        }
    }

    pub fn file_id(&self) -> &WorkspaceFileId {
        match self {
            Self::OpenResolved { file_id, .. }
            | Self::Loaded { file_id, .. }
            | Self::ImageLoaded { file_id, .. }
            | Self::Stat { file_id, .. }
            | Self::Saved { file_id, .. } => file_id,
        }
    }
}

/// Runs workspace-owned editor operations, including explicit external files.
///
/// The executor is cheap to clone and runs no I/O until [`Self::run`] is
/// called, so it can be moved into a background task per request.
#[derive(Clone, Debug)]
pub struct FileIoExecutor {
    service: WorkspaceService,
    log_context: octarium_logging::LogContext,
}

impl FileIoExecutor {
    pub fn new(service: WorkspaceService) -> Self {
        Self {
            service,
            log_context: Default::default(),
        }
    }

    pub fn with_log_context(mut self, context: octarium_logging::LogContext) -> Self {
        self.log_context = context;
        self
    }
    pub fn service(&self) -> &WorkspaceService {
        &self.service
    }

    /// Runs one request to completion on the calling thread.
    ///
    /// Call this from a background executor task only. `stat_file` hashes the
    /// whole file, and both save paths flush and sync before they report
    /// success, so a UI-thread call would stall interaction.
    pub fn run(&self, request: FileIoRequest) -> FileIoOutcome {
        match request {
            FileIoRequest::ResolveOpen(request) => FileIoOutcome::OpenResolved {
                workspace_id: request.workspace_id.clone(),
                file_id: request.file_id.clone(),
                generation: request.generation,
                result: if self.service.workspace_id().ok().as_ref() == Some(&request.workspace_id)
                {
                    self.service.editor_file_id(&request.file_id)
                } else {
                    Err(WorkspaceError::Denied)
                },
            },
            FileIoRequest::Load(request) => FileIoOutcome::Loaded {
                workspace_id: request.workspace_id.clone(),
                file_id: request.file_id.clone(),
                generation: request.generation,
                result: self
                    .service
                    .load_editable_text(&request.workspace_id, &request.file_id),
            },
            FileIoRequest::LoadImage(request) => FileIoOutcome::ImageLoaded {
                workspace_id: request.workspace_id.clone(),
                file_id: request.file_id.clone(),
                generation: request.generation,
                result: self
                    .service
                    .load_image(&request.workspace_id, &request.file_id),
            },
            FileIoRequest::Stat(request) => FileIoOutcome::Stat {
                workspace_id: request.workspace_id.clone(),
                file_id: request.file_id.clone(),
                generation: request.generation,
                result: self
                    .service
                    .stat_file(&request.workspace_id, &request.file_id),
            },
            FileIoRequest::Save(request) => {
                let write_started = std::time::Instant::now();
                // Encode once, immediately before the write, so the service
                // always receives the bytes that belong on disk and borrows
                // them instead of copying the buffer again.
                let encoded = encode_line_endings(request.text.as_str(), request.line_ending);
                let text: &str = &encoded;
                let result = match &request.target {
                    FileSaveTarget::Existing { expected } => self.service.save_existing_file(
                        &request.workspace_id,
                        &request.file_id,
                        expected,
                        text,
                    ),
                    FileSaveTarget::RecreateConfirmed => {
                        self.service.recreate_missing_file_confirmed(
                            &request.workspace_id,
                            &request.file_id,
                            text,
                        )
                    }
                };
                if let Some(logger) = &self.service.logger {
                    let (context, file_ref) = crate::files::instrumentation::context(
                        logger,
                        &request.workspace_id.to_string(),
                        request.file_id.as_path(),
                    );
                    logger.emit(
                        if result.is_ok() {
                            &crate::files::instrumentation::SAVE_WRITTEN
                        } else {
                            &crate::files::instrumentation::SAVE_FAILED
                        },
                        &if self.log_context.is_empty() {
                            context
                        } else {
                            self.log_context.clone()
                        },
                        |f| {
                            if let Some(reference) = &file_ref {
                                f.reference("file_ref", reference);
                            }
                            f.unsigned("write_generation", request.generation);
                            f.unsigned(
                                "duration_ms",
                                write_started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                            );
                            f.label(
                                "reason",
                                result
                                    .as_ref()
                                    .err()
                                    .map(crate::files::instrumentation::reason)
                                    .unwrap_or("none"),
                            );
                            f.label(
                                "target",
                                match request.target {
                                    FileSaveTarget::Existing { .. } => "existing",
                                    FileSaveTarget::RecreateConfirmed => "recreate",
                                },
                            );
                        },
                    );
                }
                FileIoOutcome::Saved {
                    workspace_id: request.workspace_id.clone(),
                    file_id: request.file_id.clone(),
                    generation: request.generation,
                    result,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use octarium_domain::{
        files::{
            FileOperationError, LineEnding,
            resource::{
                FileLoadRequest, FileResourceCommand, FileResourceState, FileSaveRequest,
                FileSaveTarget, FileStatRequest,
            },
        },
        workspace::{WorkspaceFileId, WorkspaceId},
    };

    use super::{FileIoExecutor, FileIoOutcome, FileIoRequest, FileOpenRequest};
    #[cfg(unix)]
    use crate::files::service::WorkspaceError;
    use crate::files::service::WorkspaceService;

    /// A save request whose logical text uses `\n`, as the editor produces it.
    fn save_request(
        workspace_id: &WorkspaceId,
        file_id: &WorkspaceFileId,
        generation: u64,
        text: &str,
        line_ending: LineEnding,
        target: FileSaveTarget,
    ) -> FileIoRequest {
        FileIoRequest::Save(FileSaveRequest {
            workspace_id: workspace_id.clone(),
            file_id: file_id.clone(),
            generation,
            text: Arc::new(text.to_owned()),
            line_ending,
            target,
        })
    }

    fn setup() -> (
        tempfile::TempDir,
        FileIoExecutor,
        WorkspaceId,
        WorkspaceFileId,
    ) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("main.rs"), "fn main() {}\n").unwrap();
        let service = WorkspaceService::new(directory.path()).unwrap();
        let workspace_id = service.workspace_id().unwrap();
        let file_id = WorkspaceFileId::new("main.rs").unwrap();
        let executor = FileIoExecutor::new(service);
        (directory, executor, workspace_id, file_id)
    }

    #[test]
    fn explicit_external_file_opens_saves_and_restores_without_widening_the_tree() {
        use octarium_domain::workspace::WorkspaceRestoreResolver as _;

        let (_directory, executor, workspace, _) = setup();
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("main.rs");
        std::fs::write(&path, "external\n").unwrap();
        let canonical = path.canonicalize().unwrap();
        let candidate = WorkspaceFileId::from_absolute_path(&path).unwrap();
        let FileIoOutcome::OpenResolved {
            result: Ok(file), ..
        } = executor.run(FileIoRequest::ResolveOpen(FileOpenRequest {
            workspace_id: workspace.clone(),
            file_id: candidate,
            generation: 1,
        }))
        else {
            panic!("external file should resolve");
        };
        assert_eq!(file.as_path(), canonical);
        assert!(executor.service().file_id(&path).is_err());
        assert!(executor.service().list_dir(&path).is_err());
        let loaded = executor
            .service()
            .load_editable_text(&workspace, &file)
            .unwrap();
        assert_eq!(loaded.file_id, file);
        assert_eq!(loaded.text, "external\n");
        let saved = executor.run(save_request(
            &workspace,
            &file,
            2,
            "saved external\n",
            LineEnding::Lf,
            FileSaveTarget::Existing {
                expected: loaded.fingerprint.clone(),
            },
        ));
        assert!(matches!(saved, FileIoOutcome::Saved { result: Ok(_), .. }));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "saved external\n");
        assert!(matches!(
            executor.run(save_request(
                &workspace,
                &file,
                3,
                "stale overwrite",
                LineEnding::Lf,
                FileSaveTarget::Existing {
                    expected: loaded.fingerprint
                },
            )),
            FileIoOutcome::Saved {
                result: Err(FileOperationError::Conflict(_)),
                ..
            }
        ));
        let restored: WorkspaceFileId =
            serde_json::from_value(serde_json::to_value(&file).unwrap()).unwrap();
        assert_eq!(
            executor
                .service()
                .canonical_file_identity(&restored)
                .unwrap(),
            file
        );
        assert_eq!(
            executor.service().restored_path_status(&restored).unwrap(),
            octarium_domain::workspace::RestoredPathStatus::File
        );
        use octarium_domain::workspace::{WorkspacePanelPayload, WorkspaceTabKey};

        use octarium_client_store::dock::{
            PanelSnapshot, PanelSnapshotInfo, RestoredTabDescriptor, WorkspaceRestoreError,
            WorkspaceSnapshot, WorkspaceSnapshotAdapter, encode_panel_snapshot,
        };
        let mut snapshot = WorkspaceSnapshot::empty(executor.service()).unwrap();
        snapshot.dock.center.children.push(PanelSnapshot {
            panel_name: "TabPanel".into(),
            children: vec![encode_panel_snapshot(&WorkspacePanelPayload::File(
                file.clone(),
            ))],
            info: PanelSnapshotInfo::Tabs { active_index: 0 },
        });
        snapshot.dock.center.info = PanelSnapshotInfo::Stack {
            sizes: vec![400.],
            axis: 0,
        };
        let encoded = serde_json::to_vec(&snapshot).unwrap();
        let decoded: WorkspaceSnapshot = serde_json::from_slice(&encoded).unwrap();
        let validated =
            WorkspaceSnapshotAdapter::validate_for_restore(&decoded, executor.service(), |_| true)
                .unwrap();
        assert_eq!(
            validated.tabs(),
            &[RestoredTabDescriptor::Available(WorkspaceTabKey::file(
                file.clone()
            ))]
        );
        snapshot.expanded_paths.push(file.clone());
        assert!(matches!(
            WorkspaceSnapshotAdapter::validate_for_restore(&snapshot, executor.service(), |_| true),
            Err(WorkspaceRestoreError::InvalidExpandedPath(_))
        ));
        let foreign = WorkspaceId::new();
        assert!(matches!(
            executor.service().load_editable_text(&foreign, &file),
            Err(FileOperationError::Denied)
        ));
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(
            executor.service().stat_file(&workspace, &file),
            Err(FileOperationError::Missing)
        ));
        executor
            .service()
            .recreate_missing_file_confirmed(&workspace, &file, "recreated")
            .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "recreated");
        drop(outside);
        let unavailable =
            WorkspaceSnapshotAdapter::validate_for_restore(&decoded, executor.service(), |_| true)
                .expect("a removed external directory must not block workspace restoration");
        assert!(matches!(
            &unavailable.tabs()[0],
            RestoredTabDescriptor::Unavailable(_)
        ));
        assert!(matches!(
            executor.service().stat_file(&workspace, &file),
            Err(FileOperationError::Missing)
        ));
    }

    #[test]
    fn same_root_foreign_workset_outcomes_are_denied_without_mutating_file() {
        let (directory, executor, owner, file) = setup();
        let foreign = WorkspaceId::new();
        let request = FileIoRequest::ResolveOpen(FileOpenRequest {
            workspace_id: foreign.clone(),
            file_id: file.clone(),
            generation: 9,
        });
        assert!(
            matches!(executor.run(request), FileIoOutcome::OpenResolved {
            workspace_id, result: Err(crate::files::service::WorkspaceError::Denied), ..
        } if workspace_id == foreign)
        );
        assert!(matches!(
            executor.run(FileIoRequest::Load(FileLoadRequest {
                workspace_id: foreign.clone(),
                file_id: file.clone(),
                generation: 10,
            })),
            FileIoOutcome::Loaded {
                result: Err(FileOperationError::Denied),
                ..
            }
        ));
        let other_executor = FileIoExecutor::new(
            WorkspaceService::for_workspace(directory.path(), foreign.clone()).unwrap(),
        );
        assert!(matches!(
            other_executor.run(FileIoRequest::Stat(FileStatRequest {
                workspace_id: owner,
                file_id: file,
                generation: 11,
            })),
            FileIoOutcome::Stat {
                result: Err(FileOperationError::Denied),
                ..
            }
        ));
        assert_eq!(
            std::fs::read_to_string(directory.path().join("main.rs")).unwrap(),
            "fn main() {}\n"
        );
    }

    #[test]
    fn resolve_open_returns_a_canonical_identity_or_typed_error() {
        let (_directory, executor, workspace_id, file_id) = setup();
        let resolve = |file_id: WorkspaceFileId, generation| {
            executor.run(FileIoRequest::ResolveOpen(FileOpenRequest {
                workspace_id: workspace_id.clone(),
                file_id,
                generation,
            }))
        };
        let FileIoOutcome::OpenResolved {
            result, generation, ..
        } = resolve(file_id.clone(), 3)
        else {
            panic!("expected an open resolution");
        };
        assert_eq!(generation, 3);
        assert_eq!(result, Ok(file_id));
        let FileIoOutcome::OpenResolved { result, .. } =
            resolve(WorkspaceFileId::new("gone.rs").unwrap(), 4)
        else {
            panic!("expected a missing resolution");
        };
        assert_eq!(result, Ok(WorkspaceFileId::new("gone.rs").unwrap()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = tempfile::tempdir().unwrap();
            symlink(outside.path(), executor.service().root().join("escape")).unwrap();
            let FileIoOutcome::OpenResolved { result, .. } =
                resolve(WorkspaceFileId::new("escape/secret").unwrap(), 5)
            else {
                panic!("expected a denied resolution");
            };
            assert_eq!(result, Err(WorkspaceError::Denied));
        }
    }

    #[test]
    fn load_returns_text_and_missing_files_stay_typed() {
        let (_directory, executor, workspace_id, file_id) = setup();
        let request = FileIoRequest::Load(FileLoadRequest {
            workspace_id: workspace_id.clone(),
            file_id: file_id.clone(),
            generation: 7,
        });
        let FileIoOutcome::Loaded {
            workspace_id: echoed_workspace,
            file_id: echoed_file,
            generation,
            result,
        } = executor.run(request)
        else {
            panic!("a load request must produce a load outcome");
        };
        assert_eq!(&echoed_workspace, &workspace_id);
        assert_eq!(&echoed_file, &file_id);
        assert_eq!(generation, 7);
        assert_eq!(result.unwrap().text, "fn main() {}\n");

        let missing = WorkspaceFileId::new("gone.rs").unwrap();
        let outcome = executor.run(FileIoRequest::Load(FileLoadRequest {
            workspace_id: workspace_id.clone(),
            file_id: missing,
            generation: 8,
        }));
        let FileIoOutcome::Loaded { result, .. } = outcome else {
            panic!("expected a load outcome");
        };
        assert_eq!(result, Err(FileOperationError::Missing));
    }

    #[test]
    fn save_writes_bytes_and_rejects_a_stale_fingerprint() {
        let (directory, executor, workspace_id, file_id) = setup();
        let stat = executor.run(FileIoRequest::Stat(FileStatRequest {
            workspace_id: workspace_id.clone(),
            file_id: file_id.clone(),
            generation: 1,
        }));
        let FileIoOutcome::Stat {
            result: Ok(baseline),
            ..
        } = stat
        else {
            panic!("expected a stat outcome with a fingerprint");
        };

        let saved = executor.run(save_request(
            &workspace_id,
            &file_id,
            2,
            "fn main() { println!(\"saved\"); }\n",
            LineEnding::Lf,
            FileSaveTarget::Existing {
                expected: baseline.clone(),
            },
        ));
        let FileIoOutcome::Saved { result, .. } = saved else {
            panic!("expected a save outcome");
        };
        assert!(result.is_ok());
        assert_eq!(
            std::fs::read_to_string(directory.path().join("main.rs")).unwrap(),
            "fn main() { println!(\"saved\"); }\n"
        );

        let stale = executor.run(save_request(
            &workspace_id,
            &file_id,
            3,
            "overwritten",
            LineEnding::Lf,
            FileSaveTarget::Existing { expected: baseline },
        ));
        let FileIoOutcome::Saved { result, .. } = stale else {
            panic!("expected a save outcome");
        };
        assert!(matches!(result, Err(FileOperationError::Conflict(_))));
    }

    #[test]
    fn save_encodes_the_stored_line_ending_before_the_write() {
        let (directory, executor, workspace_id, file_id) = setup();
        let stat = executor.run(FileIoRequest::Stat(FileStatRequest {
            workspace_id: workspace_id.clone(),
            file_id: file_id.clone(),
            generation: 1,
        }));
        let FileIoOutcome::Stat {
            result: Ok(baseline),
            ..
        } = stat
        else {
            panic!("expected a stat outcome with a fingerprint");
        };

        // The buffer holds logical newlines; the file convention is CRLF.
        let outcome = executor.run(save_request(
            &workspace_id,
            &file_id,
            2,
            "first\nsecond\n",
            LineEnding::CrLf,
            FileSaveTarget::Existing { expected: baseline },
        ));
        let FileIoOutcome::Saved { result, .. } = outcome else {
            panic!("expected a save outcome");
        };
        assert!(result.is_ok());
        assert_eq!(
            std::fs::read_to_string(directory.path().join("main.rs")).unwrap(),
            "first\r\nsecond\r\n",
            "a CRLF baseline must be reproduced on disk despite logical newlines"
        );
    }

    #[test]
    fn recreate_encodes_the_stored_line_ending_before_the_write() {
        let (directory, executor, workspace_id, file_id) = setup();
        std::fs::remove_file(directory.path().join("main.rs")).unwrap();
        let outcome = executor.run(save_request(
            &workspace_id,
            &file_id,
            5,
            "only\nline\n",
            LineEnding::Cr,
            FileSaveTarget::RecreateConfirmed,
        ));
        let FileIoOutcome::Saved { result, .. } = outcome else {
            panic!("expected a save outcome");
        };
        assert!(result.is_ok());
        assert_eq!(
            std::fs::read_to_string(directory.path().join("main.rs")).unwrap(),
            "only\rline\r"
        );
    }

    #[test]
    fn recreate_creates_a_confirmed_deleted_file() {
        let (directory, executor, workspace_id, file_id) = setup();
        std::fs::remove_file(directory.path().join("main.rs")).unwrap();
        let outcome = executor.run(save_request(
            &workspace_id,
            &file_id,
            4,
            "recreated\n",
            LineEnding::Lf,
            FileSaveTarget::RecreateConfirmed,
        ));
        let FileIoOutcome::Saved { result, .. } = outcome else {
            panic!("expected a save outcome");
        };
        assert!(result.is_ok());
        assert_eq!(
            std::fs::read_to_string(directory.path().join("main.rs")).unwrap(),
            "recreated\n"
        );
    }

    #[test]
    fn oversized_and_binary_inputs_stay_typed() {
        let (directory, executor, workspace_id, _file_id) = setup();
        let oversized = WorkspaceFileId::new("huge.txt").unwrap();
        std::fs::write(
            directory.path().join("huge.txt"),
            "x".repeat((1024 * 1024) + 1),
        )
        .unwrap();
        let binary = WorkspaceFileId::new("blob.bin").unwrap();
        std::fs::write(directory.path().join("blob.bin"), [0u8, 159, 146, 150]).unwrap();

        let outcome = executor.run(FileIoRequest::Load(FileLoadRequest {
            workspace_id: workspace_id.clone(),
            file_id: oversized,
            generation: 5,
        }));
        let FileIoOutcome::Loaded { result, .. } = outcome else {
            panic!("expected a load outcome");
        };
        assert!(matches!(result, Err(FileOperationError::Oversized { .. })));

        let outcome = executor.run(FileIoRequest::Load(FileLoadRequest {
            workspace_id,
            file_id: binary,
            generation: 6,
        }));
        let FileIoOutcome::Loaded { result, .. } = outcome else {
            panic!("expected a load outcome");
        };
        assert!(matches!(
            result,
            Err(FileOperationError::Binary | FileOperationError::UnsupportedEncoding)
        ));
    }

    #[test]
    fn physical_save_logging_preserves_write_and_stale_adoption_authority_and_privacy() {
        let (_directory, executor, workspace, file) = setup();
        let logs = tempfile::tempdir().unwrap();
        let guard = octarium_logging::start(
            octarium_logging::LoggingOptions::new()
                .with_directory(logs.path())
                .unwrap()
                .with_filter("octarium=debug")
                .unwrap()
                .with_stderr(false),
        )
        .unwrap();
        let logger = guard.logger();
        let directory = logger.directory().unwrap().to_path_buf();
        let executor =
            FileIoExecutor::new(executor.service().clone().with_logger(Some(logger.clone())));
        let operation_context = octarium_logging::LogContext::new().with_reference(
            octarium_logging::IdentityKind::Operation,
            logger
                .reference(
                    octarium_logging::IdentityKind::Operation,
                    None,
                    "PRIVATE_OPERATION_SENTINEL",
                )
                .unwrap(),
        );
        let executor = executor.with_log_context(operation_context.clone());
        let loaded = executor
            .service()
            .load_editable_text(&workspace, &file)
            .unwrap();
        let mut resource = crate::files::FileResource::new(workspace.clone(), file.clone())
            .with_logger(Some(logger.clone()));
        resource.set_log_context(operation_context.clone());
        let load = resource.begin_load().unwrap();
        resource.finish_load(load.generation, Ok(loaded.clone()));
        resource.observe_dirty(true);
        let FileResourceCommand::Save(request) = resource
            .begin_save(|| "PRIVATE_CONTENT_SENTINEL".into())
            .unwrap()
        else {
            panic!("save not admitted");
        };
        let generation = request.generation;
        let super::FileIoOutcome::Saved { result, .. } = executor.run(FileIoRequest::Save(request))
        else {
            panic!("not saved");
        };
        assert!(result.is_ok());
        assert!(matches!(
            resource.finish_save(generation + 1, result.clone(), false),
            FileResourceCommand::IgnoredStale
        ));
        resource.finish_save(generation, result, false);
        assert_eq!(
            std::fs::read_to_string(executor.service().root().join("main.rs")).unwrap(),
            "PRIVATE_CONTENT_SENTINEL"
        );
        assert_eq!(logger.health().invalid_fields(), 0);
        assert!(
            guard
                .shutdown(std::time::Duration::from_millis(500))
                .is_completed()
        );
        let mut events = Vec::new();
        for entry in std::fs::read_dir(directory).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "log" || e == "jsonl") {
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(!text.contains("PRIVATE_CONTENT_SENTINEL"));
                assert!(!text.contains(executor.service().root().to_str().unwrap()));
                if path.extension().unwrap() == "jsonl" {
                    events.extend(text.lines().map(|line| {
                        let record: serde_json::Value = serde_json::from_str(line).unwrap();
                        if record["event"] != "files.save.discarded"
                            && record["event"]
                                .as_str()
                                .is_some_and(|name| name.starts_with("files.save."))
                        {
                            assert_eq!(
                                record["context"],
                                serde_json::to_value(&operation_context).unwrap()
                            );
                        }
                        record["event"].as_str().unwrap().to_owned()
                    }));
                }
            }
        }
        for event in [
            "files.save.written",
            "files.save.adopted",
            "files.save.discarded",
            "files.save.disposition",
        ] {
            assert_eq!(events.iter().filter(|name| *name == event).count(), 1);
        }
    }

    #[test]
    fn two_real_saves_old_and_unknown_results_never_borrow_newer_operation() {
        (0..4)
            .find_map(|_| captured_two_real_saves_attempt())
            .expect("all fresh save scenarios lost diagnostic evidence");
    }

    fn captured_two_real_saves_attempt() -> Option<()> {
        let (_root, executor, workspace, file) = setup();
        let logs = tempfile::tempdir().unwrap();
        let guard = octarium_logging::start(
            octarium_logging::LoggingOptions::new()
                .with_directory(logs.path())
                .unwrap()
                .with_filter("octarium=debug")
                .unwrap()
                .with_stderr(false),
        )
        .unwrap();
        let logger = guard.logger();
        let directory = logger.directory().unwrap().to_path_buf();
        let executor =
            FileIoExecutor::new(executor.service().clone().with_logger(Some(logger.clone())));
        let mut resource = crate::files::FileResource::new(workspace.clone(), file.clone())
            .with_logger(Some(logger.clone()));
        let loaded = executor
            .service()
            .load_editable_text(&workspace, &file)
            .unwrap();
        let load = resource.begin_load().unwrap();
        resource.finish_load(load.generation, Ok(loaded));
        let context = |name| {
            octarium_logging::LogContext::new().with_reference(
                octarium_logging::IdentityKind::Operation,
                logger
                    .reference(octarium_logging::IdentityKind::Operation, None, name)
                    .unwrap(),
            )
        };
        let first = context("old");
        let second = context("new");
        resource.set_log_context(first.clone());
        resource.observe_dirty(true);
        let FileResourceCommand::Save(write1) = resource.begin_save(|| "one".into()).unwrap()
        else {
            panic!("first real save")
        };
        let generation1 = write1.generation;
        let FileIoOutcome::Saved {
            result: result1, ..
        } = executor
            .clone()
            .with_log_context(first.clone())
            .run(FileIoRequest::Save(write1))
        else {
            unreachable!()
        };
        resource.finish_save(generation1, result1.clone(), false);
        resource.set_log_context(second.clone());
        resource.observe_dirty(true);
        let FileResourceCommand::Save(write2) = resource.begin_save(|| "two".into()).unwrap()
        else {
            panic!("second real save")
        };
        let generation2 = write2.generation;
        let FileIoOutcome::Saved {
            result: result2, ..
        } = executor
            .with_log_context(second.clone())
            .run(FileIoRequest::Save(write2))
        else {
            unreachable!()
        };
        assert!(matches!(
            resource.finish_save(generation1, result1.clone(), false),
            FileResourceCommand::IgnoredStale
        ));
        assert!(matches!(
            resource.finish_save(999, result1, false),
            FileResourceCommand::IgnoredStale
        ));
        resource.finish_save(generation2, result2, false);
        assert_eq!(resource.state(), &FileResourceState::Clean);
        let report = guard.shutdown(std::time::Duration::from_millis(500));
        assert!(report.is_completed());
        let health = report.health();
        let sink = health.json();
        assert_eq!(health.invalid_fields(), 0);
        assert_eq!(health.invalid_events(), 0);
        assert_eq!(health.oversized_records(), 0);
        assert!(!health.is_file_start_failed());
        assert!(!health.is_manifest_failed());
        assert_eq!(sink.failure(), octarium_logging::SinkFailure::None);
        assert_eq!(sink.write_failed(), 0);
        assert_eq!(sink.write_indeterminate(), 0);
        assert_eq!(sink.abandoned(), 0);
        assert_eq!(sink.pending(), 0);
        assert_eq!(sink.in_flight(), 0);
        assert_eq!(sink.accepted(), sink.written());
        // Admission is intentionally nonblocking and lossy. Only proven admission
        // loss permits a fresh, isolated scenario, never a retry of an actual save.
        if health.control_dropped() + sink.dropped() > 0 {
            return None;
        }
        let mut records = Vec::new();
        for entry in std::fs::read_dir(directory).unwrap().flatten() {
            if entry.path().extension().is_some_and(|e| e == "jsonl") {
                records.extend(
                    std::fs::read_to_string(entry.path())
                        .unwrap()
                        .lines()
                        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                );
            }
        }
        let fallback = serde_json::to_value(
            crate::files::instrumentation::context(&logger, workspace.as_str(), file.as_path()).0,
        )
        .unwrap();
        for event in ["files.save.written", "files.save.adopted"] {
            let matching: Vec<_> = records.iter().filter(|r| r["event"] == event).collect();
            assert_eq!(matching.len(), 2, "{event} must retain both real saves");
            for (generation, context) in [(generation1, &first), (generation2, &second)] {
                let original: Vec<_> = matching
                    .iter()
                    .filter(|r| r["fields"]["write_generation"] == generation)
                    .collect();
                assert_eq!(original.len(), 1);
                assert_eq!(
                    original[0]["context"],
                    serde_json::to_value(context).unwrap()
                );
            }
        }
        let stale: Vec<_> = records
            .iter()
            .filter(|r| r["event"] == "files.save.discarded")
            .collect();
        assert_eq!(stale.len(), 2);
        let mut generations: Vec<_> = stale
            .iter()
            .map(|record| record["fields"]["write_generation"].as_u64().unwrap())
            .collect();
        generations.sort_unstable();
        assert_eq!(generations, [generation1, 999]);
        for record in stale {
            assert_eq!(record["context"], fallback);
            assert_ne!(record["context"], serde_json::to_value(&second).unwrap());
            assert_eq!(
                record["fields"]["file_ref"],
                records
                    .iter()
                    .find(|r| r["event"] == "files.save.written")
                    .unwrap()["fields"]["file_ref"]
            );
            assert_eq!(record["fields"]["changed_during_save"], false);
        }
        Some(())
    }
}
